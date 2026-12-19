use crate::{Dom, ElementKind, NodeId, attr};

const DERIVED_TITLE_CHARS: usize = 60;
const ROLE_NOTE: &str = "The active model role is now `";

pub fn role_note(role: &str) -> String {
    format!("{ROLE_NOTE}{role}`.")
}

pub fn explicit_title(dom: &Dom) -> Option<&str> {
    dom.root()?.str_attr(attr::TITLE).map(str::trim).filter(|t| !t.is_empty())
}

pub fn title(dom: &Dom) -> Option<String> {
    explicit_title(dom).map(str::to_owned)
        .or_else(|| dom.iter().find(|e| e.is_user_message()).and_then(|prompt| prompt_line(&prompt.text)))
}

pub fn turn_prompt(dom: &Dom, turn: NodeId) -> Option<String> {
    dom.children_of_kind(turn, ElementKind::Message).find(|m| m.is_user_message()).and_then(|m| prompt_line(&m.text))
}

pub fn prompt_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with(ROLE_NOTE))?;
    Some(line.char_indices().nth(DERIVED_TITLE_CHARS).map_or_else(|| line.to_owned(), |(cut, _)| format!("{}…", line[..cut].trim_end())))
}

#[cfg(test)]
mod tests;
