//! The tools ahma's own Files panel calls (SPEC R26.7), over the MCP wire:
//! `files_list` and `files_read` answer a panel a person looks at, are offered
//! to no model, and refuse what is outside the folder the panel is rooted at.

use ahma_mcp::test_utils::in_process::{InProcessMcp, create_in_process_mcp_with_scope};
use anyhow::Result;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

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

/// A server scoped to a temp directory holding a workspace (a git repository,
/// so `.gitignore` applies) and a second folder beside it, also in scope.
async fn workspace() -> Result<(InProcessMcp, tempfile::TempDir, PathBuf, PathBuf)> {
    let temp = tempfile::tempdir()?;
    let top = dunce::canonicalize(temp.path())?;
    let ws = top.join("ws");
    let beside = top.join("beside");
    for dir in [
        ws.join(".git"),
        ws.join("docs"),
        ws.join("target"),
        beside.clone(),
    ] {
        tokio::fs::create_dir_all(dir).await?;
    }
    tokio::fs::write(ws.join(".gitignore"), "target/\n").await?;
    tokio::fs::write(ws.join(".env"), "SECRET=1").await?;
    tokio::fs::write(ws.join("README.md"), "# Title\r\n\r\nText.\r\n").await?;
    tokio::fs::write(ws.join("docs").join("guide.md"), "guide").await?;
    tokio::fs::write(ws.join("target").join("built.md"), "built").await?;
    tokio::fs::write(beside.join("other.md"), "other").await?;
    let tools = top.join(".ahma");
    tokio::fs::create_dir_all(&tools).await?;
    let mcp = create_in_process_mcp_with_scope(&tools, vec![top]).await?;
    Ok((mcp, temp, ws, beside))
}

