mod common;

use common::{Fixture, ACTOR_A};
use rmcp::service::{RoleClient, RunningService};
use rmcp::transport::TokioChildProcess;
use rmcp::ServiceExt;
use std::path::{Path, PathBuf};

fn mcp_command(
    f: &Fixture,
    cwd: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> tokio::process::Command {
    let mut args: Vec<String> = vec!["mcp".to_string()];
    args.extend(extra.iter().map(|a| a.to_string()));
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    tokio::process::Command::from(f.rbd_command(&args, cwd, &f.home, &env))
}

async fn connect_env(
    f: &Fixture,
    cwd: &Path,
    extra: &[&str],
    env: &[(&str, &str)],
) -> RunningService<RoleClient, ()> {
    let transport = TokioChildProcess::new(mcp_command(f, cwd, extra, env)).expect("spawn rbd mcp");
    ().serve(transport).await.expect("MCP handshake")
}

async fn connect(f: &Fixture, cwd: &Path, extra: &[&str]) -> RunningService<RoleClient, ()> {
    connect_env(f, cwd, extra, &[("RBD_ACTOR", ACTOR_A)]).await
}

fn store(f: &Fixture) -> PathBuf {
    let cwd = f.path("project");
    f.mkdir("project").expect("mkdir project");
    common::run_as(f, &cwd, &["init", "--local", "--prefix", "rbd"], ACTOR_A).ok();
    cwd
}

#[tokio::test]
async fn handshake_reports_rbd_and_instructions() {
    let f = Fixture::new("mcp-handshake").expect("fixture");
    let cwd = store(&f);
    let client = connect(&f, &cwd, &[]).await;
    let info = client.peer_info().expect("handshake info");
    assert_eq!(info.server_info.as_ref().expect("server info").name, "rbd");
    assert!(info.capabilities.tools.is_some(), "tools capability");
    let instructions = info.instructions.as_deref().unwrap_or("");
    assert!(
        instructions.contains("context") && instructions.contains("discover_tools"),
        "{instructions:?}"
    );
    client.cancel().await.expect("cancel");
}

#[test]
fn missing_store_exits_3_with_empty_stdout() {
    let f = Fixture::new("mcp-missing-store").expect("fixture");
    f.mkdir("empty").expect("mkdir");
    let run = common::run_as(&f, &f.path("empty"), &["mcp"], ACTOR_A);
    run.failed(3);
    assert_eq!(run.stdout, "", "stdout must carry only protocol frames");
    assert!(
        run.stderr.contains("no rbd store found"),
        "stderr: {:?}",
        run.stderr
    );
}

#[test]
fn json_flag_is_refused_with_exit_2() {
    let f = Fixture::new("mcp-json-flag").expect("fixture");
    let cwd = store(&f);
    common::run_as(&f, &cwd, &["--json", "mcp"], ACTOR_A).failed(2);
}
