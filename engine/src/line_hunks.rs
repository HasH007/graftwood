//! Line hunks: the classic line diff behind Standard mode.
//!
//! Each hunk is a run of lines replaced on one side by a run on the
//! other, with no context lines, so copying it in either direction is
//! a plain splice. A hunk's ID comes from its content, not its
//! position: edits elsewhere in the file leave it unchanged, and an ID
//! that no longer matches means the hunk is stale.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use imara_diff::{Algorithm, Diff, InternedInput, Interner};
use serde::Serialize;

/// A run of lines on one side. `start` is 1-based. An empty range
/// (`count` 0) marks where the other side's lines would go: before
/// line `start`, which is one past the last line at the end of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LineRange {
    pub start: u32,
    pub count: u32,
}

/// One change in the line diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LineHunk {
    /// Stable within a file: depends only on the lines changed.
    pub id: String,
    pub old: LineRange,
    pub new: LineRange,
    /// The old side's lines, without their final `\n`.
    pub old_lines: Vec<String>,
    /// The new side's lines, without their final `\n`.
    pub new_lines: Vec<String>,
}

/// Which way to copy a hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyDirection {
    /// Replace the hunk's lines in the new text with the old ones.
    OldToNew,
    /// Replace the hunk's lines in the old text with the new ones.
    NewToOld,
}

/// Why a hunk could not be applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyError {
    /// No hunk in the current texts has this ID: the texts changed
    /// since the ID was read, or the ID is wrong.
    HunkNotFound { id: String },
}

impl fmt::Display for ApplyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HunkNotFound { id } => write!(
                f,
                "no hunk with id {id} in the current files; compare them again for fresh ids"
            ),
        }
    }
}

impl std::error::Error for ApplyError {}

/// Lines with their terminators, so joining them restores the text.
fn split_lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

struct RawHunk {
    old: Range<usize>,
    new: Range<usize>,
}

fn raw_hunks(old: &[&str], new: &[&str]) -> Vec<RawHunk> {
    let mut input = InternedInput {
        before: Vec::with_capacity(old.len()),
        after: Vec::with_capacity(new.len()),
        interner: Interner::new(old.len() + new.len()),
    };
    input.update_before(old.iter().copied());
    input.update_after(new.iter().copied());

    let mut diff = Diff::compute(Algorithm::Histogram, &input);
    diff.postprocess_lines(&input);

    diff.hunks()
        .map(|h| RawHunk {
            old: h.before.start as usize..h.before.end as usize,
            new: h.after.start as usize..h.after.end as usize,
        })
        .collect()
}

/// 64-bit FNV-1a: small, fast, and the same on every platform.
struct Fnv(u64);

