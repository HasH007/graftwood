//! Graftwood's diff engine.
//!
//! [`compare`] diffs two versions of a file and returns both views the
//! product needs:
//! - **line hunks** for Standard mode: a classic line diff whose hunks
//!   have stable IDs and can be copied either way with [`apply_hunk`];
//! - the **structural** result for Dev mode and agents: difftastic's
//!   changed tokens and aligned hunks, and the per-function change list.
//!
//! [`compare_folders`] lists which files differ between two folders, and
//! [`compare_git`] compares the changes in a Git repository;
//! [`git_repository`] says where it is and what is checked out.
//! [`check_scope`] finds the changes outside what a task allowed, and
//! [`apply_edits`] makes edits located by definition and quoted code.
//!
//! Every result serializes to the versioned JSON schema
//! ([`SCHEMA_VERSION`]) that `graftwood-diff --json` prints. This crate
//! has no UI code: the CLI, the MCP server and the desktop app all
//! call it the same way.

mod apply;
mod classify;
mod folders;
mod functions;
mod git;
mod line_hunks;
mod scope;
mod structural;

use std::io;
use std::path::Path;

use graftwood_difft::api;
use serde::Serialize;

pub use apply::{Edit, EditError, EditOptions, EditResult, EditedFile, apply_edits};
pub use classify::ChangeKind;
pub use folders::{
    EntryInfo, EntryKind, FolderEntry, FolderOptions, FolderReport, compare_folders,
};
pub use functions::{DefinitionKind, FunctionChange, FunctionChangeKind, LineSpan};
pub use git::{GitChanges, GitFile, GitRepository, compare_git, git_changed_files, git_repository};
pub use line_hunks::{ApplyError, CopyDirection, LineHunk, LineRange, apply_hunk};
pub use scope::{OutOfScope, Scope, ScopeError, ScopeReason, ScopeReport, check_scope};
pub use structural::{AlignedHunk, Structural, TokenChange, TokenKind};

/// Version of the JSON schema. Bumped on any change that could break a
/// reader: a removed or renamed field, or a changed meaning.
pub const SCHEMA_VERSION: u32 = 1;

/// Settings for a comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Treat comment changes as unchanged in the structural result.
    pub ignore_comments: bool,
}

/// One version of a file: where it is (used for display and language
/// detection) and its bytes, or `None` if it does not exist.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub path: &'a Path,
    pub content: Option<&'a [u8]>,
}

/// How the file changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Added,
    Removed,
    Modified,
    Unchanged,
}

/// How the structural result was computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Parsed and diffed as syntax trees, except for any
    /// `fallback_regions`.
    Structural,
    /// No parser for this file type: a line and word diff.
    Text,
    /// A parser exists but a limit was hit: a line and word diff of the
    /// whole file. `fallback_reason` says which limit.
    TextFallback,
    /// At least one side is binary: no line or token changes.
    Binary,
}

/// The comparison of one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FileComparison {
    /// Path of the old version; `null` when the file was added.
    pub old_path: Option<String>,
    /// Path of the new version; `null` when the file was removed.
    pub new_path: Option<String>,
    pub status: Status,
    /// Detected language, such as "Rust"; `null` for plain text.
    pub language: Option<String>,
    pub mode: Mode,
    /// Why all or part of the file was diffed line by line: for
    /// `text_fallback`, or for `structural` with `fallback_regions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Parts of a `structural` diff that were too large to diff as
    /// syntax, so were diffed line by line. Their changed tokens are
    /// words of a text diff, kind `normal`. Left out when empty.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub fallback_regions: Vec<FallbackRegion>,
    /// False when the bytes changed but difftastic sees no change in
    /// the syntax, such as a reformat.
    pub syntactic_changes: bool,
    /// Whether the change is to logic, only to comments, or only to
    /// formatting. The same with or without `ignore_comments`.
    pub change_kind: ChangeKind,
    /// The line diff for Standard mode. Empty for binary files and for
    /// text that is not UTF-8.
    pub line_hunks: Vec<LineHunk>,
    /// Functions, methods, classes and similar definitions that changed,
    /// in new-file order, then removed ones in old-file order. `null` when
    /// the language has no per-function support, or for binary or
    /// non-UTF-8 files.
    pub functions: Option<Vec<FunctionChange>>,
    pub structural: Structural,
}

/// Lines diffed line by line within a structural diff, 1-based and
/// inclusive on each side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FallbackRegion {
    pub old_lines: LineSpan,
    pub new_lines: LineSpan,
}

impl From<&api::FallbackRegion> for FallbackRegion {
    fn from(r: &api::FallbackRegion) -> Self {
        let span = |lines: &std::ops::Range<u32>| LineSpan {
            start: lines.start + 1,
            end: lines.end,
        };
        Self {
            old_lines: span(&r.lhs_lines),
            new_lines: span(&r.rhs_lines),
        }
    }
}

/// The output of one run: a versioned list of file comparisons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Report {
    pub schema_version: u32,
    pub files: Vec<FileComparison>,
}

impl Report {
    pub fn new(files: Vec<FileComparison>) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            files,
        }
    }
}

