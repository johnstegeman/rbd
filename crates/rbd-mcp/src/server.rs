use std::sync::Arc;

use rbd_core::{Error, Result};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, GetPromptRequestParams,
    GetPromptResponse, GetPromptResult, Implementation, JsonObject, ListPromptsResult,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, Prompt, PromptMessage,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, Role, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServiceExt};

use crate::{result, tools, ServerState};

/// The one resource and the one prompt (contract section 10): the resource is
/// the lean prime text, the prompt is the full prime text as one user message.
const PRIME_URI: &str = "rbd://prime";
const PRIME_PROMPT: &str = "prime";

/// Two sentences naming `context` and `discover_tools` (contract section 10).
pub const INSTRUCTIONS: &str = "Call `context` first: it returns the project session briefing with counts, ready work and memories. Call `discover_tools` when you need a tool that is not in the list.";

#[derive(Clone)]
pub struct RbdServer {
    pub(crate) state: Arc<ServerState>,
}

impl RbdServer {
    pub fn new(state: ServerState) -> Self {
        Self {
            state: Arc::new(state),
        }
    }
}

impl ServerHandler for RbdServer {
    fn get_info(&self) -> ServerConfig {
        // `ServerConfig` and `ServerCapabilities` are `#[non_exhaustive]` in
        // rmcp 3.12, so they are built through `new` and the capability builder.
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new("rbd", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        // The protocol's place for request metadata is `params._meta`;
        // `{"include_hidden": true}` asks for the hidden tools too. In rmcp
        // 3.12 the serde layer moves a request's `_meta` into the request's
        // extensions before the handler runs, and the service hands those to
        // the handler as `context.meta` (never on `request.meta`).
        let include_hidden = context
            .meta
            .0
             .0
            .get("include_hidden")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let tools = tools::visible(include_hidden)
            .into_iter()
            .map(tools::tool_of)
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(vec![Resource::new(
            PRIME_URI, "prime",
        )
        .with_description("The lean session briefing")
        .with_mime_type("text/plain")]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResponse, McpError> {
        if request.uri != PRIME_URI {
            return Err(McpError::invalid_params(
                format!("unknown resource {}", request.uri),
                None,
            ));
        }
        let text = prime_text(self.state.clone(), true).await?;
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, PRIME_URI)]).into())
    }

    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(vec![Prompt::new(
            PRIME_PROMPT,
            Some("The full session briefing"),
            None,
        )]))
    }

    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<GetPromptResponse, McpError> {
        if request.name != PRIME_PROMPT {
            return Err(McpError::invalid_params(
                format!("unknown prompt {}", request.name),
                None,
            ));
        }
        let text = prime_text(self.state.clone(), false).await?;
        Ok(GetPromptResult::new(vec![PromptMessage::new_text(Role::User, text)]).into())
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, McpError> {
        let result = dispatch(
            self.state.clone(),
            request.name.to_string(),
            request.arguments,
        )
        .await;
        Ok(result.into())
    }
}

/// Run one tool call off the protocol loop: unknown names are `not_found`
/// tool errors, core errors map through `Error::body()`, and a panic (or
/// cancellation) while the blocking task ran is `outcome_unknown` for a write
/// and `unexpected` with the panic's first line for a read.
async fn dispatch(
    state: Arc<ServerState>,
    name: String,
    arguments: Option<JsonObject>,
) -> CallToolResult {
    let Some(spec) = tools::find(&name) else {
        return result::error(&Error::NotFound(format!("tool {name} not found")));
    };
    let args = serde_json::Value::Object(arguments.unwrap_or_default());
    let outcome = tokio::task::spawn_blocking(move || {
        // Test-only seam: panic inside the blocking closure, exactly where a
        // real handler panic would happen. No release build has this path.
        #[cfg(test)]
        if state.panic_tool.as_deref() == Some(name.as_str()) {
            panic!("test seam: {name}");
        }
        (spec.run)(&state, args)
    })
    .await;
    match outcome {
        Ok(Ok(value)) => result::ok_value(value),
        Ok(Err(err)) => result::error(&err),
        Err(join) => {
            if spec.read_only {
                result::panic_unexpected(&join)
            } else {
                result::outcome_unknown()
            }
        }
    }
}

