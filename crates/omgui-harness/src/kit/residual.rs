use omgui_core_api::Value;
use serde_json::{Map, Value as Json};

pub fn take(obj: &mut Map<String, Json>, keep: &[&str]) -> Map<String, Json> {
    let gone: Vec<String> = obj.keys().filter(|k| !keep.contains(&k.as_str())).cloned().collect();
    gone.into_iter().filter_map(|k| obj.remove_entry(&k)).collect()
}

pub fn join_parts<'p>(parts: impl IntoIterator<Item = &'p str>, separator: &str) -> (String, Vec<Value>) {
    let parts: Vec<&str> = parts.into_iter().collect();
    let lengths = parts.iter().map(|p| Value::Int(p.len() as i64)).collect();
    (parts.join(separator), lengths)
}

pub fn split_parts<'t>(text: &'t str, separator: &str, lengths: &[Value]) -> Option<Vec<&'t str>> {
    let mut pieces = Vec::with_capacity(lengths.len());
    let mut rest = text;
    for (index, length) in lengths.iter().enumerate() {
        if index > 0 {
            rest = rest.strip_prefix(separator)?;
        }
        let length = usize::try_from(length.as_int()?).ok()?;
        if !rest.is_char_boundary(length) {
            return None;
        }
        let (piece, tail) = rest.split_at(length);
        pieces.push(piece);
        rest = tail;
    }
    rest.is_empty().then_some(pieces)
}
