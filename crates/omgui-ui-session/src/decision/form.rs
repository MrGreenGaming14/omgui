use serde_json::{Map, Number, Value as Json};

#[derive(Clone, Debug, PartialEq)]
pub enum FieldType { String, Number, Integer, Boolean, Enum { labels: Vec<String>, values: Vec<Json> }, Multi { labels: Vec<String>, values: Vec<Json> } }

#[derive(Clone, Debug, PartialEq)]
pub struct Field { pub name: String, pub label: String, pub description: Option<String>, pub ty: FieldType, pub required: bool }

#[derive(Clone, Debug, PartialEq)]
pub enum FieldValue { Text(String), Bool(bool), Choice(Option<usize>), Picks(Vec<bool>) }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldError { Required, NotNumber, NotInteger }

impl std::fmt::Display for FieldError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(["Required", "Enter a number", "Enter a whole number"][*self as usize]) }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Form { pub fields: Vec<Field>, pub values: Vec<FieldValue>, pub errors: Vec<Option<FieldError>> }

impl Form {
    pub fn parse(schema: &str) -> Result<Self, String> {
        let schema: Json = serde_json::from_str(schema).map_err(|e| format!("the field schema is not valid JSON: {e}"))?;
        let properties = schema.get("properties").and_then(Json::as_object).ok_or("the field schema is not an object schema with `properties`")?;
        let required: Vec<&str> = schema.get("required").and_then(Json::as_array).map(|r| r.iter().filter_map(Json::as_str).collect()).unwrap_or_default();
        let mut form = Self { fields: Vec::new(), values: Vec::new(), errors: vec![None; properties.len()] };
        for (name, prop) in properties {
            let ty = field_type(name, prop)?;
            form.values.push(initial_value(&ty, prop.get("default")));
            let attr_text = |key| prop.get(key).and_then(Json::as_str).map(str::to_owned);
            form.fields.push(Field { name: name.clone(), label: attr_text("title").unwrap_or_else(|| name.clone()), description: attr_text("description"), ty, required: required.contains(&name.as_str()) });
        }
        Ok(form)
    }

    pub fn set(&mut self, index: usize, value: FieldValue) {
        if let (Some(slot), Some(error)) = (self.values.get_mut(index), self.errors.get_mut(index)) {
            (*slot, *error) = (value, None);
        }
    }

    pub fn toggle(&mut self, index: usize, option: usize) {
        if let Some(FieldValue::Picks(picks)) = self.values.get(index) {
            let mut picks = picks.clone();
            if let Some(pick) = picks.get_mut(option) {
                *pick = !*pick;
                self.set(index, FieldValue::Picks(picks));
            }
        }
    }

    pub fn submit(&mut self) -> Option<String> {
        let mut object = Map::new();
        for ((field, value), error) in self.fields.iter().zip(&self.values).zip(&mut self.errors) {
            match convert(field, value) {
                Ok(json) => {
                    *error = None;
                    object.extend(json.map(|j| (field.name.clone(), j)));
                }
                Err(e) => *error = Some(e),
            }
        }
        self.errors.iter().all(Option::is_none).then(|| Json::Object(object).to_string())
    }
}

fn unsupported(field: &str, ty: impl std::fmt::Display) -> String { format!("field `{field}` has unsupported type `{ty}`") }

