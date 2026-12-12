//! Scope check: the changes that fall outside what a task allowed.
//!
//! An agent is told which files or definitions it may edit; this finds
//! every change it made elsewhere. Formatting-only changes are ignored:
//! a reformatted line changes no syntax, so it can't change behaviour.

use std::fmt;

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Serialize;

use crate::{
    FileComparison, FunctionChange, FunctionChangeKind, LineHunk, LineRange, LineSpan, Report,
    SCHEMA_VERSION, Status,
};

/// What a task may change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Scope {
    /// Files in which any change is in scope: globs over paths relative
    /// to the repository root, with `/`, such as `src/auth/**` or
    /// `docs/*.md`. A folder, such as `src/auth` or `src/auth/`, means
    /// everything under it.
    pub files: Vec<String>,
    /// Definitions that may change, by name: `refresh_token`,
    /// `Token::refresh_token`, or a container such as `Token`, which
    /// allows everything inside it. `path#name` limits a name to files
    /// matching a glob: `src/auth/token.rs#refresh_token`.
    pub definitions: Vec<String>,
}

/// The scope check's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ScopeReport {
    pub schema_version: u32,
    /// True when nothing is out of scope.
    pub in_scope: bool,
    /// Each change outside the scope, by file in path order.
    pub outside: Vec<OutOfScope>,
}

/// One change outside the scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct OutOfScope {
    /// Relative to the repository root: the new path, or the old one
    /// for a deleted file.
    pub path: String,
    pub reason: ScopeReason,
    /// The definition's qualified name, for `definition`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    /// How the definition changed, for `definition`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<FunctionChangeKind>,
    /// The line hunk's id, for `outside_definitions`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hunk: Option<String>,
    /// Lines on the old side; absent where there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_lines: Option<LineSpan>,
    /// Lines on the new side; absent where there are none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_lines: Option<LineSpan>,
}

/// Why a change is out of scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ScopeReason {
    /// A definition that isn't allowed changed.
    Definition,
    /// A change touching no changed definition: imports, top-level
    /// code.
    OutsideDefinitions,
    /// A whole file: added or deleted with none of its definitions
    /// allowed, or in a language without per-definition changes.
    File,
}

/// A glob in a [`Scope`] that doesn't parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeError(String);

impl fmt::Display for ScopeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ScopeError {}

/// Finds the changes in `report` that `scope` doesn't allow.
pub fn check_scope(report: &Report, scope: &Scope) -> Result<ScopeReport, ScopeError> {
    let files = file_globs(&scope.files)?;
    let definitions = scope
        .definitions
        .iter()
        .map(|entry| Allowed::parse(entry))
        .collect::<Result<Vec<_>, _>>()?;

    let mut outside = Vec::new();
    for file in &report.files {
        let path = file
            .new_path
            .as_deref()
            .or(file.old_path.as_deref())
            .unwrap_or_default();
        let allowed_file = [&file.new_path, &file.old_path]
            .into_iter()
            .flatten()
            .any(|p| files.is_match(p));
        if allowed_file || !file.syntactic_changes {
            continue;
        }
        let allowed = |def: &FunctionChange| definitions.iter().any(|a| a.allows(def, path));
        let whole_file = match &file.functions {
            None => true,
            // A new or deleted file with nothing allowed in it is one
            // change, not one per definition.
            Some(defs) => {
                matches!(file.status, Status::Added | Status::Removed) && !defs.iter().any(&allowed)
            }
        };
        if whole_file {
            outside.push(OutOfScope {
                path: path.to_owned(),
                reason: ScopeReason::File,
                definition: None,
                changes: Vec::new(),
                hunk: None,
                old_lines: None,
                new_lines: None,
            });
            continue;
        }
        let defs = file.functions.as_deref().unwrap_or_default();
        let out: Vec<&FunctionChange> = defs.iter().filter(|d| !allowed(d)).collect();
        for def in &out {
            // Inside an added or removed definition already listed.
            if out.iter().any(|outer| encloses(outer, def)) {
                continue;
            }
            outside.push(OutOfScope {
                path: path.to_owned(),
                reason: ScopeReason::Definition,
                definition: Some(def.name.clone()),
                changes: def.changes.clone(),
                hunk: None,
                old_lines: def.old_lines,
                new_lines: def.new_lines,
            });
        }
        for hunk in &file.line_hunks {
            if syntactic(file, hunk) && !touches_any(hunk, defs) {
                outside.push(OutOfScope {
                    path: path.to_owned(),
                    reason: ScopeReason::OutsideDefinitions,
                    definition: None,
                    changes: Vec::new(),
                    hunk: Some(hunk.id.clone()),
                    old_lines: span(hunk.old),
                    new_lines: span(hunk.new),
                });
            }
        }
    }
    Ok(ScopeReport {
        schema_version: SCHEMA_VERSION,
        in_scope: outside.is_empty(),
        outside,
    })
}