impl Fnv {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

/// IDs from each hunk's content. Identical hunks get distinct IDs by
/// their order of occurrence.
fn hunk_ids(old: &[&str], new: &[&str], hunks: &[RawHunk]) -> Vec<String> {
    let mut occurrences: HashMap<u64, u32> = HashMap::new();
    hunks
        .iter()
        .map(|h| {
            let mut hash = Fnv::new();
            // 0xFE and 0xFF never occur in UTF-8, so they separate
            // lines and sides unambiguously.
            for line in &old[h.old.clone()] {
                hash.write(line.as_bytes());
                hash.write(&[0xFF]);
            }
            hash.write(&[0xFE]);
            for line in &new[h.new.clone()] {
                hash.write(line.as_bytes());
                hash.write(&[0xFF]);
            }
            let content = hash.0;
            let seen = occurrences.entry(content).or_insert(0);
            if *seen > 0 {
                hash.write(&[0xFE]);
                hash.write(&seen.to_le_bytes());
            }
            *seen += 1;
            format!("{:010x}", hash.0 & 0xff_ffff_ffff)
        })
        .collect()
}

fn strip_newline(line: &str) -> String {
    line.strip_suffix('\n').unwrap_or(line).to_owned()
}

/// The line hunks between two texts.
pub(crate) fn line_hunks(old_text: &str, new_text: &str) -> Vec<LineHunk> {
    let old = split_lines(old_text);
    let new = split_lines(new_text);
    let hunks = raw_hunks(&old, &new);
    let ids = hunk_ids(&old, &new, &hunks);

    hunks
        .iter()
        .zip(ids)
        .map(|(h, id)| LineHunk {
            id,
            old: LineRange {
                start: h.old.start as u32 + 1,
                count: h.old.len() as u32,
            },
            new: LineRange {
                start: h.new.start as u32 + 1,
                count: h.new.len() as u32,
            },
            old_lines: old[h.old.clone()]
                .iter()
                .map(|l| strip_newline(l))
                .collect(),
            new_lines: new[h.new.clone()]
                .iter()
                .map(|l| strip_newline(l))
                .collect(),
        })
        .collect()
}

/// Copies one hunk between two texts and returns the side that
/// changed: the new text for [`CopyDirection::OldToNew`], the old text
/// for [`CopyDirection::NewToOld`].
///
/// The hunk is found by ID in the texts as given, so a stale ID fails
/// instead of editing the wrong lines.
pub fn apply_hunk(
    old_text: &str,
    new_text: &str,
    id: &str,
    direction: CopyDirection,
) -> Result<String, ApplyError> {
    let old = split_lines(old_text);
    let new = split_lines(new_text);
    let hunks = raw_hunks(&old, &new);
    let ids = hunk_ids(&old, &new, &hunks);

    let hunk = ids
        .iter()
        .position(|h| h == id)
        .map(|i| &hunks[i])
        .ok_or_else(|| ApplyError::HunkNotFound { id: id.to_owned() })?;

    let (target, target_range, source, source_range) = match direction {
        CopyDirection::OldToNew => (&new, &hunk.new, &old, &hunk.old),
        CopyDirection::NewToOld => (&old, &hunk.old, &new, &hunk.new),
    };

    let mut out = String::with_capacity(old_text.len().max(new_text.len()));
    for line in &target[..target_range.start] {
        out.push_str(line);
    }
    for line in &source[source_range.clone()] {
        out.push_str(line);
    }
    for line in &target[target_range.end..] {
        out.push_str(line);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "a\nb\nc\nd\ne\n";
    const NEW: &str = "a\nB\nc\nd\ne\nf\n";

    #[test]
    fn finds_replacements_and_insertions() {
        let hunks = line_hunks(OLD, NEW);
        assert_eq!(hunks.len(), 2);

        assert_eq!(hunks[0].old, LineRange { start: 2, count: 1 });
        assert_eq!(hunks[0].new, LineRange { start: 2, count: 1 });
        assert_eq!(hunks[0].old_lines, ["b"]);
        assert_eq!(hunks[0].new_lines, ["B"]);

        // Insertion at the end: an empty range one past the last line.
        assert_eq!(hunks[1].old, LineRange { start: 6, count: 0 });
        assert_eq!(hunks[1].new, LineRange { start: 6, count: 1 });
    }

    #[test]
    fn copying_every_hunk_makes_the_texts_equal() {
        for direction in [CopyDirection::OldToNew, CopyDirection::NewToOld] {
            let (mut old, mut new) = (OLD.to_owned(), NEW.to_owned());
            while let Some(h) = line_hunks(&old, &new).first().cloned() {
                let out = apply_hunk(&old, &new, &h.id, direction).unwrap();
                match direction {
                    CopyDirection::OldToNew => new = out,
                    CopyDirection::NewToOld => old = out,
                }
            }
            assert_eq!(old, new);
        }
    }

    #[test]
    fn copy_old_to_new_changes_only_that_hunk() {
        let hunks = line_hunks(OLD, NEW);
        let out = apply_hunk(OLD, NEW, &hunks[0].id, CopyDirection::OldToNew).unwrap();
        assert_eq!(out, "a\nb\nc\nd\ne\nf\n");
    }

    #[test]
    fn ids_survive_edits_elsewhere() {
        let before = line_hunks(OLD, NEW);
        let edited_new = format!("zero\n{NEW}");
        let after = line_hunks(OLD, &edited_new);

        let b_hunk = &before[0];
        assert!(
            after
                .iter()
                .any(|h| h.id == b_hunk.id && h.new_lines == ["B"])
        );
    }

    #[test]
    fn identical_hunks_get_distinct_ids() {
        let hunks = line_hunks("x\ny\nx\n", "x2\ny\nx2\n");
        assert_eq!(hunks.len(), 2);
        assert_ne!(hunks[0].id, hunks[1].id);
    }

    #[test]
    fn stale_id_is_rejected() {
        let err = apply_hunk(OLD, NEW, "0000000000", CopyDirection::OldToNew).unwrap_err();
        assert_eq!(
            err,
            ApplyError::HunkNotFound {
                id: "0000000000".into()
            }
        );
    }

    #[test]
    fn missing_final_newline_is_a_change() {
        let hunks = line_hunks("a\nb\n", "a\nb");
        assert_eq!(hunks.len(), 1);
        let out = apply_hunk("a\nb\n", "a\nb", &hunks[0].id, CopyDirection::NewToOld).unwrap();
        assert_eq!(out, "a\nb");
    }

    #[test]
    fn crlf_lines_round_trip() {
        let old = "a\r\nb\r\n";
        let new = "a\r\nc\r\n";
        let hunks = line_hunks(old, new);
        let out = apply_hunk(old, new, &hunks[0].id, CopyDirection::NewToOld).unwrap();
        assert_eq!(out, new);
    }
}
