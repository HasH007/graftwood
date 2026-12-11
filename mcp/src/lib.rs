//! Graftwood's MCP server, run as `graftwood-diff mcp`.
//!
//! Not built yet. It will expose the engine as MCP tools: diff paths or
//! git refs, list and fetch changes, classify them, check scope, and
//! apply edits located by function name and quoted code.

/// Runs the MCP server over stdio until the client disconnects.
pub fn run() -> Result<(), String> {
    Err("the MCP server is not implemented yet".to_owned())
}
