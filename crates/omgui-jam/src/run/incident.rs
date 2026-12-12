use super::{Action, FaultKind, Incident, NodeState, Resolution, Resolve, Run, Visit};

impl Run {
    /// Record an execution fault. A `failed` edge owns the fault when present; otherwise
    /// the row holds its group open without taking up a concurrency slot.
    pub fn fault(&mut self, path: &str, kind: FaultKind, detail: &str) -> Vec<Action> {
        let agent = self.agent_row(path);
        let Some(row) = agent.or_else(|| self.program_row(path)) else { return Vec::new() };
        let group = self.row_group(row);
        let scope = self.groups[group].scope;
        let node = &self.nodes[row];
        let routed = self.graph(scope).edges.iter().any(|edge| edge.from == node.node && edge.on == "failed");
        let id = self.incidents.len() as u32 + 1;
        self.incidents.push(Incident {
            id, path: path.into(), visit: node.visit, kind, detail: detail.into(), session: node.session.clone(),
            at: self.clock, resolution: routed.then_some(Resolution::Graph), card: None,
        });

        if agent.is_none() { self.nodes[row].current_visit().output = Some(detail.into()); }
        if routed {
            if agent.is_some() { return self.fail_agent(row, detail) }
            self.programs.remove(&row);
            self.set_fault_failure(row, detail.into());
            self.count_live(scope, false);
            self.complete(row, group, NodeState::Failed);
            return self.pump();
        }

        if let Some(agent) = self.agents.get_mut(&row) {
            agent.faulted = true;
        } else {
            self.programs.get_mut(&row).unwrap().faulted = true;
        }
        let node = &mut self.nodes[row];
        node.state = NodeState::Faulted;
        node.waiting = None;
        self.count_live(scope, false);
        self.log(Some(row), format!("{path} faulted: {detail}"));
        let mut actions = self.pump();
        actions.push(Action::Incident { id });
        actions
    }

    pub fn incident_outcomes(&self, id: u32) -> Option<&[String]> {
        let (_, row) = self.open_incident_row(id)?;
        Some(self.row_outcomes(row))
    }

    pub fn resolve(&mut self, id: u32, action: Resolve, by: &str) -> Result<Vec<Action>, String> {
        let (index, row) = self.open_incident_row(id).ok_or_else(|| format!("No open Jam incident #{id}."))?;
        let at = self.clock;
        match action {
            Resolve::Retry => {
                let scope = self.groups[self.row_group(row)].scope;
                let node = &mut self.nodes[row];
                node.state = NodeState::Running;
                node.execution = None;
                node.session = None;
                node.waiting = None;
                node.pending = None;
                node.current_visit().ended.get_or_insert(self.incidents[index].at);
                node.visits.push(Visit { n: node.visits.len() as u32 + 1, started: at, ended: None,
                    outcome: None, exit: None, output: None });
                if let Some(agent) = self.agents.get_mut(&row) {
                    agent.faulted = false;
                    agent.restart = true;
                } else {
                    let program = self.programs.get_mut(&row).unwrap();
                    program.faulted = false;
                    program.restart = true;
                }
                self.count_live(scope, true);
                self.incidents[index].resolution = Some(Resolution::Retried { by: by.into(), at });
                Ok(self.pump())
            }
            Resolve::Skip { outcome } => {
                if outcome == "failed" || !self.row_outcomes(row).contains(&outcome) {
                    return Err(format!("Invalid skip outcome {outcome:?} for {}.", self.nodes[row].path));
                }
                let node = &mut self.nodes[row];
                node.outcome = Some(outcome.clone());
                node.summary = Some(format!("Skipped by @{by}"));
                self.incidents[index].resolution = Some(Resolution::Skipped { by: by.into(), at, outcome });
                Ok(self.settle_faulted(row, NodeState::Done))
            }
            Resolve::Fail => {
                let detail = self.incidents[index].detail.clone();
                self.set_fault_failure(row, detail);
                self.incidents[index].resolution = Some(Resolution::Failed { by: by.into(), at });
                Ok(self.settle_faulted(row, NodeState::Failed))
            }
        }
    }

    fn open_incident_row(&self, id: u32) -> Option<(usize, usize)> {
        let index = id.checked_sub(1)? as usize;
        let incident = self.incidents.get(index)?;
        if incident.resolution.is_some() { return None; }
        Some((index, self.faulted_row(&incident.path)?))
    }

    fn row_group(&self, row: usize) -> usize {
        self.agents.get(&row).map_or_else(|| self.programs[&row].group, |agent| agent.group)
    }

    pub(super) fn row_outcomes(&self, row: usize) -> &[String] {
        let group = &self.groups[self.row_group(row)];
        group.outcomes.as_deref().unwrap_or_else(|| &self.graph(group.scope).nodes[group.node.unwrap()].outcomes)
    }

    fn faulted_rows(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.agents.iter().filter_map(|(&row, agent)| agent.faulted.then_some((row, agent.group)))
            .chain(self.programs.iter().filter_map(|(&row, program)| program.faulted.then_some((row, program.group))))
    }

    fn faulted_row(&self, path: &str) -> Option<usize> {
        self.faulted_rows().filter_map(|(row, _)| (self.nodes[row].path == path).then_some(row)).max()
    }

    pub(super) fn has_faulted(&self, scope: usize) -> bool {
        self.faulted_rows().any(|(_, group)| self.lineage(self.groups[group].scope).any(|id| id == scope))
    }

    pub(super) fn cancel_incident(&mut self, row: usize) {
        let path = &self.nodes[row].path;
        if let Some(incident) = self.incidents.iter_mut().rfind(|incident| incident.path == *path && incident.resolution.is_none()) {
            incident.resolution = Some(Resolution::Cancelled {
                by: self.cancelled_by.clone().unwrap_or_else(|| "jam".into()), at: self.clock,
            });
        }
    }

    pub(super) fn set_fault_failure(&mut self, row: usize, detail: String) {
        let node = &mut self.nodes[row];
        node.outcome = Some("failed".into());
        node.summary = Some(detail);
        node.items.clear();
    }

    fn settle_faulted(&mut self, row: usize, state: NodeState) -> Vec<Action> {
        let group = match self.agents.remove(&row) {
            Some(agent) => agent.group,
            None => self.programs.remove(&row).unwrap().group,
        };
        self.complete(row, group, state);
        self.pump()
    }
}
