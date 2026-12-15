//! Applying edits located by definition and quoted code.
//!
//! An agent names a file, optionally a definition in it, and the exact
//! text to replace there. The text must occur exactly once in that
//! place, so an edit never lands somewhere unintended. All edits are
//! checked before any file is written: either every edit applies or
//! none does.
//!
//! Git is the undo for committed files. Any other file an edit touches
//! (untracked, or with uncommitted changes) is first copied to
//! `.graftwood/backups/` at the repository root, which ignores itself
//! and is pruned after seven days.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::functions::{definitions, first_syntax_error};
use crate::git::committed_unchanged;
use crate::{FileComparison, Input, Options, SCHEMA_VERSION, compare, display_path};

/// One edit.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Edit {
    /// The file: absolute, or relative to the root the edits are applied
    /// in.
    pub path: String,
    /// The definition to edit inside, by qualified name or the end of
    /// one: `Token::refresh_token`, or `refresh_token` if only one
    /// definition has that name. Omit to search the whole file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<String>,
    /// The exact text to replace, which must occur once in the
    /// definition (or the file). Include enough surrounding code to make
    /// it unique. Line endings are matched to the file's.
    pub find: String,
    /// The text to put in its place.
    pub replace: String,
}

/// How to apply edits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EditOptions {
    /// Check the edits and report the result without writing anything.
    pub dry_run: bool,
    /// Write a result that has syntax errors where the original had
    /// none. Normally such an edit is refused.
    pub allow_syntax_errors: bool,
}

/// What applying edits did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EditResult {
    pub schema_version: u32,
    /// True when nothing was written.
    pub dry_run: bool,
    /// Each file edited, in the order of its first edit.
    pub files: Vec<EditedFile>,
}

/// One edited file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EditedFile {
    /// Relative to the root with `/`, or absolute when outside it.
    pub path: String,
    /// How many edits it received.
    pub edits: u32,
    /// Where the original was copied before writing: relative to the
    /// root with `/`, or absolute when outside it. Absent when Git can
    /// restore the file, and on a dry run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    /// The file before against after.
    pub comparison: FileComparison,
}

