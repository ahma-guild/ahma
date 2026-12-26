//! Trusted folders (SPEC R-PERM.1.3): one "trust this folder?" answer replaces
//! the per-tool prompts for everything that runs inside the folder's sandbox —
//! and for nothing that reaches past it.
//!
//! Uses the same `AHMA_TEST_HOME` seam as `approvals_persistence` (one writer of
//! the env var per test process; nextest runs each test in its own process).

use ahma_core::approvals::{
    covered_by_trust, forget_tool_approvals, is_tool_allowed, is_workspace_trusted,
    remember_tool_approval, trust_workspace, untrust_workspace,
};
use tempfile::TempDir;

#[tokio::test]
async fn trusting_a_folder_allows_sandboxed_tools_but_not_boundary_crossing_ones() {
    let home = TempDir::new().unwrap();
    // SAFETY: set once, before any approvals call, in a process running only
    // this test.
    unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };

    let ws_dir = TempDir::new().unwrap();
    let other_dir = TempDir::new().unwrap();
    let ws = ws_dir.path();

    // Untrusted: nothing is allowed without asking.
    assert!(!is_workspace_trusted(ws));
    assert!(!is_tool_allowed(ws, "write_file").await);

    trust_workspace(ws).expect("trusting a folder persists");
    assert!(is_workspace_trusted(ws));

    // Inside the sandbox: covered.
    for tool in [
        "write_file",
        "run_terminal_command",
        "read_file",
        "cargo_build",
    ] {
        assert!(covered_by_trust(tool), "{tool}");
        assert!(
            is_tool_allowed(ws, tool).await,
            "{tool} runs inside the sandbox"
        );
    }
    // Past the boundary: still asks, even in a trusted folder. `sandbox_grant`
    // and `logs_approve` are not mutating — each asks the human its own
    // question, so with tool approval off there is no tool prompt to skip —
    // but trust must never stand in for that question's answer.
    for tool in [
        "sandbox_grant",
        "logs_approve",
        "fetch_webpage",
        "github::create_issue",
    ] {
        assert!(!covered_by_trust(tool), "{tool}");
        assert!(!is_tool_allowed(ws, tool).await, "{tool} must still ask");
    }

    // Trust is per folder.
    assert!(!is_workspace_trusted(other_dir.path()));
    assert!(!is_tool_allowed(other_dir.path(), "write_file").await);

    // Withdrawing trust and forgetting grants are separate, and each says
    // whether it changed anything.
    remember_tool_approval(ws, "fetch_webpage").unwrap();
    assert_eq!(forget_tool_approvals(ws).unwrap(), 1);
    assert!(is_workspace_trusted(ws), "forgetting grants keeps trust");
    assert!(untrust_workspace(ws).unwrap());
    assert!(!untrust_workspace(ws).unwrap(), "already untrusted");
    assert!(!is_tool_allowed(ws, "write_file").await);
}

/// A saved "always allow" is for the exact tool asked about, server included
/// (SPEC R-PERM.1.4): it never answers for a tool of the same name on another
/// server, or for ahma's own, and a trusted folder answers for neither
/// external one.
#[tokio::test]
async fn a_saved_answer_never_reaches_a_namesake_on_another_server() {
    let home = TempDir::new().unwrap();
    // SAFETY: set once, before any approvals call, in a process running only
    // this test.
    unsafe { std::env::set_var("AHMA_TEST_HOME", home.path()) };

    let own_dir = TempDir::new().unwrap();
    let ext_dir = TempDir::new().unwrap();
    let (own, ext) = (own_dir.path(), ext_dir.path());

    // Saved for ahma's own tool: the external namesakes still ask.
    remember_tool_approval(own, "read_file").unwrap();
    assert!(is_tool_allowed(own, "read_file").await);
    assert!(!is_tool_allowed(own, "files::read_file").await);
    assert!(!is_tool_allowed(own, "a::files::read_file").await);

    // Saved for one server's tool: ahma's own, and another server's, still ask.
    remember_tool_approval(ext, "files::read_file").unwrap();
    assert!(is_tool_allowed(ext, "files::read_file").await);
    assert!(!is_tool_allowed(ext, "read_file").await);
    assert!(!is_tool_allowed(ext, "backup::read_file").await);

    // Trust on top of a saved answer for ahma's tool changes neither.
    trust_workspace(own).expect("trusting a folder persists");
    assert!(!is_tool_allowed(own, "files::read_file").await);
    assert!(!covered_by_trust("files::read_file"));
}
