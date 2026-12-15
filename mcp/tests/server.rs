//! The MCP server, driven by scripted JSON-RPC messages.

use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

/// Sends each message as one line and returns the replies in order.
fn session(messages: &[Value]) -> Vec<Value> {
    let input: String = messages.iter().map(|m| format!("{m}\n")).collect();
    let mut output = Vec::new();
    graftwood_mcp::serve(input.as_bytes(), &mut output).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn request(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn call(tool: &str, arguments: Value) -> Value {
    let replies = session(&[request(
        1,
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    )]);
    replies[0]["result"].clone()
}

fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    for (file, content) in files {
        let path = dir.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }
    dir
}

#[test]
fn initialize_agrees_on_a_protocol_version() {
    let replies = session(&[
        request(1, "initialize", json!({ "protocolVersion": "2025-06-18" })),
        // A notification: no reply.
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
        request(2, "initialize", json!({ "protocolVersion": "1999-01-01" })),
        request(3, "ping", json!({})),
    ]);
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["id"], 1);
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(replies[0]["result"]["serverInfo"]["name"], "graftwood");
    assert!(replies[0]["result"]["capabilities"]["tools"].is_object());
    // An unknown version gets the newest this server speaks.
    assert_eq!(replies[1]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(
        replies[2],
        json!({ "jsonrpc": "2.0", "id": 3, "result": {} })
    );
}

#[test]
fn bad_messages_get_json_rpc_errors() {
    let input = "not json\n{\"jsonrpc\":\"2.0\",\"id\":\"a\",\"method\":\"nope\"}\n";
    let mut output = Vec::new();
    graftwood_mcp::serve(input.as_bytes(), &mut output).unwrap();
    let replies: Vec<Value> = String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1]["id"], "a");
    assert_eq!(replies[1]["error"]["code"], -32601);

    let unknown = session(&[request(1, "tools/call", json!({ "name": "nope" }))]);
    assert_eq!(unknown[0]["error"]["code"], -32602);
}

#[test]
fn tools_are_listed_with_input_schemas() {
    let replies = session(&[request(1, "tools/list", json!({}))]);
    let tools = replies[0]["result"]["tools"].as_array().unwrap();
    let names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "git_changes",
            "check_scope",
            "compare_files",
            "compare_folders",
            "apply_edits"
        ]
    );
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object", "{}", tool["name"]);
        let writes = tool["name"] == "apply_edits";
        assert_eq!(tool["annotations"]["readOnlyHint"], !writes);
    }
    let apply = &tools[4]["inputSchema"];
    assert_eq!(apply["required"], json!(["root", "edits"]));
    let edit = &apply["$defs"]["Edit"];
    assert_eq!(edit["required"], json!(["path", "find", "replace"]));
    let git = &tools[0]["inputSchema"];
    assert_eq!(git["required"], json!(["path"]));
    assert!(git["properties"]["path"]["description"].is_string());
}

#[test]
fn compare_files_returns_hunks_and_definitions_but_not_tokens() {
    let dir = fixture(
        "mcp_files",
        &[
            ("a.rs", "fn total() -> i32 {\n    1\n}\n"),
            ("b.rs", "fn total() -> i32 {\n    2\n}\n"),
        ],
    );
    let result = call(
        "compare_files",
        json!({ "old": dir.join("a.rs"), "new": dir.join("b.rs") }),
    );
    assert_eq!(result["isError"], false);
    let file = &result["structuredContent"]["files"][0];
    assert_eq!(file["status"], "modified");
    assert_eq!(file["functions"][0]["name"], "total");
    assert_eq!(file["line_hunks"].as_array().unwrap().len(), 1);
    assert!(file.get("structural").is_none());
    // The text content is the same JSON, for clients that read only text.
    let text: Value = serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text, result["structuredContent"]);

    let full = call(
        "compare_files",
        json!({ "old": dir.join("a.rs"), "new": dir.join("b.rs"), "include_structural": true }),
    );
    assert!(full["structuredContent"]["files"][0]["structural"].is_object());
}

