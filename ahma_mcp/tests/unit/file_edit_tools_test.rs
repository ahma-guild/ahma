//! The file tools over the MCP wire: read, then edit, then patch — the order a
//! model uses them in, with the rules that make it safe (read before edit, one
//! place per edit, all or nothing).

use ahma_mcp::test_utils::in_process::{InProcessMcp, create_in_process_mcp_with_scope};
use anyhow::Result;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};

fn text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

async fn call(
    mcp: &InProcessMcp,
    tool: &'static str,
    args: Value,
) -> Result<CallToolResult, String> {
    let params = CallToolRequestParams::new(tool)
        .with_arguments(args.as_object().cloned().unwrap_or_default());
    mcp.client
        .call_tool(params)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn read_edit_and_patch_over_the_wire() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = dunce::canonicalize(temp.path())?;
    let tools = root.join(".ahma");
    tokio::fs::create_dir_all(&tools).await?;
    let mcp = create_in_process_mcp_with_scope(&tools, vec![root.clone()]).await?;
    let file = root.join("lib.rs");
    tokio::fs::write(&file, "fn a() {}\nfn b() {}\nfn c() {}\n").await?;
    let path = file.to_string_lossy().to_string();

    // Editing a file this session has not read is refused.
    let err = call(
        &mcp,
        "multi_edit",
        json!({"path": path, "edits": [{"old_str": "fn a() {}", "new_str": "fn a1() {}"}]}),
    )
    .await
    .unwrap_err();
    assert!(err.contains("read_file first"), "{err}");

    let read = text(
        &call(&mcp, "read_file", json!({"path": path}))
            .await
            .unwrap(),
    );
    assert!(read.starts_with("     1\tfn a() {}"), "{read}");

    let edited = text(
        &call(
            &mcp,
            "multi_edit",
            json!({"path": path, "edits": [
                {"old_str": "fn a() {}", "new_str": "fn a1() {}"},
                {"old_str": "fn c() {}", "new_str": "fn c1() {}"}
            ]}),
        )
        .await
        .unwrap(),
    );
    assert!(edited.contains("2 replacements"), "{edited}");
    assert!(
        edited.contains("fn a1() {}"),
        "the result shows the edited lines: {edited}"
    );

    // Our own edit refreshed the stamp: a follow-up patch needs no re-read.
    let patch = "*** Begin Patch\n*** Update File: lib.rs\n-fn b() {}\n+fn b1() {}\n*** Add File: new.rs\n+pub fn n() {}\n*** End Patch";
    let applied = text(
        &call(
            &mcp,
            "apply_patch",
            json!({"patch": patch, "base_dir": root.to_string_lossy()}),
        )
        .await
        .unwrap(),
    );
    assert!(
        applied.contains("M lib.rs") && applied.contains("A new.rs"),
        "{applied}"
    );
    assert_eq!(
        tokio::fs::read_to_string(&file).await?,
        "fn a1() {}\nfn b1() {}\nfn c1() {}\n"
    );
    Ok(())
}

/// A relative path is below the workspace, wherever the server's own process
/// is (SPEC R26.8). A hub's worker runs in the hub's runtime directory (SPEC
/// R-HUB.12), so read against the process's directory `read_file
/// {"path": "notes/plan.md"}` named a file that is not there, while
/// `apply_patch`, `file_search` and `grep_search` already looked below the
/// workspace.
#[tokio::test]
async fn a_relative_path_is_below_the_workspace_not_the_servers_directory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    // The workspace is a folder of the temporary directory, so the test has
    // somewhere outside it that is its own.
    let root = dunce::canonicalize(temp.path())?.join("ws");
    tokio::fs::create_dir_all(&root).await?;
    assert_ne!(
        dunce::canonicalize(std::env::current_dir()?)?,
        root,
        "the test needs a workspace that is not the directory it runs in"
    );
    let tools = root.join(".ahma");
    tokio::fs::create_dir_all(&tools).await?;
    let mcp = create_in_process_mcp_with_scope(&tools, vec![root.clone()]).await?;
    let notes = root.join("notes");
    tokio::fs::create_dir_all(&notes).await?;
    tokio::fs::write(notes.join("plan.md"), "one\ntwo\n").await?;

    let read = text(
        &call(&mcp, "read_file", json!({"path": "notes/plan.md"}))
            .await
            .unwrap(),
    );
    assert!(read.starts_with("     1\tone"), "{read}");

    let listed = text(
        &call(&mcp, "list_dir", json!({"path": "notes"}))
            .await
            .unwrap(),
    );
    assert!(listed.contains("plan.md"), "{listed}");
    let listed = text(&call(&mcp, "list_dir", json!({})).await.unwrap());
    assert!(
        listed.contains("notes"),
        "no path is the workspace: {listed}"
    );

    // The read above is a read of the same file the edits name.
    call(
        &mcp,
        "replace_in_file",
        json!({"path": "notes/plan.md", "old_str": "one", "new_str": "first"}),
    )
    .await
    .unwrap();
    call(
        &mcp,
        "multi_edit",
        json!({"path": "notes/plan.md", "edits": [{"old_str": "two", "new_str": "second"}]}),
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::fs::read_to_string(notes.join("plan.md")).await?,
        "first\nsecond\n"
    );

    call(
        &mcp,
        "write_file",
        json!({"path": "notes/new.md", "content": "made here\n"}),
    )
    .await
    .unwrap();
    assert_eq!(
        tokio::fs::read_to_string(notes.join("new.md")).await?,
        "made here\n"
    );

    // A file read by one spelling is the file the other spelling edits.
    let absolute = notes.join("new.md").to_string_lossy().to_string();
    call(
        &mcp,
        "replace_in_file",
        json!({"path": absolute, "old_str": "made here", "new_str": "edited"}),
    )
    .await
    .unwrap();

    // A search told where to look by a relative folder looks below the workspace.
    let found = text(
        &call(
            &mcp,
            "file_search",
            json!({"pattern": "*.md", "base_dir": "notes"}),
        )
        .await
        .unwrap(),
    );
    assert!(found.contains("plan.md"), "{found}");

    // Below the workspace is still checked: a relative path that climbs out
    // is refused, as an absolute one outside is.
    tokio::fs::write(root.parent().unwrap().join("outside.txt"), "no\n").await?;
    let refused = call(&mcp, "read_file", json!({"path": "../outside.txt"})).await;
    let refused = match refused {
        Err(e) => e,
        Ok(result) => {
            assert_eq!(result.is_error, Some(true), "{}", text(&result));
            text(&result)
        }
    };
    assert!(!refused.contains("no\n"), "{refused}");
    Ok(())
}
