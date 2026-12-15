//! The tools: each takes JSON arguments, calls the engine, and returns
//! its result as JSON.

use std::path::Path;

use graftwood_engine::{Edit, EditOptions, FolderOptions, GitChanges, Options, Scope};
use schemars::{JsonSchema, schema_for};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

struct Tool {
    name: &'static str,
    title: &'static str,
    description: &'static str,
    input_schema: fn() -> Value,
    run: fn(Value) -> Result<Value, String>,
    /// Whether it only reads. The one tool that doesn't writes files.
    read_only: bool,
}

const TOOLS: &[Tool] = &[
    Tool {
        name: "git_changes",
        title: "Changes in a Git repository",
        description: "Compare the changes in a Git repository, file by file: by default \
            every uncommitted change, staged or not, plus untracked files (the working tree \
            against HEAD). Also the unstaged or staged changes alone, or a branch's changes \
            since it forked from a base branch. Reads the repository directly; no git \
            install is needed. Each file's change_kind says whether its change is to \
            logic, only to comments, or only to formatting. For a large change, call it \
            with hunks: false for an overview of files and changed definitions, then with \
            paths for the files you need in full.",
        input_schema: schema::<GitChangesArgs>,
        run: |args| git_changes(parse(args)?),
        read_only: true,
    },
    Tool {
        name: "check_scope",
        title: "Check a change stays in scope",
        description: "Check that a repository's changes stay within what a task allowed: \
            some files, some definitions, or both. Returns every change outside them: a \
            definition that isn't allowed, a change outside any definition (imports, \
            top-level code), or a whole file in a language without definitions. \
            Formatting-only changes are ignored. By default checks every uncommitted \
            change; run it before reporting a task done.",
        input_schema: schema::<CheckScopeArgs>,
        run: |args| check_scope(parse(args)?),
        read_only: true,
    },
    Tool {
        name: "compare_files",
        title: "Compare two files",
        description: "Compare two files: their line hunks, each with a stable id, and \
            the definitions that changed (functions, methods, classes, JSON and YAML keys).",
        input_schema: schema::<CompareFilesArgs>,
        run: |args| compare_files(parse(args)?),
        read_only: true,
    },
    Tool {
        name: "compare_folders",
        title: "Compare two folders",
        description: "List the files and folders that differ between two folders: added, \
            removed or modified, compared byte for byte, with sizes and modified times. \
            Hidden files and those a .gitignore excludes are skipped unless asked for. \
            Use compare_files on a modified pair to see what changed inside it.",
        input_schema: schema::<CompareFoldersArgs>,
        run: |args| compare_folders(parse(args)?),
        read_only: true,
    },
    Tool {
        name: "apply_edits",
        title: "Edit files by quoting code",
        description: "Edit files: each edit names a file, optionally a definition in it \
            (`Token::refresh` or just `refresh`), the exact text to replace there, which \
            must occur exactly once, and its replacement. Edits apply in order and all or \
            none: one that fails changes nothing and says why (text not found, found \
            twice, an unknown or ambiguous definition). A result with new syntax errors \
            is refused. Writes directly, with Git as the undo; a file Git can't restore \
            (untracked, or with uncommitted changes) is first copied to \
            .graftwood/backups. Returns each file's diff. Use dry_run to preview.",
        input_schema: schema::<ApplyEditsArgs>,
        run: |args| apply_edits(parse(args)?),
        read_only: false,
    },
];

/// `tools/list`'s answer.
pub fn list() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|tool| {
            json!({
                "name": tool.name,
                "title": tool.title,
                "description": tool.description,
                "inputSchema": (tool.input_schema)(),
                "annotations": if tool.read_only {
                    json!({ "readOnlyHint": true, "openWorldHint": false })
                } else {
                    json!({
                        "readOnlyHint": false,
                        "destructiveHint": true,
                        "idempotentHint": false,
                        "openWorldHint": false,
                    })
                },
            })
        })
        .collect()
}

/// `tools/call`. An unknown tool is a protocol error; a tool that fails,
/// bad arguments included, returns an error result the agent can read
/// and correct.
pub fn call(params: &Value) -> Result<Value, String> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    let tool = TOOLS
        .iter()
        .find(|t| t.name == name)
        .ok_or_else(|| format!("unknown tool {name:?}"))?;
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Ok(match (tool.run)(args) {
        Ok(value) => json!({
            "content": [{ "type": "text", "text": value.to_string() }],
            "structuredContent": value,
            "isError": false,
        }),
        Err(message) => json!({
            "content": [{ "type": "text", "text": message }],
            "isError": true,
        }),
    })
}

