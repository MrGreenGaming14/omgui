//! Read model usage from the saved journal, without starting or resuming an adapter.
use napi::{Error, Result};
use napi_derive::napi;
use omgui_core::{Dom, ElementKind as Kind, Node, attr};
use serde::Serialize;

use crate::{operation_error, runtime::Lease, validate_session_id};

#[derive(Default, Serialize)]
struct Metric {
    value: Option<f64>,
    partial: bool,
}

impl Metric {
    fn add(&mut self, value: Option<f64>) {
        match value {
            Some(value) if value.is_finite() && value >= 0.0 => {
                self.value = Some(self.value.unwrap_or(0.0) + value);
            }
            _ => self.partial = true,
        }
    }
}

#[derive(Default, Serialize)]
struct Totals {
    cost: Metric,
    tokens: Metric,
}

fn cost(node: &Node) -> Option<f64> {
    node.attr(attr::COST).and_then(|value| value.as_float()).filter(|n| n.is_finite() && *n >= 0.0)
}

fn tokens(node: &Node, harness: &str) -> Option<f64> {
    let direct = node.int_attr(attr::TOTAL_TOKENS).filter(|&n| n >= 0);
    if let Some(total) = direct { return Some(total as f64); }
    let input = node.int_attr(attr::INPUT_TOKENS).filter(|&n| n >= 0);
    let output = node.int_attr(attr::OUTPUT_TOKENS).filter(|&n| n >= 0);
    // Codex includes cached input in inputTokens; Claude and OMP expose separate
    // cache categories. Do not count context/cache counters a second time.
    let extra = if harness == "omp" || harness == "claude-code" {
        [attr::CACHE_READ_TOKENS, attr::CACHE_WRITE_TOKENS].into_iter()
            .filter_map(|key| node.int_attr(key).filter(|&n| n >= 0)).map(|n| n as f64).sum::<f64>()
    } else { 0.0 };
    input.zip(output).map(|(input, output)| (input as f64) + (output as f64) + extra)
}

fn add_metric(dom: &Dom, turn: &Node, metric: &mut Metric, harness: &str, read: impl Fn(&Node) -> Option<f64>) {
    // A turn-level summary and its message-level details describe the same work.
    // Prefer the summary for this metric; only otherwise sum model-message readings.
    // Tool/job usages describe separate accounting domains and are not included.
    let summary = dom.children_of_kind(turn.id, Kind::Usage).last();
    if let Some(value) = summary.and_then(&read) {
        metric.add(Some(value));
        return;
    }
    let mut messages = dom.children_of_kind(turn.id, Kind::Message)
        .filter(|message| message.str_attr(attr::ROLE) == Some("assistant")).peekable();
    if messages.peek().is_none() {
        if summary.is_some() || turn.str_attr(attr::STATUS) == Some("done") { metric.partial = true; }
    } else {
        for message in messages {
            let reading = dom.children_of_kind(message.id, Kind::Usage).last().and_then(&read);
            if reading.is_none() && harness == "omp" && let Some(id) = message.str_attr(attr::ID)
                && dom.children_of_kind(turn.id, Kind::Message).any(|block| {
                    block.id != message.id && block.str_attr(attr::ID) == Some(id) &&
                        dom.children_of_kind(block.id, Kind::Usage).last().and_then(&read).is_some()
                })
            {
                // OMP splits one model reply into text/thinking blocks, attaching its
                // usage only to the final block of that message ID.
                continue;
            }
            metric.add(reading);
        }
    }
}

fn add_turn(dom: &Dom, turn: &Node, harness: &str, result: &mut Totals) {
    add_metric(dom, turn, &mut result.cost, harness, cost);
    add_metric(dom, turn, &mut result.tokens, harness, |node| tokens(node, harness));
}

fn totals(dom: &Dom) -> Totals {
    let mut result = Totals::default();
    if let Some(root) = dom.root() {
        let harness = root.str_attr(attr::HARNESS).unwrap_or("");
        for turn in dom.children_of_kind(root.id, Kind::Turn) {
            add_turn(dom, turn, harness, &mut result);
        }
    }
    result
}

#[napi]
pub(crate) async fn session_usage(data_dir: String, id: String) -> Result<String> {
    validate_session_id(&id)?;
    Lease::acquire(data_dir).await?.history(move |app| {
        let app = app.ok_or_else(|| Error::from_reason(format!("Session {id} doesn't exist")))?;
        let dom = app.snapshot(&id).map_err(|error| operation_error("Read session usage", error))?;
        serde_json::to_string(&totals(&dom)).map_err(|_| Error::from_reason("Could not encode session usage."))
    }).await
}

