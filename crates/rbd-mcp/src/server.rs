use std::sync::Arc;

use rbd_core::{Error, Result};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::ServiceExt;

use crate::ServerState;

/// Two sentences naming `context` and `discover_tools` (contract section 10).
pub const INSTRUCTIONS: &str = "Call `context` first: it returns the project session briefing with counts, ready work and memories. Call `discover_tools` when you need a tool that is not in the list.";

#[derive(Clone)]
pub struct RbdServer {
    /// Read by the tool handlers; unused until the tool set lands (slice 2).
    #[allow(dead_code)]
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