/// An argument type's JSON Schema, without the keys MCP doesn't use.
fn schema<T: JsonSchema>() -> Value {
    let mut schema = serde_json::to_value(schema_for!(T)).expect("a schema is JSON");
    if let Some(object) = schema.as_object_mut() {
        object.remove("$schema");
        object.remove("title");
    }
    schema
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("bad arguments: {e}"))
}

/// Which changes `git_changes` compares.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Changes {
    /// The working tree against HEAD: everything not yet committed.
    #[default]
    Uncommitted,
    /// The working tree against the index: what `git diff` shows.
    Unstaged,
    /// The index against HEAD: what `git diff --staged` shows.
    Staged,
    /// A branch's changes since it forked from `base`:
    /// `git diff base...branch`. The checked-out branch unless `branch`
    /// names another.
    Branch,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct GitChangesArgs {
    /// Any folder inside the repository: absolute, or relative to the
    /// server's working directory.
    path: String,
    /// Which changes to compare. Default: uncommitted.
    #[serde(default)]
    changes: Changes,
    /// The branch or revision to compare with, when `changes` is
    /// `branch`. Usually `main`.
    #[serde(default)]
    base: Option<String>,
    /// The branch to review, when `changes` is `branch`: an agent's
    /// branch, say. It needn't be checked out. Default: the checked-out
    /// branch.
    #[serde(default)]
    branch: Option<String>,
    /// Only these files, or the files under these folders: paths
    /// relative to the repository root, with `/`.
    #[serde(default)]
    paths: Option<Vec<String>>,
    /// Include each file's line hunks. With false, each file has a
    /// `hunk_count` instead: an overview of a large change.
    #[serde(default = "yes")]
    hunks: bool,
    /// Treat comment-only changes as unchanged in `functions` and
    /// `syntactic_changes`. The line hunks still show them.
    #[serde(default)]
    ignore_comments: bool,
    /// Also return each file's token-level structural diff. Large;
    /// rarely needed.
    #[serde(default)]
    include_structural: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CheckScopeArgs {
    /// Any folder inside the repository: absolute, or relative to the
    /// server's working directory.
    path: String,
    /// Files in which any change is allowed: globs relative to the
    /// repository root, such as `src/auth/**`, or folders.
    #[serde(default)]
    files: Vec<String>,
    /// Definitions that may change: `refresh_token`,
    /// `Token::refresh_token`, a container such as `Token` (allowing
    /// everything inside it), or `src/auth/token.rs#refresh_token` to
    /// limit a name to some files.
    #[serde(default)]
    definitions: Vec<String>,
    /// Which changes to check. Default: uncommitted.
    #[serde(default)]
    changes: Changes,
    /// The branch to compare with, when `changes` is `branch`.
    #[serde(default)]
    base: Option<String>,
    /// The branch to check, when `changes` is `branch`. It needn't be
    /// checked out. Default: the checked-out branch.
    #[serde(default)]
    branch: Option<String>,
    /// Ignore comment-only changes too, like formatting.
    #[serde(default)]
    ignore_comments: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CompareFilesArgs {
    /// The old version's path: absolute, or relative to the server's
    /// working directory.
    old: String,
    /// The new version's path.
    new: String,
    /// Treat comment-only changes as unchanged in `functions` and
    /// `syntactic_changes`. The line hunks still show them.
    #[serde(default)]
    ignore_comments: bool,
    /// Also return the token-level structural diff. Large; rarely
    /// needed.
    #[serde(default)]
    include_structural: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CompareFoldersArgs {
    /// The old folder: absolute, or relative to the server's working
    /// directory.
    old: String,
    /// The new folder.
    new: String,
    /// Include hidden files and those a .gitignore excludes.
    #[serde(default)]
    include_ignored: bool,
    /// List identical entries too, not only the ones that differ.
    #[serde(default)]
    include_unchanged: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ApplyEditsArgs {
    /// The folder edit paths are relative to, usually the repository
    /// root: absolute, or relative to the server's working directory.
    root: String,
    /// The edits, applied in order.
    edits: Vec<Edit>,
    /// Check the edits and return the diffs without writing anything.
    #[serde(default)]
    dry_run: bool,
    /// Write even if the result has syntax errors the original didn't.
    #[serde(default)]
    allow_syntax_errors: bool,
    /// Also return each file's token-level structural diff. Large;
    /// rarely needed.
    #[serde(default)]
    include_structural: bool,
}

/// The engine's choice of changes, from a tool's arguments.
fn which(
    changes: Changes,
    base: Option<String>,
    branch: Option<String>,
) -> Result<GitChanges, String> {
    if branch.is_some() && !matches!(changes, Changes::Branch) {
        return Err("branch needs changes: \"branch\" and a base".into());
    }
    Ok(match (changes, base) {
        (Changes::Uncommitted, _) => GitChanges::Uncommitted,
        (Changes::Unstaged, _) => GitChanges::Unstaged,
        (Changes::Staged, _) => GitChanges::Staged,
        (Changes::Branch, Some(base)) => GitChanges::Branch { base, head: branch },
        (Changes::Branch, None) => {
            return Err("give base, such as \"main\", to compare a branch".into());
        }
    })
}

fn check_scope(args: CheckScopeArgs) -> Result<Value, String> {
    if args.files.is_empty() && args.definitions.is_empty() {
        return Err("give files, definitions or both: what the task may change".into());
    }
    let changes = which(args.changes, args.base, args.branch)?;
    let options = Options {
        ignore_comments: args.ignore_comments,
    };
    let report = graftwood_engine::compare_git(Path::new(&args.path), &changes, &options)
        .map_err(|e| format!("{}: {e}", args.path))?;
    let scope = Scope {
        files: args.files,
        definitions: args.definitions,
    };
    let result = graftwood_engine::check_scope(&report, &scope).map_err(|e| e.to_string())?;
    serde_json::to_value(&result).map_err(|e| e.to_string())
}

fn apply_edits(args: ApplyEditsArgs) -> Result<Value, String> {
    if args.edits.is_empty() {
        return Err("give at least one edit".into());
    }
    let options = EditOptions {
        dry_run: args.dry_run,
        allow_syntax_errors: args.allow_syntax_errors,
    };
    let result = graftwood_engine::apply_edits(Path::new(&args.root), &args.edits, &options)
        .map_err(|e| e.to_string())?;
    let mut value = serde_json::to_value(&result).map_err(|e| e.to_string())?;
    if !args.include_structural {
        for file in files_mut(&mut value) {
            if let Some(comparison) = file.get_mut("comparison").and_then(Value::as_object_mut) {
                comparison.remove("structural");
            }
        }
    }
    Ok(value)
}

fn git_changes(args: GitChangesArgs) -> Result<Value, String> {
    let changes = which(args.changes, args.base, args.branch)?;
    let options = Options {
        ignore_comments: args.ignore_comments,
    };
    let mut report = graftwood_engine::compare_git(Path::new(&args.path), &changes, &options)
        .map_err(|e| format!("{}: {e}", args.path))?;
    if let Some(wanted) = &args.paths {
        report.files.retain(|file| {
            let path = file
                .new_path
                .as_deref()
                .or(file.old_path.as_deref())
                .unwrap_or("");
            wanted.iter().any(|w| within(path, w))
        });
    }
    let mut value = report_json(&report, args.include_structural)?;
    if !args.hunks {
        for file in files_mut(&mut value) {
            if let Some(hunks) = file.remove("line_hunks") {
                let count = hunks.as_array().map_or(0, Vec::len);
                file.insert("hunk_count".into(), count.into());
            }
        }
    }
    Ok(value)
}

/// Whether `path` is `wanted`, or inside the folder `wanted`.
fn within(path: &str, wanted: &str) -> bool {
    let wanted = wanted.trim_start_matches("./").trim_end_matches('/');
    wanted.is_empty()
        || path == wanted
        || path
            .strip_prefix(wanted)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn compare_files(args: CompareFilesArgs) -> Result<Value, String> {
    let options = Options {
        ignore_comments: args.ignore_comments,
    };
    let report =
        graftwood_engine::compare_files(Path::new(&args.old), Path::new(&args.new), &options)
            .map_err(|e| e.to_string())?;
    report_json(&report, args.include_structural)
}

fn compare_folders(args: CompareFoldersArgs) -> Result<Value, String> {
    let options = FolderOptions {
        include_ignored: args.include_ignored,
    };
    let report =
        graftwood_engine::compare_folders(Path::new(&args.old), Path::new(&args.new), &options)
            .map_err(|e| e.to_string())?;
    let mut value = serde_json::to_value(&report).map_err(|e| e.to_string())?;
    if !args.include_unchanged {
        if let Some(entries) = value.get_mut("entries").and_then(Value::as_array_mut) {
            entries.retain(|e| e["status"] != "unchanged");
        }
    }
    Ok(value)
}

/// A file report as JSON. The token-level structural diff is left out
/// unless asked for: agents read the hunks and definitions.
fn report_json(report: &graftwood_engine::Report, structural: bool) -> Result<Value, String> {
    let mut value = serde_json::to_value(report).map_err(|e| e.to_string())?;
    if !structural {
        for file in files_mut(&mut value) {
            file.remove("structural");
        }
    }
    Ok(value)
}

/// Each file object in a report's JSON.
fn files_mut(report: &mut Value) -> impl Iterator<Item = &mut serde_json::Map<String, Value>> {
    report
        .get_mut("files")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object_mut)
}