fn names(listing: &Value) -> Vec<&str> {
    listing["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| e["name"].as_str().expect("name"))
        .collect()
}

fn s(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[tokio::test]
async fn a_folder_is_listed_as_a_person_browsing_sees_it() -> Result<()> {
    let (mcp, _temp, ws, _beside) = workspace().await?;

    let result = call(&mcp, "files_list", json!({"path": s(&ws), "root": s(&ws)}))
        .await
        .unwrap();
    let listing: Value = serde_json::from_str(&text(&result))?;
    assert_eq!(listing["path"], json!(s(&ws)));
    assert_eq!(
        names(&listing),
        ["docs", "README.md"],
        "no hidden entry, nothing .gitignore leaves out: {listing}"
    );
    assert_eq!(listing["entries"][0]["is_dir"], json!(true));
    assert_eq!(listing["entries"][1]["size_bytes"], json!(18));
    assert_eq!(listing["truncated"], json!(false));

    let found = call(
        &mcp,
        "files_list",
        json!({"path": s(&ws), "root": s(&ws), "query": "GUIDE"}),
    )
    .await
    .unwrap();
    let found: Value = serde_json::from_str(&text(&found))?;
    assert_eq!(names(&found), ["docs/guide.md"]);

    let _ = mcp.client.cancel().await;
    Ok(())
}

#[tokio::test]
async fn a_document_is_read_whole_and_is_not_the_models_read() -> Result<()> {
    let (mcp, _temp, ws, _beside) = workspace().await?;
    let readme = s(&ws.join("README.md"));

    let result = call(&mcp, "files_read", json!({"path": readme, "root": s(&ws)}))
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(
        text(&result),
        "# Title\r\n\r\nText.\r\n",
        "the file as it is: no line numbers, its own line ends"
    );

    // A person opening a file is not the model reading it (R26.1): the model
    // may still not overwrite what it has not seen.
    let err = call(
        &mcp,
        "write_file",
        json!({"path": readme, "content": "overwritten"}),
    )
    .await
    .unwrap_err();
    assert!(err.contains("has not been read"), "{err}");

    let _ = mcp.client.cancel().await;
    Ok(())
}

#[tokio::test]
async fn what_is_outside_the_panels_root_is_refused() -> Result<()> {
    let (mcp, _temp, ws, beside) = workspace().await?;

    // `beside` is inside the session's scope, and still not the panel's.
    for (tool, path) in [
        ("files_list", s(&beside)),
        ("files_read", s(&beside.join("other.md"))),
    ] {
        let err = call(&mcp, tool, json!({"path": path, "root": s(&ws)}))
            .await
            .unwrap_err();
        assert!(err.contains("outside"), "{tool}: {err}");
    }
    // Both arguments are required: a panel is always rooted somewhere.
    for (tool, args, missing) in [
        ("files_list", json!({"root": s(&ws)}), "path"),
        ("files_read", json!({"root": s(&ws)}), "path"),
        ("files_list", json!({"path": s(&ws)}), "root"),
        (
            "files_read",
            json!({"path": s(&ws.join("README.md"))}),
            "root",
        ),
    ] {
        let err = call(&mcp, tool, args).await.unwrap_err();
        assert!(err.contains(missing), "{tool} without {missing}: {err}");
    }
    // A relative path would be read against the worker's own directory.
    let err = call(
        &mcp,
        "files_read",
        json!({"path": "README.md", "root": s(&ws)}),
    )
    .await
    .unwrap_err();
    assert!(err.contains("absolute"), "{err}");

    // "No hidden files read": what the listing leaves out is not opened by
    // naming it.
    for unseen in [ws.join(".env"), ws.join("target").join("built.md")] {
        let err = call(
            &mcp,
            "files_read",
            json!({"path": s(&unseen), "root": s(&ws)}),
        )
        .await
        .unwrap_err();
        assert!(err.contains("not shown"), "{}: {err}", unseen.display());
    }

    let _ = mcp.client.cancel().await;
    Ok(())
}

/// A person who opens the same missing file four times is told the same
/// thing four times. The harness guard that stops a model repeating a failed
/// call (three identical failures) is for models.
#[tokio::test]
async fn a_person_repeating_a_failed_read_is_not_a_model_in_a_loop() -> Result<()> {
    let (mcp, _temp, ws, _beside) = workspace().await?;
    mcp.service.set_app_config(std::sync::Arc::new(
        ahma_mcp::shell::cli::AppConfig::default(),
    ));
    let args = json!({"path": s(&ws.join("missing.md")), "root": s(&ws)});

    let mut answers = Vec::new();
    for _ in 0..4 {
        let answer = match call(&mcp, "files_read", args.clone()).await {
            Ok(result) => text(&result),
            Err(err) => err,
        };
        answers.push(answer);
    }
    assert!(answers[0].contains("does not exist"), "{}", answers[0]);
    assert!(
        answers.iter().all(|a| a == &answers[0]),
        "every try gets the file's own answer: {answers:#?}"
    );

    let _ = mcp.client.cancel().await;
    Ok(())
}

#[tokio::test]
async fn the_surface_tools_are_offered_to_no_model() -> Result<()> {
    let (mcp, _temp, _ws, _beside) = workspace().await?;

    let offered: Vec<String> = mcp
        .client
        .list_all_tools()
        .await?
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(offered.iter().any(|n| n == "read_file"), "{offered:?}");
    for hidden in ["files_list", "files_read"] {
        assert!(!offered.iter().any(|n| n == hidden), "{hidden} is listed");
    }
    let agent: Vec<String> = mcp
        .service
        .get_all_available_tools()
        .await
        .into_iter()
        .map(|t| t.name)
        .collect();
    for hidden in ["files_list", "files_read"] {
        assert!(!agent.iter().any(|n| n == hidden), "{hidden}: agent loop");
        assert!(
            !mcp.service.list_tool_names().iter().any(|n| n == hidden),
            "{hidden}: tool names"
        );
    }

    let _ = mcp.client.cancel().await;
    Ok(())
}