/// Each entry as a glob, plus everything under it as a folder.
fn file_globs(entries: &[String]) -> Result<GlobSet, ScopeError> {
    let mut set = GlobSetBuilder::new();
    for entry in entries {
        let entry = entry.trim_start_matches("./");
        let folder = format!("{}/**", entry.trim_end_matches('/'));
        for pattern in [entry, folder.as_str()] {
            set.add(glob(pattern)?);
        }
    }
    set.build().map_err(|e| ScopeError(e.to_string()))
}

fn glob(pattern: &str) -> Result<globset::Glob, ScopeError> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map_err(|e| ScopeError(format!("{pattern}: {e}")))
}

/// One allowed definition, optionally limited to some files.
struct Allowed {
    files: Option<GlobSet>,
    name: Vec<String>,
}

impl Allowed {
    fn parse(entry: &str) -> Result<Self, ScopeError> {
        let (files, name) = match entry.split_once('#') {
            Some((path, name)) if looks_like_path(path) => {
                (Some(file_globs(&[path.to_owned()])?), name)
            }
            _ => (None, entry),
        };
        Ok(Allowed {
            files,
            name: segments(name),
        })
    }

    fn allows(&self, def: &FunctionChange, path: &str) -> bool {
        if self.name.is_empty() || self.files.as_ref().is_some_and(|f| !f.is_match(path)) {
            return false;
        }
        [Some(&def.name), def.old_name.as_ref()]
            .into_iter()
            .flatten()
            .any(|qualified| contains_run(&segments(qualified), &self.name))
    }
}

/// Whether the part before `#` is a path: it has a `/`, a `*`, or ends
/// in an extension. `Class.#field` (a JavaScript private field) isn't.
fn looks_like_path(s: &str) -> bool {
    s.contains('/')
        || s.contains('*')
        || s.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty() && !ext.is_empty() && ext.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

/// A qualified name's parts: `Token::refresh` and `Token.refresh` are
/// both `["Token", "refresh"]`.
fn segments(name: &str) -> Vec<String> {
    name.split("::")
        .flat_map(|part| part.split('.'))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whether `run` appears in `name` as consecutive parts: `refresh`
/// matches `Token::refresh`, and `Token` matches `Token::refresh`.
fn contains_run(name: &[String], run: &[String]) -> bool {
    name.windows(run.len()).any(|w| w == run)
}

/// Whether `outer` was added or removed as a whole and `inner` lies
/// strictly within it, so listing `outer` covers `inner`.
fn encloses(outer: &FunctionChange, inner: &FunctionChange) -> bool {
    let within = |o: Option<LineSpan>, i: Option<LineSpan>| match (o, i) {
        (Some(o), Some(i)) => {
            o.start <= i.start && i.end <= o.end && (o.start, o.end) != (i.start, i.end)
        }
        _ => false,
    };
    let added = outer.changes.contains(&FunctionChangeKind::Added);
    let removed = outer.changes.contains(&FunctionChangeKind::Removed);
    (added && within(outer.new_lines, inner.new_lines))
        || (removed && within(outer.old_lines, inner.old_lines))
}

/// Whether a hunk changes any syntax: a changed token on one of its lines.
fn syntactic(file: &FileComparison, hunk: &LineHunk) -> bool {
    let on = |changes: &[crate::TokenChange], range: LineRange| {
        changes.iter().any(|t| within(t.line, range))
    };
    on(&file.structural.old_changes, hunk.old) || on(&file.structural.new_changes, hunk.new)
}

/// Whether a hunk overlaps any changed definition, on either side.
fn touches_any(hunk: &LineHunk, defs: &[FunctionChange]) -> bool {
    let overlaps = |range: LineRange, span: Option<LineSpan>| {
        span.is_some_and(|s| {
            range.count > 0 && range.start <= s.end && s.start < range.start + range.count
        })
    };
    defs.iter()
        .any(|d| overlaps(hunk.old, d.old_lines) || overlaps(hunk.new, d.new_lines))
}

fn within(line: u32, range: LineRange) -> bool {
    range.start <= line && line < range.start + range.count
}

fn span(range: LineRange) -> Option<LineSpan> {
    (range.count > 0).then(|| LineSpan {
        start: range.start,
        end: range.start + range.count - 1,
    })
}
