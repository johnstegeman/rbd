//! rbd-mcp: the MCP server over stdio, a thin front end over `rbd-core`.
pub mod args;
pub mod paging;
pub mod result;
pub mod server;
pub mod tools;

use std::path::PathBuf;

use rbd_core::{
    git_user_name, resolve_actor, resolve_store, Error, ResolveRequest, Result, WhereOutput,
};

pub use server::RbdServer;

/// What the server knows at startup and nothing else: the resolved workspace
/// and the actor.
#[derive(Debug, Clone)]
pub struct ServerState {
    pub workspace: WhereOutput,
    pub actor: String,
    /// Test-only seam: the tool name whose handler panics inside the blocking
    /// closure, so the panic mapping can be tested without an environment
    /// variable in a release build. It does not exist in production.
    #[cfg(test)]
    pub panic_tool: Option<String>,
}

/// The flags `rbd mcp` accepts from the CLI (`--dir`, `--actor`).
#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    pub dir: Option<PathBuf>,
    pub actor: Option<String>,
}

/// Resolve the workspace and the actor exactly as the CLI does (spec section 5).
pub fn start(options: &StartOptions) -> Result<ServerState> {
    let cwd = std::env::current_dir()
        .map_err(|err| Error::Unexpected(format!("cannot read the current directory: {err}")))?;
    let request = ResolveRequest::new(
        cwd.clone(),
        options.dir.clone(),
        std::env::var_os("RBD_DIR"),
    );
    let workspace = resolve_store(&request)?;
    let env_actor = std::env::var("RBD_ACTOR").ok();
    let actor = resolve_actor(options.actor.as_deref(), env_actor.as_deref(), || {
        git_user_name(&cwd)
    });
    Ok(ServerState {
        workspace,
        actor,
        #[cfg(test)]
        panic_tool: None,
    })
}

/// Resolve, then serve MCP on stdio until the client closes it. Exit code 0.
pub fn run(options: &StartOptions) -> Result<u8> {
    let state = start(options)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| Error::Unexpected(format!("cannot start the MCP runtime: {err}")))?;
    runtime.block_on(server::serve(state))?;
    Ok(0)
}
