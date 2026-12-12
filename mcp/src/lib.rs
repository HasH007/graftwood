//! Graftwood's MCP server, run as `graftwood-diff mcp`: the engine's
//! comparisons as MCP tools, over stdio.
//!
//! The protocol a tools-only server needs is small, so it is spoken
//! directly: newline-delimited JSON-RPC 2.0 with `initialize`, `ping`,
//! `tools/list` and `tools/call`. (The official Rust SDK needs a newer
//! Rust than the workspace's minimum, and brings an async runtime the
//! engine doesn't use.)

mod tools;

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};

/// Protocol versions this server speaks, newest first. A client asking
/// for another gets the newest, and decides whether to go on.
const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Shown to the agent when it connects.
const INSTRUCTIONS: &str = "Graftwood compares code by its syntax, not just its lines. \
Use git_changes to review work in a Git repository (uncommitted changes, staged ones, or a \
branch since it forked), compare_files for any two files, and compare_folders for two folders. \
For each changed file you get line hunks, each with a stable id, and for Rust, Python, Go, \
Java, C#, JavaScript, TypeScript, JSON and YAML the definitions that changed: functions, \
methods, classes and keys, and whether each was added, removed, renamed, moved, or had its \
signature or body changed. syntactic_changes: false means only formatting changed.";

/// Runs the MCP server over stdio until the client disconnects.
pub fn run() -> Result<(), String> {
    serve(io::stdin().lock(), io::stdout().lock()).map_err(|e| e.to_string())
}

/// Answers each JSON-RPC message read from `input` on `output`, one
/// line each, until `input` ends.
pub fn serve(input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = handle(&line) {
            serde_json::to_writer(&mut output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
    Ok(())
}

/// The reply to one message; `None` for a notification.
fn handle(line: &str) -> Option<Value> {
    let message: Value = match serde_json::from_str(line) {
        Ok(message) => message,
        Err(e) => return Some(error(Value::Null, PARSE_ERROR, &format!("not JSON: {e}"))),
    };
    let Some(message) = message.as_object() else {
        return Some(error(
            Value::Null,
            INVALID_REQUEST,
            "expected one JSON-RPC message",
        ));
    };
    // Notifications have no id; a message with no method is a response,
    // and this server sends no requests. Neither gets a reply.
    let (Some(id), Some(method)) = (
        message.get("id").cloned(),
        message.get("method").and_then(Value::as_str),
    ) else {
        return None;
    };
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => Ok(initialize(&params)),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools::list() })),
        "tools/call" => tools::call(&params).map_err(|e| (INVALID_PARAMS, e)),
        _ => Err((METHOD_NOT_FOUND, format!("unknown method {method}"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => error(id, code, &message),
    })
}

fn initialize(params: &Value) -> Value {
    let asked = params.get("protocolVersion").and_then(Value::as_str);
    let version = asked
        .filter(|v| PROTOCOL_VERSIONS.contains(v))
        .unwrap_or(PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": { "listChanged": false } },
        "serverInfo": {
            "name": "graftwood",
            "title": "Graftwood",
            "version": env!("CARGO_PKG_VERSION"),
        },
        "instructions": INSTRUCTIONS,
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}