/// Why edits were not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditError {
    /// The failing edit's position in the list, from 0; `None` when the
    /// failure isn't one edit's (writing, for example).
    pub edit: Option<usize>,
    pub message: String,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.edit {
            Some(i) => write!(f, "edit {}: {}", i + 1, self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for EditError {}

/// How long backups are kept.
const KEEP_BACKUPS: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Applies `edits` to files under `root`, all or none.
pub fn apply_edits(
    root: &Path,
    edits: &[Edit],
    options: &EditOptions,
) -> Result<EditResult, EditError> {
    let root = std::path::absolute(root).map_err(|e| fail(None, e))?;

    // Each file once, in the order of its first edit.
    let mut files: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    for (i, edit) in edits.iter().enumerate() {
        let path = root.join(&edit.path);
        match files.iter_mut().find(|(p, _)| *p == path) {
            Some((_, list)) => list.push(i),
            None => files.push((path, vec![i])),
        }
    }

    // Work out every file's new text before writing any.
    let mut planned = Vec::with_capacity(files.len());
    for (path, list) in &files {
        let first = Some(list[0]);
        let bytes =
            fs::read(path).map_err(|e| fail(first, format!("{}: {e}", edits[list[0]].path)))?;
        let original = String::from_utf8(bytes)
            .map_err(|_| fail(first, format!("{} isn't UTF-8 text", edits[list[0]].path)))?;
        let mut text = original.clone();
        for &i in list {
            text = apply_one(path, &text, &edits[i]).map_err(|m| fail(Some(i), m))?;
        }
        if !options.allow_syntax_errors && first_syntax_error(path, &original).is_none() {
            if let Some(line) = first_syntax_error(path, &text) {
                return Err(fail(
                    list.last().copied(),
                    format!(
                        "the result has a syntax error at line {line} of {}; nothing was written",
                        edits[list[0]].path
                    ),
                ));
            }
        }
        planned.push((path, list.len(), original, text));
    }

    let paths: Vec<PathBuf> = planned.iter().map(|(p, ..)| (*p).clone()).collect();
    let mut backups = vec![None; planned.len()];
    if !options.dry_run {
        let (repo_root, committed) =
            committed_unchanged(&root, &paths).map_err(|e| fail(None, e))?;
        let base = repo_root.unwrap_or_else(|| root.clone());
        let needs: Vec<usize> = (0..planned.len()).filter(|&i| !committed[i]).collect();
        if !needs.is_empty() {
            let folder = backup_folder(&base).map_err(|e| fail(None, e))?;
            for i in needs {
                let (path, _, original, _) = &planned[i];
                let target = folder.join(relative_or_name(path, &base));
                write_new(&target, original.as_bytes())
                    .map_err(|e| fail(None, format!("backing up {}: {e}", path.display())))?;
                backups[i] = Some(display(&target, &root));
            }
        }
        for (path, _, _, text) in &planned {
            replace_file(path, text.as_bytes())
                .map_err(|e| fail(None, format!("writing {}: {e}", path.display())))?;
        }
    }

    let files = planned
        .into_iter()
        .zip(backups)
        .map(|((path, count, original, text), backup)| {
            let shown = display(path, &root);
            let rel = Path::new(&shown);
            EditedFile {
                comparison: compare(
                    Input {
                        path: rel,
                        content: Some(original.as_bytes()),
                    },
                    Input {
                        path: rel,
                        content: Some(text.as_bytes()),
                    },
                    &Options::default(),
                ),
                path: shown,
                edits: count as u32,
                backup,
            }
        })
        .collect();
    Ok(EditResult {
        schema_version: SCHEMA_VERSION,
        dry_run: options.dry_run,
        files,
    })
}

/// `text` with one edit applied, or why it can't be.
fn apply_one(path: &Path, text: &str, edit: &Edit) -> Result<String, String> {
    if edit.find.is_empty() {
        return Err("find is empty: give the exact text to replace".into());
    }
    // Agents write `\n`; match the file's line endings.
    let crlf = text.contains("\r\n");
    let endings = |s: &str| {
        let lf = s.replace("\r\n", "\n");
        if crlf { lf.replace('\n', "\r\n") } else { lf }
    };
    let (find, replace) = (endings(&edit.find), endings(&edit.replace));

    let (start, end, place) = match &edit.definition {
        None => (0, text.len(), "the file".to_owned()),
        Some(wanted) => {
            let span = locate(path, text, wanted)?;
            let (start, end) = line_bytes(text, span.start, span.end);
            (
                start,
                end,
                format!("{wanted} (lines {}-{})", span.start, span.end),
            )
        }
    };
    let region = &text[start..end];
    let found: Vec<usize> = region
        .match_indices(&find)
        .map(|(at, _)| start + at)
        .collect();
    match found.as_slice() {
        [at] => Ok(format!(
            "{}{replace}{}",
            &text[..*at],
            &text[at + find.len()..]
        )),
        [] => {
            let elsewhere = text.matches(&find).count();
            Err(match (elsewhere, &edit.definition) {
                (0, _) => {
                    format!("find doesn't occur in {place}; copy it exactly, whitespace included")
                }
                (n, Some(_)) => format!(
                    "find doesn't occur in {place}, though it occurs {} elsewhere in the file",
                    times(n)
                ),
                (_, None) => unreachable!("the region is the whole file"),
            })
        }
        many => {
            let lines: Vec<String> = many
                .iter()
                .map(|&at| line_of(text, at).to_string())
                .collect();
            Err(format!(
                "find occurs {} times in {place}, at lines {}; include more surrounding code to make it unique",
                many.len(),
                lines.join(", ")
            ))
        }
    }
}

/// The span of the one definition `wanted` names: its qualified name,
/// or the end of exactly one definition's name.
fn locate(path: &Path, text: &str, wanted: &str) -> Result<crate::LineSpan, String> {
    let defs = definitions(path, text).ok_or_else(|| {
        "this language has no definitions to search by; omit definition".to_owned()
    })?;
    if let Some(def) = defs.iter().find(|d| d.name == *wanted) {
        return Ok(def.lines);
    }
    let parts = |name: &str| -> Vec<String> {
        name.split("::")
            .flat_map(|p| p.split('.'))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let wanted_parts = parts(wanted);
    let matches: Vec<_> = defs
        .iter()
        .filter(|d| parts(&d.name).ends_with(&wanted_parts))
        .collect();
    match matches.as_slice() {
        [def] => Ok(def.lines),
        [] => {
            let names: Vec<&str> = defs.iter().take(20).map(|d| d.name.as_str()).collect();
            Err(format!(
                "no definition named {wanted}; the file has: {}{}",
                names.join(", "),
                if defs.len() > 20 { ", …" } else { "" }
            ))
        }
        many => {
            let names: Vec<String> = many
                .iter()
                .map(|d| format!("{} (lines {}-{})", d.name, d.lines.start, d.lines.end))
                .collect();
            Err(format!(
                "{wanted} could be {}; give the qualified name",
                names.join(" or ")
            ))
        }
    }
}

/// Byte offsets from the start of line `first` to the end of line
/// `last` (1-based), its line ending included.
fn line_bytes(text: &str, first: u32, last: u32) -> (usize, usize) {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    let at = |line: u32| starts.get(line as usize - 1).copied().unwrap_or(text.len());
    (at(first), at(last + 1))
}

fn times(n: usize) -> String {
    if n == 1 {
        "once".into()
    } else {
        format!("{n} times")
    }
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at].matches('\n').count() + 1
}

fn fail(edit: Option<usize>, message: impl fmt::Display) -> EditError {
    EditError {
        edit,
        message: message.to_string(),
    }
}

/// `path` relative to `root` with `/`, or absolute when outside it.
fn display(path: &Path, root: &Path) -> String {
    display_path(path.strip_prefix(root).unwrap_or(path))
}

fn relative_or_name(path: &Path, base: &Path) -> PathBuf {
    match path.strip_prefix(base) {
        Ok(rel) => rel.to_owned(),
        Err(_) => PathBuf::from(path.file_name().unwrap_or_default()),
    }
}

/// A new folder under `base/.graftwood/backups/`, named for the time,
/// after removing backups older than a week.
fn backup_folder(base: &Path) -> io::Result<PathBuf> {
    let graftwood = base.join(".graftwood");
    let backups = graftwood.join("backups");
    fs::create_dir_all(&backups)?;
    // The folder ignores itself, so the repository's own .gitignore
    // needs no change.
    let ignore = graftwood.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, "*\n")?;
    }
    let now = SystemTime::now();
    for entry in fs::read_dir(&backups)?.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).unwrap_or_default() > KEEP_BACKUPS);
        if old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let stamp = utc_stamp(now);
    for n in 0.. {
        let folder = backups.join(if n == 0 {
            stamp.clone()
        } else {
            format!("{stamp}-{n}")
        });
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

/// `20261214-101500`, in UTC.
fn utc_stamp(time: SystemTime) -> String {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

/// Writes a sibling file and renames it over `path`, so a failed write
/// never leaves half a file. Keeps the file's permissions.
fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = path.with_file_name(format!(".{name}.graftwood-apply"));
    let result = (|| {
        fs::write(&temp, bytes)?;
        fs::set_permissions(&temp, fs::metadata(path)?.permissions())?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamps_are_utc_dates() {
        let at = |secs| utc_stamp(SystemTime::UNIX_EPOCH + Duration::from_secs(secs));
        assert_eq!(at(0), "19700101-000000");
        assert_eq!(at(951_782_400), "20000229-000000");
        assert_eq!(at(1_797_157_323), "20261213-102203");
    }
}
