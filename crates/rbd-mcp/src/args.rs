//! Parsing MCP tool arguments into the typed struct each handler takes.

use rbd_core::{Error, Result};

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
}