/// The JSON Schema (draft 7) of a serialized [`Report`], pretty-printed.
/// Draft 7 because more code generators read it than newer drafts.
#[cfg(feature = "schema")]
pub fn json_schema() -> String {
    let generator = schemars::generate::SchemaSettings::draft07().into_generator();
    let schema = generator.into_root_schema_for::<Report>();
    let mut out = serde_json::to_string_pretty(&schema).expect("a schema serializes");
    out.push('\n');
    out
}

/// The JSON Schema (draft 7) of a serialized [`FolderReport`].
#[cfg(feature = "schema")]
pub fn folder_json_schema() -> String {
    let generator = schemars::generate::SchemaSettings::draft07().into_generator();
    let schema = generator.into_root_schema_for::<FolderReport>();
    let mut out = serde_json::to_string_pretty(&schema).expect("a schema serializes");
    out.push('\n');
    out
}

/// The JSON Schema (draft 7) of a serialized [`EditResult`].
#[cfg(feature = "schema")]
pub fn apply_json_schema() -> String {
    let generator = schemars::generate::SchemaSettings::draft07().into_generator();
    let schema = generator.into_root_schema_for::<EditResult>();
    let mut out = serde_json::to_string_pretty(&schema).expect("a schema serializes");
    out.push('\n');
    out
}

/// The JSON Schema (draft 7) of a serialized [`ScopeReport`].
#[cfg(feature = "schema")]
pub fn scope_json_schema() -> String {
    let generator = schemars::generate::SchemaSettings::draft07().into_generator();
    let schema = generator.into_root_schema_for::<ScopeReport>();
    let mut out = serde_json::to_string_pretty(&schema).expect("a schema serializes");
    out.push('\n');
    out
}

/// Paths in results use `/` on every platform, so output is the same
/// everywhere.
fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Compares two versions of a file.
///
/// # Panics
///
/// If both inputs have no content: there is nothing to compare.
pub fn compare(old: Input<'_>, new: Input<'_>, options: &Options) -> FileComparison {
    assert!(
        old.content.is_some() || new.content.is_some(),
        "compare needs at least one side to exist"
    );

    let detect_path = if new.content.is_some() {
        new.path
    } else {
        old.path
    };
    let difft_options = api::Options {
        ignore_comments: options.ignore_comments,
        ..api::Options::default()
    };
    let diff = api::diff_bytes(detect_path, old.content, new.content, &difft_options);

    let status = match (old.content, new.content) {
        (None, _) => Status::Added,
        (_, None) => Status::Removed,
        (Some(o), Some(n)) if o == n => Status::Unchanged,
        _ => Status::Modified,
    };

    let fallback_regions: Vec<FallbackRegion> =
        diff.fallback_regions.iter().map(Into::into).collect();
    let (mode, fallback_reason) = match &diff.mode {
        api::Mode::Structural if !fallback_regions.is_empty() => (
            Mode::Structural,
            Some("exceeded DFT_GRAPH_LIMIT in part of the file".to_owned()),
        ),
        api::Mode::Structural => (Mode::Structural, None),
        api::Mode::Text => (Mode::Text, None),
        api::Mode::TextFallback { reason } => (Mode::TextFallback, Some(reason.clone())),
        api::Mode::Binary => (Mode::Binary, None),
    };

    let texts = match mode {
        Mode::Binary => None,
        _ => match (
            old.content.map(std::str::from_utf8).transpose(),
            new.content.map(std::str::from_utf8).transpose(),
        ) {
            (Ok(o), Ok(n)) => Some((o, n)),
            _ => None,
        },
    };
    let line_hunks = match texts {
        Some((o, n)) => line_hunks::line_hunks(o.unwrap_or_default(), n.unwrap_or_default()),
        None => vec![],
    };
    let functions = texts.and_then(|(o, n)| {
        let detect_src = n.or(o).unwrap_or_default();
        functions::function_changes(detect_path, detect_src, o, n)
    });

    FileComparison {
        old_path: old.content.map(|_| display_path(old.path)),
        new_path: new.content.map(|_| display_path(new.path)),
        status,
        language: diff.language.map(str::to_owned),
        mode,
        fallback_reason,
        fallback_regions,
        syntactic_changes: diff.has_syntactic_changes,
        change_kind: classify::classify(&diff, status, mode),
        line_hunks,
        functions,
        structural: Structural::from_diff(&diff),
    }
}

/// Reads and compares two files.
///
/// For folders, use [`compare_folders`].
pub fn compare_files(old: &Path, new: &Path, options: &Options) -> io::Result<Report> {
    for path in [old, new] {
        if path.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} is a folder, not a file", path.display()),
            ));
        }
    }
    let read = |path: &Path| {
        std::fs::read(path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
    };
    let old_bytes = read(old)?;
    let new_bytes = read(new)?;

    let comparison = compare(
        Input {
            path: old,
            content: Some(&old_bytes),
        },
        Input {
            path: new,
            content: Some(&new_bytes),
        },
        options,
    );
    Ok(Report::new(vec![comparison]))
}