#[cfg(test)]
mod tests {
    use omgui_core::{NodeId, Value};

    use super::*;

    fn node(id: u64, parent: u64, kind: Kind, children: &[u64], attrs: &[(&str, Value)]) -> Node {
        Node {
            id: NodeId(id), parent: NodeId(parent), kind, children: children.iter().copied().map(NodeId).collect(),
            attrs: attrs.iter().map(|(key, value)| ((*key).to_owned(), value.clone())).collect(),
            text: String::new(), created: 0,
        }
    }

    fn report(harness: &str, extra: Vec<Node>, turns: &[u64]) -> serde_json::Value {
        let mut nodes = vec![node(1, 0, Kind::Session, turns, &[(attr::HARNESS, harness.into())])];
        nodes.extend(extra);
        serde_json::to_value(totals(&Dom::from_parts(nodes, NodeId(100), 0).unwrap())).unwrap()
    }

    #[test]
    fn saved_omp_messages_sum_model_steps_without_double_counting_turn_or_tool_usage() {
        let usage = report("omp", vec![
            node(2, 1, Kind::Turn, &[3, 4, 5, 9], &[(attr::STATUS, "done".into())]),
            node(3, 2, Kind::Message, &[6], &[(attr::ROLE, "assistant".into()), (attr::ID, "m1".into())]),
            node(4, 2, Kind::Message, &[7], &[(attr::ROLE, "assistant".into()), (attr::ID, "m2".into())]),
            node(5, 2, Kind::Call, &[8], &[(attr::TOOL, "read".into())]),
            node(6, 3, Kind::Usage, &[], &[(attr::COST, 0.01.into()), (attr::INPUT_TOKENS, 8_i64.into()), (attr::OUTPUT_TOKENS, 2_i64.into()), (attr::CACHE_READ_TOKENS, 4_i64.into())]),
            node(7, 4, Kind::Usage, &[], &[(attr::COST, 0.02.into()), (attr::INPUT_TOKENS, 3_i64.into()), (attr::OUTPUT_TOKENS, 1_i64.into())]),
            node(8, 5, Kind::Usage, &[], &[(attr::COST, 8.0.into()), (attr::TOTAL_TOKENS, 400_i64.into())]),
            node(9, 2, Kind::Message, &[], &[(attr::ROLE, "assistant".into()), (attr::ID, "m1".into())]),
        ], &[2]);
        assert_eq!(usage["tokens"]["value"], 18.0);
        assert!((usage["cost"]["value"].as_f64().unwrap() - 0.03).abs() < 1e-10);
        assert_eq!(usage["cost"]["partial"], false);
    }

    #[test]
    fn saved_turns_preserve_zero_unknown_partial_and_prefer_turn_level_summary() {
        let usage = report("codex", vec![
            node(2, 1, Kind::Turn, &[3, 4], &[(attr::STATUS, "done".into())]),
            node(3, 2, Kind::Message, &[5], &[(attr::ROLE, "assistant".into())]),
            node(4, 2, Kind::Usage, &[], &[(attr::INPUT_TOKENS, 12_i64.into()), (attr::OUTPUT_TOKENS, 5_i64.into())]),
            node(5, 3, Kind::Usage, &[], &[(attr::INPUT_TOKENS, 12_i64.into()), (attr::OUTPUT_TOKENS, 5_i64.into())]),
            node(6, 1, Kind::Turn, &[7], &[(attr::STATUS, "done".into())]),
            node(7, 6, Kind::Message, &[8], &[(attr::ROLE, "assistant".into())]),
            node(8, 7, Kind::Usage, &[], &[(attr::COST, 0.0.into()), (attr::INPUT_TOKENS, 0_i64.into()), (attr::OUTPUT_TOKENS, 0_i64.into())]),
            node(9, 1, Kind::Turn, &[10], &[(attr::STATUS, "done".into())]),
            node(10, 9, Kind::Message, &[], &[(attr::ROLE, "assistant".into())]),
        ], &[2, 6, 9]);
        assert_eq!(usage["tokens"], serde_json::json!({"value": 17.0, "partial": true}));
        assert_eq!(usage["cost"], serde_json::json!({"value": 0.0, "partial": true}));
        let unknown = report("omp", vec![], &[]);
        assert_eq!(unknown["cost"], serde_json::json!({"value": null, "partial": false}));
    }
}
