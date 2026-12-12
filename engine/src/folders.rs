//! Folder comparison: which files differ between two folders.
//!
//! This answers "what changed?" cheaply: files are compared byte for
//! byte, not diffed. Open a changed file with [`crate::compare_files`]
//! to see what changed inside it.

use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ignore::WalkBuilder;
use serde::Serialize;

use crate::{SCHEMA_VERSION, Status, display_path};

/// Settings for a folder comparison.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderOptions {
    /// Include hidden files and files a `.gitignore` excludes. `.git`
    /// folders are skipped either way.
    pub include_ignored: bool,
}

/// What an entry is on one side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Folder,
    /// A symbolic link, compared by its target rather than followed.
    Symlink,
}

/// An entry as it is on one side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct EntryInfo {
    pub kind: EntryKind,
    /// Size in bytes; 0 for a folder.
    pub size: u64,
    /// Last modified, in seconds since the Unix epoch; `null` when the
    /// platform doesn't report it.
    pub modified: Option<i64>,
}

/// One file or folder found on either side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FolderEntry {
    /// Path relative to the compared folders, with `/` separators.
    pub path: String,
    /// `added`: only on the new side; `removed`: only on the old side;
    /// `modified`: contents differ, or it is a different kind of entry on
    /// each side. A folder is `modified` when anything inside it is.
    pub status: Status,
    /// The entry on the old side; `null` when it is only on the new side.
    pub old: Option<EntryInfo>,
    /// The entry on the new side; `null` when it is only on the old side.
    pub new: Option<EntryInfo>,
}

/// The result of comparing two folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FolderReport {
    pub schema_version: u32,
    pub old_path: String,
    pub new_path: String,
    /// Every file and folder on either side, sorted by path, each folder
    /// just before its contents.
    pub entries: Vec<FolderEntry>,
}

/// Compares two folders, recursively.
///
/// Hidden files and those a `.gitignore` excludes are skipped unless
/// `options.include_ignored` is set. Ignore files apply whether or not
/// the folders are inside a Git repository; the user's global Git
/// ignore file does not, so results don't depend on who runs them.
pub fn compare_folders(
    old: &Path,
    new: &Path,
    options: &FolderOptions,
) -> io::Result<FolderReport> {
    for path in [old, new] {
        if !path.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a folder", path.display()),
            ));
        }
    }

    let old_entries = walk(old, options)?;
    let mut new_entries = walk(new, options)?;

    // Keyed by path components, so a folder sorts just before its
    // contents ("a", "a/b", then "a-b").
    let mut merged: BTreeMap<Vec<String>, FolderEntry> = BTreeMap::new();
    for (rel, old_info) in old_entries {
        let new_info = new_entries.remove(&rel);
        let status = match &new_info {
            None => Status::Removed,
            Some(new_info) if new_info.kind != old_info.kind => Status::Modified,
            Some(new_info) => match old_info.kind {
                // Settled below, from the folder's contents.
                EntryKind::Folder => Status::Unchanged,
                _ if same_content(
                    &old.join(&rel),
                    &new.join(&rel),
                    old_info.kind,
                    &old_info,
                    new_info,
                )? =>
                {
                    Status::Unchanged
                }
                _ => Status::Modified,
            },
        };
        merged.insert(
            components(&rel),
            FolderEntry {
                path: display_path(&rel),
                status,
                old: Some(old_info),
                new: new_info,
            },
        );
    }
    for (rel, new_info) in new_entries {
        merged.insert(
            components(&rel),
            FolderEntry {
                path: display_path(&rel),
                status: Status::Added,
                old: None,
                new: Some(new_info),
            },
        );
    }

    // A folder on both sides is modified when anything inside it is.
    let changed: Vec<Vec<String>> = merged
        .iter()
        .filter(|(_, e)| e.status != Status::Unchanged)
        .map(|(k, _)| k.clone())
        .collect();
    for key in changed {
        for len in 1..key.len() {
            if let Some(parent) = merged.get_mut(&key[..len]) {
                if parent.status == Status::Unchanged {
                    parent.status = Status::Modified;
                }
            }
        }
    }

    Ok(FolderReport {
        schema_version: SCHEMA_VERSION,
        old_path: display_path(old),
        new_path: display_path(new),
        entries: merged.into_values().collect(),
    })
}

fn components(rel: &Path) -> Vec<String> {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// Every entry under `root`, keyed by path relative to it.
fn walk(root: &Path, options: &FolderOptions) -> io::Result<BTreeMap<PathBuf, EntryInfo>> {
    let skip = !options.include_ignored;
    let walker = WalkBuilder::new(root)
        .hidden(skip)
        .git_ignore(skip)
        .git_exclude(skip)
        .parents(skip)
        .require_git(false)
        .git_global(false)
        .ignore(false)
        .follow_links(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();

    let mut entries = BTreeMap::new();
    for entry in walker {
        let entry = entry.map_err(|e| io::Error::other(e.to_string()))?;
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(path).map_err(context(path))?;
        let rel = path
            .strip_prefix(root)
            .expect("the walker yields paths under its root")
            .to_path_buf();
        entries.insert(rel, info(&meta));
    }
    Ok(entries)
}

fn info(meta: &Metadata) -> EntryInfo {
    let kind = if meta.file_type().is_symlink() {
        EntryKind::Symlink
    } else if meta.is_dir() {
        EntryKind::Folder
    } else {
        EntryKind::File
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok());
    EntryInfo {
        kind,
        size: if kind == EntryKind::Folder {
            0
        } else {
            meta.len()
        },
        modified,
    }
}

/// Whether two files, or two links, of the same kind are the same.
fn same_content(
    old: &Path,
    new: &Path,
    kind: EntryKind,
    old_info: &EntryInfo,
    new_info: &EntryInfo,
) -> io::Result<bool> {
    if kind == EntryKind::Symlink {
        return Ok(fs::read_link(old).map_err(context(old))?
            == fs::read_link(new).map_err(context(new))?);
    }
    if old_info.size != new_info.size {
        return Ok(false);
    }

    let mut a = File::open(old).map_err(context(old))?;
    let mut b = File::open(new).map_err(context(new))?;
    let mut buf_a = vec![0; 64 * 1024];
    let mut buf_b = vec![0; 64 * 1024];
    loop {
        let n = read_full(&mut a, &mut buf_a).map_err(context(old))?;
        let m = read_full(&mut b, &mut buf_b).map_err(context(new))?;
        if n != m || buf_a[..n] != buf_b[..m] {
            return Ok(false);
        }
        if n == 0 {
            return Ok(true);
        }
    }
}

/// Adds the path to an error's message.
fn context(path: &Path) -> impl Fn(io::Error) -> io::Error + '_ {
    move |e| io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Reads until `buf` is full or the file ends, so two files are compared
/// in equal chunks however the reads split.
fn read_full(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}
