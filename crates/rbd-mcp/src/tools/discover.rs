//! `discover_tools` and `get_tool_info`: the discovery path for the hidden
//! tools (contract section 10). `discover_tools` lists the hidden specs only,
//! in `TOOLS` order, with an optional case-insensitive substring filter on the
//! name or the summary; `get_tool_info` answers for any registered tool from
//! the same schema function `tools/list` uses, so the two cannot drift.

use rbd_core::{Error, Result};
use rmcp::schemars;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::args;
use crate::tools;
use crate::ServerState;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoverToolsArgs {
    pub query: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GetToolInfoArgs {
    pub name: String,
}

pub fn discover_tools(_state: &ServerState, value: Value) -> Result<Value> {
    let args: DiscoverToolsArgs = args::parse(value.as_object())?;
    let query = args.query.map(|query| query.to_lowercase());
    let matches: Vec<Value> = tools::TOOLS
        .iter()
        .filter(|spec| spec.hidden)
        .filter(|spec| match &query {
            Some(query) => {
                spec.name.to_lowercase().contains(query)
                    || spec.summary.to_lowercase().contains(query)
            }
            None => true,
        })
        .map(|spec| json!({"name": spec.name, "summary": spec.summary}))
        .collect();
    Ok(Value::Array(matches))
}

pub fn get_tool_info(_state: &ServerState, value: Value) -> Result<Value> {
    let args: GetToolInfoArgs = args::parse(value.as_object())?;
    let Some(spec) = tools::find(&args.name) else {
        return Err(Error::NotFound(format!("tool {} not found", args.name)));
    };
    let schema = (spec.schema)();
    Ok(json!({
        "name": spec.name,
        "description": spec.summary,
        "input_schema": Value::Object(schema.as_ref().clone()),
    }))
}
