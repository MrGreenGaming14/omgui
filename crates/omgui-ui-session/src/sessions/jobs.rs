//! Reading job nodes of a session transcript.

use omgui_core::{ElementKind, JobKind, JobStatus, Node, attr};

pub fn job_kind(node: &Node) -> Option<JobKind> { (node.kind == ElementKind::Job).then(|| node.str_attr(attr::KIND).and_then(JobKind::parse)).flatten() }

pub fn job_status(node: &Node) -> JobStatus { node.str_attr(attr::STATUS).and_then(JobStatus::parse).unwrap_or(JobStatus::Running) }

pub fn job_label(node: &Node) -> &str {
    [attr::TITLE, attr::AGENT, attr::COMMAND].into_iter().find_map(|a| node.str_attr(a)).unwrap_or_else(|| job_kind(node).map_or("job", JobKind::as_str))
}
