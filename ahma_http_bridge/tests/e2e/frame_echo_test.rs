//! What a server started by hand writes to its own standard error (root SPEC
//! R-LOG.12): no MCP message, unless `--echo-frames` asks for them, and then
//! with the secrets removed.

use crate::common;

use ahma_common::timeouts::{TestTimeouts, TimeoutCategory};
use common::SandboxTestEnv;
use common::server::{ServerGuard, resolve_binary_path};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;

/// A value no line of ahma's own prints.
const CANARY: &str = "canary-in-a-frame-5b1e";
const SECRET: &str = "s3cr3t-value-91c7";

async fn wait_for(path: &Path, what: impl Fn(&str) -> bool, category: TimeoutCategory) -> String {
    let deadline = Instant::now() + TestTimeouts::get(category);
    loop {
        let said = tokio::fs::read_to_string(path).await.unwrap_or_default();
        if what(&said) || Instant::now() > deadline {
            return said;
        }
        tokio::time::sleep(TestTimeouts::poll_interval()).await;
    }
}

/// Start `ahma serve http`, open one session, and return what the server wrote
/// to its standard error up to the answer.
async fn stderr_of_one_session(extra: &[&str]) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let tools = dir.path().join("tools");
    let scope = dir.path().join("scope");
    for d in [&tools, &scope] {
        tokio::fs::create_dir_all(d).await.expect("test directory");
    }
    let said = dir.path().join("stderr.txt");
    let stderr = std::fs::File::create(&said).expect("stderr file");

    let mut cmd = Command::new(resolve_binary_path().expect("the ahma binary"));
    cmd.args(["--log-to-stderr", "--allow-unauthenticated", "--tools-dir"])
        .arg(&tools)
        .arg("--sandbox-scope")
        .arg(&scope)
        .args(["serve", "http", "--port", "0"])
        .args(extra);
    SandboxTestEnv::configure(&mut cmd);
    SandboxTestEnv::apply_nested_sandbox_override(&mut cmd);
    let child = cmd
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        .spawn()
        .expect("the server starts");
    // Port 0 until it is known; the guard ends the server on every path.
    let guard = ServerGuard::new(child, 0);

    let port_line = |s: &str| {
        s.lines()
            .find_map(|l| l.split("AHMA_BOUND_PORT=").nth(1))
            .and_then(|p| p.trim().parse::<u16>().ok())
    };
    let early = wait_for(
        &said,
        |s| port_line(s).is_some(),
        TimeoutCategory::ProcessSpawn,
    )
    .await;
    let port = port_line(&early).unwrap_or_else(|| panic!("no port in: {early}"));

    let response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}/mcp"))
        .header("accept", "application/json")
        .timeout(TestTimeouts::get(TimeoutCategory::Handshake))
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {
                "protocolVersion": "2025-06-18",
                "capabilities": { "roots": {} },
                "clientInfo": { "name": "echo-test", "version": "1" },
                "_meta": { "note": CANARY, "api_key": SECRET }
            }
        }))
        .send()
        .await
        .expect("initialize is answered");
    assert!(response.status().is_success(), "{}", response.status());

    // Both frames passed through the bridge before the answer was sent. An
    // echo is written before its frame is passed on, so nothing is outstanding.
    let all = tokio::fs::read_to_string(&said).await.expect("stderr");
    drop(guard);
    all
}

#[tokio::test]
async fn a_server_writes_no_message_to_standard_error_by_default() {
    let said = stderr_of_one_session(&[]).await;
    for hidden in ["STDIN:", "STDOUT:", CANARY, SECRET] {
        assert!(!said.contains(hidden), "{hidden:?} is in: {said}");
    }
}

#[tokio::test]
async fn echo_frames_writes_the_messages_with_the_secrets_removed() {
    let said = stderr_of_one_session(&["--echo-frames"]).await;
    for shown in ["STDIN:", "STDOUT:", CANARY] {
        assert!(said.contains(shown), "{shown:?} is not in: {said}");
    }
    assert!(!said.contains(SECRET), "the secret is in: {said}");
}
