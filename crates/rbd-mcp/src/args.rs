//! Parsing MCP tool arguments into the typed struct each handler takes.

use rbd_core::{Error, Result};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;

/// A string or an array of strings: the two spellings a label filter takes. The
/// core splits a comma inside any value, so `"x,y"` and `["x,y"]` both require
/// `x` and `y`, and an empty array is no filter at all.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    /// The values as one list; comma splitting and validation stay in the core.
    pub fn values(self) -> Vec<String> {
        match self {
            OneOrMany::One(value) => vec![value],
            OneOrMany::Many(values) => values,
        }
    }
}

/// Parse `arguments` (`None` is `{}`) as `T`; a serde failure is a `usage`
/// error, never a protocol error.
pub fn parse<T: serde::de::DeserializeOwned>(
    arguments: Option<&serde_json::Map<String, serde_json::Value>>,
) -> Result<T> {
    let value = match arguments {
        Some(map) => serde_json::Value::Object(map.clone()),
        None => serde_json::Value::Object(serde_json::Map::new()),
    };
    serde_json::from_value(value).map_err(|err| Error::Usage(format!("invalid arguments: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize)]
    struct Args {
        id: String,
    }

    #[test]
    fn missing_arguments_parse_as_empty_and_a_bad_type_is_usage() {
        let empty = serde_json::Map::new();
        for arguments in [None, Some(&empty)] {
            let err = parse::<Args>(arguments).unwrap_err();
            assert_eq!(err.code(), "usage");
            assert!(
                err.message().starts_with("invalid arguments: "),
                "{}",
                err.message()
            );
        }

        let mut map = serde_json::Map::new();
        map.insert("id".to_string(), serde_json::json!(7));
        assert_eq!(parse::<Args>(Some(&map)).unwrap_err().code(), "usage");

        map.insert("id".to_string(), serde_json::json!("rbd-1"));
        let args: Args = parse(Some(&map)).expect("valid arguments");
        assert_eq!(args.id, "rbd-1");
    }

    #[test]
    fn one_or_many_takes_a_string_or_a_list() {
        let one: OneOrMany = serde_json::from_value(serde_json::json!("x,y")).expect("a string");
        assert_eq!(one.values(), vec!["x,y".to_string()]);
        let many: OneOrMany =
            serde_json::from_value(serde_json::json!(["x", "y"])).expect("an array");
        assert_eq!(many.values(), vec!["x".to_string(), "y".to_string()]);
        let none: OneOrMany =
            serde_json::from_value(serde_json::json!([])).expect("an empty array");
        assert_eq!(none.values(), Vec::<String>::new());
        assert!(serde_json::from_value::<OneOrMany>(serde_json::json!(7)).is_err());
    }
}