fn field_type(name: &str, prop: &Json) -> Result<FieldType, String> {
    let choices = |p: &Json| {
        if let Some(values) = p.get("enum").and_then(Json::as_array) {
            return Some((values.iter().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned)).collect(), values.clone()));
        }
        let items = p.get("oneOf").or_else(|| p.get("anyOf")).and_then(Json::as_array)?;
        let (mut labels, mut values) = (Vec::with_capacity(items.len()), Vec::with_capacity(items.len()));
        for item in items {
            let val = item.get("const")?;
            labels.push(item.get("title").and_then(Json::as_str).map(str::to_owned).unwrap_or_else(|| val.as_str().map_or_else(|| val.to_string(), str::to_owned)));
            values.push(val.clone());
        }
        (!values.is_empty()).then_some((labels, values))
    };
    if let Some((labels, values)) = choices(prop) {
        return Ok(FieldType::Enum { labels, values });
    }
    if prop.get("type").and_then(Json::as_str) == Some("array")
        && let Some((labels, values)) = prop.get("items").and_then(choices)
    {
        return Ok(FieldType::Multi { labels, values });
    }
    let ty = match prop.get("type") {
        None => "string",
        Some(Json::String(t)) => t.as_str(),
        Some(Json::Array(types)) => match types.iter().filter_map(Json::as_str).filter(|t| *t != "null").collect::<Vec<_>>()[..] {
            [t] => t,
            _ => return Err(unsupported(name, Json::Array(types.clone()))),
        },
        Some(other) => return Err(unsupported(name, other)),
    };
    Ok(match ty {
        "string" => FieldType::String,
        "number" => FieldType::Number,
        "integer" => FieldType::Integer,
        "boolean" => FieldType::Boolean,
        other => return Err(unsupported(name, other)),
    })
}

fn initial_value(ty: &FieldType, default: Option<&Json>) -> FieldValue {
    match ty {
        FieldType::Boolean => FieldValue::Bool(default.and_then(Json::as_bool).unwrap_or(false)),
        FieldType::Enum { values, .. } => FieldValue::Choice(default.and_then(|d| values.iter().position(|v| v == d))),
        FieldType::Multi { values, .. } => FieldValue::Picks(values.iter().map(|v| default.and_then(Json::as_array).is_some_and(|d| d.contains(v))).collect()),
        _ => FieldValue::Text(match default {
            None | Some(Json::Null) => String::new(),
            Some(Json::String(s)) => s.clone(),
            Some(other) => other.to_string(),
        }),
    }
}

fn convert(field: &Field, value: &FieldValue) -> Result<Option<Json>, FieldError> {
    let json = match (&field.ty, value) {
        (FieldType::Boolean, FieldValue::Bool(b)) => Some(Json::Bool(*b)),
        (FieldType::Enum { values, .. }, FieldValue::Choice(choice)) => choice.and_then(|i| values.get(i)).cloned(),
        (FieldType::Multi { values, .. }, FieldValue::Picks(picks)) => {
            let chosen: Vec<Json> = values.iter().zip(picks).filter(|(_, p)| **p).map(|(v, _)| v.clone()).collect();
            (!chosen.is_empty()).then_some(Json::Array(chosen))
        }
        (ty, FieldValue::Text(raw)) if !raw.trim().is_empty() => Some(match ty {
            FieldType::Number => Json::Number(raw.trim().parse::<f64>().ok().and_then(Number::from_f64).ok_or(FieldError::NotNumber)?),
            FieldType::Integer => Json::Number(raw.trim().parse::<i64>().map_err(|_| FieldError::NotInteger)?.into()),
            _ => Json::String(raw.clone()),
        }),
        _ => None,
    };
    if json.is_none() && field.required { Err(FieldError::Required) } else { Ok(json) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms_validate_and_answer_one_object() {
        let schema = r#"{"properties":{"n":{"type":"integer"},"ok":{"type":"boolean","default":true},"pick":{"enum":["a","b"]}},"required":["n"]}"#;
        let cases: [(&str, Option<&str>); 3] = [("", None), ("x", None), ("4", Some(r#"{"n":4,"ok":true}"#))];
        for (typed, want) in cases {
            let mut form = Form::parse(schema).unwrap();
            form.set(0, FieldValue::Text(typed.to_owned()));
            assert_eq!(form.submit().as_deref(), want, "typed {typed:?}");
        }
        assert!(Form::parse(r#"{"properties":{"x":{"type":"object"}}}"#).unwrap_err().contains("unsupported type"));
    }
}
