//! What a settings file may look like, for error messages that name the JSON path but
//! never repeat what the file holds. A user can paste an API key anywhere, and serde's
//! own messages quote values and names.
use crate::settings::{Shape, invalid, safe_name};
use serde::de::{DeserializeOwned, DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::{collections::BTreeSet, fmt, io};

const HIDDEN: &str = "(name not shown)";

/// Whether a word looks like an API key: the prefix `sk-`, or a long part that mixes
/// digits into its letters. A UUID or a name with a date at its end does not.
pub(crate) fn looks_like_key(word: &str) -> bool {
    let random = |part: &str| {
        let bytes = part.as_bytes();
        let mixed = |pair: &[u8]| pair[0].is_ascii_digit() && pair[1].is_ascii_alphabetic();
        bytes.len() >= 24 && bytes.windows(2).any(mixed)
    };
    word.get(..3)
        .is_some_and(|start| start.eq_ignore_ascii_case("sk-"))
        || word.split(|c: char| !c.is_ascii_alphanumeric()).any(random)
}

fn harmless(name: &str) -> bool {
    safe_name(name) && !looks_like_key(name)
}

/// A name as a message may repeat it.
pub(crate) fn shown(name: &str) -> &str {
    if harmless(name) { name } else { HIDDEN }
}

/// Model IDs can contain slashes and colons that a connection name cannot.
pub(crate) fn shown_id(id: &str) -> &str {
    if looks_like_key(id) { HIDDEN } else { id }
}

/// Redact display copies only. Never change a target used to select or save a route.
pub(crate) fn redact_targets(value: &mut Value) {
    match value {
        Value::Array(rows) => rows.iter_mut().for_each(redact_targets),
        Value::Object(fields) => {
            for (field, entry) in fields {
                if matches!(field.as_str(), "alias" | "connection" | "model" | "effort")
                    && entry.as_str().is_some_and(looks_like_key)
                {
                    *entry = HIDDEN.into();
                } else {
                    redact_targets(entry);
                }
            }
        }
        _ => {}
    }
}

/// Read a file of this shape. `shape` must describe what `T` accepts.
pub(crate) fn read<T: DeserializeOwned>(data: &[u8], shape: &Shape) -> io::Result<T> {
    let value = value(data)?;
    read_shaped(data, shape, &value)
}

pub(crate) fn read_shaped<T: DeserializeOwned>(
    data: &[u8],
    shape: &Shape,
    value: &Value,
) -> io::Result<T> {
    serde_json::from_slice(data).map_err(|error| {
        let place = format!("at line {} column {}", error.line(), error.column());
        let text = error.to_string();
        // Only a known field can be a duplicate. `value` holds just the last of them.
        if let Some((field, _)) = text
            .strip_prefix("duplicate field `")
            .and_then(|rest| rest.split_once('`'))
        {
            return invalid(format!("duplicate field `{}` {place}", shown(field)));
        }
        invalid(
            shape
                .problem("", value)
                .unwrap_or_else(|| format!("not a valid settings file {place}")),
        )
    })
}

/// Keep the error location without forwarding raw parser diagnostics.
pub(crate) fn value(data: &[u8]) -> io::Result<Value> {
    let value: Value = serde_json::from_slice(data).map_err(|error| {
        let (line, column) = (error.line(), error.column());
        invalid(format!("invalid JSON at line {line} column {column}"))
    })?;
    if !value.is_object() {
        // Serde would read an array as the fields in order.
        let found = found(&value);
        return Err(invalid(format!("expected an object, found {found}")));
    }
    Ok(value)
}

fn found(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "true or false",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Version 2 rejects duplicate keys even in maps whose names are user-defined.
/// Serde's regular map deserializer would silently take the last value.
pub(crate) fn reject_duplicate_keys(data: &[u8]) -> io::Result<()> {
    UniqueKeys(String::new())
        .deserialize(&mut serde_json::Deserializer::from_slice(data))
        .map_err(|error| invalid(error.to_string()))
}

struct UniqueKeys(String);

impl<'de> DeserializeSeed<'de> for UniqueKeys {
    type Value = ();

    fn deserialize<D: serde::Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for UniqueKeys {
    type Value = ();

    fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("a JSON value")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<(), M::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let path = if self.0.is_empty() {
                shown(&key).to_owned()
            } else {
                format!("{}.{}", self.0, shown(&key))
            };
            if !keys.insert(key) {
                return Err(M::Error::custom(format!("{path}: duplicate key")));
            }
            map.next_value_seed(UniqueKeys(path))?;
        }
        Ok(())
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<(), S::Error> {
        let mut index = 0;
        while seq
            .next_element_seed(UniqueKeys(format!("{}[{index}]", self.0)))?
            .is_some()
        {
            index += 1;
        }
        Ok(())
    }

    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<(), E> {
        Ok(())
    }
}

impl Shape {
    /// The path of the first value that does not fit, what was expected and what was found.
    pub(crate) fn problem(&self, path: &str, value: &Value) -> Option<String> {
        let at = |text: String| {
            Some(if path.is_empty() {
                text
            } else {
                format!("{path}: {text}")
            })
        };
        let below = |name: &str| {
            let name = shown(name);
            if path.is_empty() {
                name.to_owned()
            } else {
                format!("{path}.{name}")
            }
        };
        let (expected, fits) = match (self, value) {
            (Self::Optional(_), Value::Null) => return None,
            (Self::Optional(shape), _) => return shape.problem(path, value),
            (Self::Fields(_) | Self::ExtendedFields(_, _), Value::Object(object)) => {
                let (base, extra) = match self {
                    Self::Fields(fields) => (*fields, &[][..]),
                    Self::ExtendedFields(base, extra) => (*base, *extra),
                    _ => unreachable!(),
                };
                let fields = || base.iter().chain(extra);
                let find = |name: &str| fields().find(|field| field.name == name);
                if let Some(name) = object.keys().find(|name| find(name).is_none()) {
                    let name = if harmless(name) {
                        format!("`{name}`")
                    } else {
                        HIDDEN.into()
                    };
                    let known: Vec<_> = fields().map(|f| format!("`{}`", f.name)).collect();
                    return at(format!(
                        "unknown field {name}, expected one of {}",
                        known.join(", ")
                    ));
                }
                if let Some(field) =
                    fields().find(|field| field.required && !object.contains_key(field.name))
                {
                    return at(format!("missing field `{}`", field.name));
                }
                return object
                    .iter()
                    .find_map(|(name, value)| find(name)?.shape.problem(&below(name), value));
            }
            (Self::Entries(shape), Value::Object(object)) => {
                return (object.iter())
                    .find_map(|(name, value)| shape.problem(&below(name), value));
            }
            (Self::NamedEntries(words, shape), Value::Object(object)) => {
                return object.iter().find_map(|(name, value)| {
                    if words.contains(&name.as_str()) {
                        shape.problem(&below(name), value)
                    } else {
                        Some(format!(
                            "{}: unknown key, expected one of {}",
                            below(name),
                            words.join(", ")
                        ))
                    }
                });
            }
            (Self::Tagged(tag, variants), Value::Object(object)) => {
                let variant = object.get(*tag).and_then(Value::as_str);
                return match variants.iter().find(|(name, _)| Some(*name) == variant) {
                    Some((_, shape)) => shape.problem(path, value),
                    None => {
                        let known: Vec<_> = variants.iter().map(|(name, _)| *name).collect();
                        Some(format!(
                            "{}: expected one of {}",
                            below(tag),
                            known.join(", ")
                        ))
                    }
                };
            }
            (Self::List(shape), Value::Array(list)) => {
                return (list.iter().enumerate())
                    .find_map(|(i, value)| shape.problem(&format!("{path}[{i}]"), value));
            }
            (Self::Word(words), Value::String(word)) => {
                if words.contains(&word.as_str()) {
                    return None;
                }
                return at(format!(
                    "expected one of {}; found a different word",
                    words.join(", ")
                ));
            }
            (Self::Word(words), _) => {
                return at(format!(
                    "expected one of {}; found {}",
                    words.join(", "),
                    found(value)
                ));
            }
            (
                Self::Fields(_)
                | Self::ExtendedFields(_, _)
                | Self::Entries(_)
                | Self::NamedEntries(_, _)
                | Self::Tagged(_, _),
                _,
            ) => ("an object", false),
            (Self::List(_), _) => ("an array", false),
            (Self::Text, _) => ("a string", value.is_string()),
            (Self::Flag, _) => ("true or false", value.is_boolean()),
            (Self::Number, _) => ("a number", value.as_f64().is_some_and(f64::is_finite)),
            (Self::Whole, _) => (
                "a whole number",
                value.as_u64().is_some_and(|n| u32::try_from(n).is_ok()),
            ),
        };
        if fits {
            return None;
        }
        // The type is right, so say that the number is not.
        let found = match (self, value) {
            (Self::Number, Value::Number(_)) => "one that is out of range",
            (Self::Whole, Value::Number(_)) => "another number",
            _ => found(value),
        };
        at(format!("expected {expected}, found {found}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_told_from_names() {
        for key in [
            "sk-or-v1-SYNTHETIC",
            "SK-SYNTHETIC",
            "SYNTHETIC0a1b2c3d4e5f6a7b8c9d0e1f",
            "0a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d.SYNTHETIC",
            "key=0a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d",
        ] {
            assert!(looks_like_key(key), "{key}");
            assert_eq!(shown(key), HIDDEN);
        }
        for name in [
            "sk",
            "task-force",
            "OPENROUTER_API_KEY_2",
            "claude-opus-4-10-20260101",
            "mypersonalclaudeaccount2026",
            "0190163d-8694-739b-aea5-966c26f8ad91",
        ] {
            assert!(!looks_like_key(name), "{name}");
            assert_eq!(shown(name), name);
        }
        assert_eq!(shown("two words"), HIDDEN);
    }
}