/// The prime text computed now (never a startup snapshot) under the shared
/// lock and off the protocol loop, exactly as the `context` tool builds it:
/// `lean` for the `rbd://prime` resource and full for the `prime` prompt.
async fn prime_text(state: Arc<ServerState>, lean: bool) -> std::result::Result<String, McpError> {
    let outcome = tokio::task::spawn_blocking(move || -> Result<String> {
        Ok(tools::read::prime_output(&state, lean)?.text)
    })
    .await;
    match outcome {
        Ok(Ok(text)) => Ok(text),
        Ok(Err(err)) => Err(core_error(&err)),
        Err(join) => Err(McpError::internal_error(join.to_string(), None)),
    }
}

/// A core error on a resource or prompt read carries the same error body as a
/// tool error, as the protocol error's data.
fn core_error(err: &Error) -> McpError {
    let data = serde_json::to_value(err.body()).ok();
    McpError::internal_error(err.message().to_string(), data)
}

pub async fn serve(state: ServerState) -> Result<()> {
    let service = RbdServer::new(state)
        .serve(rmcp::transport::stdio())
        .await
        .map_err(|err| Error::Unexpected(format!("MCP transport failed: {err}")))?;
    service
        .waiting()
        .await
        .map_err(|err| Error::Unexpected(format!("MCP server stopped: {err}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rbd_core::{Kind, ResolvedBy, WhereOutput};
    use rmcp::model::CallToolRequestParams;
    use serde_json::{json, Value};

    use super::*;

    /// The handlers never run under the test seam, so placeholder paths are
    /// enough: `dispatch` panics inside the blocking closure before the
    /// handler is called.
    fn placeholder_state(panic_tool: Option<&str>) -> ServerState {
        ServerState {
            workspace: WhereOutput {
                store: PathBuf::from("/nonexistent/.rbd"),
                data: PathBuf::from("/nonexistent/.rbd/data"),
                prefix: "rbd".to_string(),
                kind: Kind::Primary,
                resolved_by: ResolvedBy::Explicit,
                redirected_from: None,
                cwd: PathBuf::from("/nonexistent"),
            },
            actor: "ada".to_string(),
            panic_tool: panic_tool.map(str::to_string),
        }
    }

    /// Call one tool over an in-memory transport through a real rmcp client,
    /// so the panic mapping is exercised exactly as it is on stdio.
    async fn call(state: ServerState, name: &str, args: Value) -> CallToolResult {
        let (server_side, client_side) = tokio::io::duplex(4096);
        let server_task = tokio::spawn(async move {
            let service = RbdServer::new(state)
                .serve(server_side)
                .await
                .expect("serve the in-memory transport");
            let _ = service.waiting().await;
        });
        let client = ().serve(client_side).await.expect("MCP handshake");
        let mut params = CallToolRequestParams::new(name.to_string());
        if let Value::Object(map) = args {
            params = params.with_arguments(map);
        }
        let result = client.call_tool(params).await.expect("tools/call");
        client.cancel().await.expect("cancel");
        server_task.await.expect("server task");
        result
    }

    #[tokio::test]
    async fn panicking_write_handler_returns_outcome_unknown() {
        let state = placeholder_state(Some("create"));
        let result = call(state, "create", json!({"title": "Never written"})).await;
        assert_eq!(result.is_error, Some(true));
        let body = result.structured_content.expect("error body");
        assert_eq!(body["code"], json!("unexpected"));
        assert_eq!(body["retryable"], json!(false));
        assert_eq!(body["message"], json!(result::OUTCOME_UNKNOWN));
    }

    #[tokio::test]
    async fn read_tool_panic_maps_to_unexpected_with_the_panic_first_line() {
        let state = placeholder_state(Some("ready"));
        let result = call(state, "ready", json!({})).await;
        assert_eq!(result.is_error, Some(true));
        let body = result.structured_content.expect("error body");
        assert_eq!(body["code"], json!("unexpected"));
        assert_eq!(body["message"], json!("test seam: ready"));
        assert_eq!(body["retryable"], json!(false));
    }
}