#[test]
fn tool_failures_are_results_the_agent_can_read() {
    let missing = call(
        "compare_files",
        json!({ "old": "/no/such/a.rs", "new": "/no/such/b.rs" }),
    );
    assert_eq!(missing["isError"], true);
    assert!(missing["content"][0]["text"].is_string());

    let bad = call("compare_files", json!({ "old": 3 }));
    assert_eq!(bad["isError"], true);
    assert!(
        bad["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("bad arguments")
    );

    let no_base = call("git_changes", json!({ "path": ".", "changes": "branch" }));
    assert_eq!(no_base["isError"], true);
    assert!(
        no_base["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("base")
    );
}

#[test]
fn compare_folders_lists_only_what_differs_unless_asked() {
    let old = fixture(
        "mcp_folders/old",
        &[("same.txt", "1"), ("changed.txt", "1")],
    );
    let new = fixture(
        "mcp_folders/new",
        &[("same.txt", "1"), ("changed.txt", "2")],
    );
    let paths = |result: &Value| -> Vec<String> {
        result["structuredContent"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let changed = call("compare_folders", json!({ "old": old, "new": new }));
    assert_eq!(paths(&changed), ["changed.txt"]);
    let all = call(
        "compare_folders",
        json!({ "old": old, "new": new, "include_unchanged": true }),
    );
    assert_eq!(paths(&all), ["changed.txt", "same.txt"]);
}

/// Runs `git` to build a fixture; the server itself never does.
fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
fn git_changes_can_be_an_overview_or_just_some_paths() {
    let dir = fixture(
        "mcp_git",
        &[
            ("src/a.rs", "fn a() {}\n"),
            ("src/ab.rs", "fn ab() {}\n"),
            ("Cargo.lock", "x\n"),
        ],
    );
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    fs::write(dir.join("src/a.rs"), "fn a() { 1 }\n").unwrap();
    fs::write(dir.join("src/ab.rs"), "fn ab() { 1 }\n").unwrap();
    fs::write(dir.join("Cargo.lock"), "y\n").unwrap();

    let paths = |result: &Value| -> Vec<String> {
        result["structuredContent"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["new_path"].as_str().unwrap().to_owned())
            .collect()
    };
    let overview = call("git_changes", json!({ "path": dir, "hunks": false }));
    assert_eq!(paths(&overview), ["Cargo.lock", "src/a.rs", "src/ab.rs"]);
    let a = &overview["structuredContent"]["files"][1];
    assert_eq!(a["hunk_count"], 1);
    assert_eq!(a["change_kind"], "logic");
    assert!(a.get("line_hunks").is_none());
    assert_eq!(a["functions"][0]["name"], "a");

    // A folder takes what's under it; a file only itself, not src/ab.rs.
    let folder = call("git_changes", json!({ "path": dir, "paths": ["src/"] }));
    assert_eq!(paths(&folder), ["src/a.rs", "src/ab.rs"]);
    let file = call("git_changes", json!({ "path": dir, "paths": ["src/a.rs"] }));
    assert_eq!(paths(&file), ["src/a.rs"]);
    assert!(file["structuredContent"]["files"][0]["line_hunks"].is_array());
}

#[test]
fn check_scope_lists_what_the_task_did_not_allow() {
    let dir = fixture(
        "mcp_scope",
        &[(
            "src/lib.rs",
            "fn a() -> i32 {\n    1\n}\n\nfn b() -> i32 {\n    1\n}\n",
        )],
    );
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    fs::write(
        dir.join("src/lib.rs"),
        "fn a() -> i32 {\n    2\n}\n\nfn b() -> i32 {\n    2\n}\n",
    )
    .unwrap();
    fs::write(dir.join("notes.md"), "# Notes\n").unwrap();

    let result = call("check_scope", json!({ "path": dir, "definitions": ["a"] }));
    assert_eq!(result["isError"], false);
    let report = &result["structuredContent"];
    assert_eq!(report["in_scope"], false);
    let outside: Vec<String> = report["outside"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| {
            format!(
                "{} {}",
                o["path"].as_str().unwrap(),
                o["reason"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(outside, ["notes.md file", "src/lib.rs definition"]);

    let ok = call(
        "check_scope",
        json!({ "path": dir, "files": ["*.md"], "definitions": ["a", "b"] }),
    );
    assert_eq!(ok["structuredContent"]["in_scope"], true);

    let nothing = call("check_scope", json!({ "path": dir }));
    assert_eq!(nothing["isError"], true);

    // An agent's branch, checked without checking it out.
    git(&dir, &["switch", "-q", "-c", "agent"]);
    git(&dir, &["commit", "-q", "-am", "agent work"]);
    git(&dir, &["switch", "-q", "main"]);
    let branch = call(
        "check_scope",
        json!({ "path": dir, "definitions": ["a"], "changes": "branch", "base": "main", "branch": "agent" }),
    );
    let outside = &branch["structuredContent"]["outside"];
    assert_eq!(outside.as_array().unwrap().len(), 1, "{branch}");
    assert_eq!(outside[0]["definition"], "b");
    let wrong = call(
        "check_scope",
        json!({ "path": dir, "definitions": ["a"], "branch": "agent" }),
    );
    assert_eq!(wrong["isError"], true);
}

#[test]
fn apply_edits_writes_all_or_nothing_and_returns_the_diff() {
    let dir = fixture(
        "mcp_apply",
        &[(
            "src/lib.rs",
            "fn a() -> i32 {\n    1\n}\n\nfn b() -> i32 {\n    1\n}\n",
        )],
    );
    // Its own repository, so backups never land in this one.
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    let original = fs::read_to_string(dir.join("src/lib.rs")).unwrap();

    let edit = |definition: &str| {
        json!({
            "path": "src/lib.rs", "definition": definition, "find": "    1\n", "replace": "    2\n"
        })
    };
    let failed = call(
        "apply_edits",
        json!({ "root": dir, "edits": [edit("b"), edit("c")] }),
    );
    assert_eq!(failed["isError"], true);
    let message = failed["content"][0]["text"].as_str().unwrap();
    assert!(
        message.starts_with("edit 2: no definition named c"),
        "{message}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        original
    );

    let done = call("apply_edits", json!({ "root": dir, "edits": [edit("b")] }));
    assert_eq!(done["isError"], false);
    let file = &done["structuredContent"]["files"][0];
    assert_eq!(file["path"], "src/lib.rs");
    assert!(file.get("backup").is_none());
    assert_eq!(file["comparison"]["line_hunks"][0]["new"]["start"], 6);
    assert!(file["comparison"].get("structural").is_none());
    assert_eq!(
        fs::read_to_string(dir.join("src/lib.rs")).unwrap(),
        "fn a() -> i32 {\n    1\n}\n\nfn b() -> i32 {\n    2\n}\n"
    );
}
