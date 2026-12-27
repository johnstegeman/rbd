use std::sync::Arc;

use rbd_core::{Error, Result};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServiceExt};

use crate::{result, tools, ServerState};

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
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("rbd", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        let tools = tools::visible(false)
            .into_iter()
            .map(tools::tool_of)
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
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
    let seam = name.clone();
    let outcome = tokio::task::spawn_blocking(move || {
        tools::check_panic_seam(&seam);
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
