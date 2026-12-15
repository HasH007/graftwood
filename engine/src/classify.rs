//! What kind of change a file holds: logic, comments only, or
//! formatting only.
//!
//! Built on difftastic's changed tokens, so it needs a parsed file: in a
//! text diff every change is just text. The answer is the same with or
//! without `ignore_comments`: ignored comments are compared by their
//! text here.

use graftwood_difft::api::{self, Change, FileDiff};
use serde::Serialize;

use crate::{Mode, Status};

/// What kind of change a file holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    /// The bytes are the same.
    Unchanged,
    /// Only layout changed: whitespace, line breaks and indentation
    /// between tokens. Whitespace inside a string is logic.
    Formatting,
    /// Only comments changed, perhaps with formatting. Doc comments
    /// count as comments; Python docstrings are strings, so logic.
    Comments,
    /// The code itself changed. An added or removed file is logic
    /// unless it holds only comments.
    Logic,
    /// Changed, but not parsed, so the kind of change is unknown:
    /// plain text, a language without a parser, a file past
    /// difftastic's limits, or a binary file.
    Unclassified,
}

pub(crate) fn classify(diff: &FileDiff, status: Status, mode: Mode) -> ChangeKind {
    if status == Status::Unchanged {
        return ChangeKind::Unchanged;
    }
    if mode != Mode::Structural {
        return ChangeKind::Unclassified;
    }
    let mut comments = false;
    for token in diff.lhs_tokens.iter().chain(&diff.rhs_tokens) {
        // The unchanged part of a changed string counts: a string whose
        // whitespace changed is a different string.
        if !token.change.is_novel() || token.span.start_col == token.span.end_col {
            continue;
        }
        if token.kind == api::TokenKind::Comment {
            comments = true;
        } else {
            return ChangeKind::Logic;
        }
    }
    if comments {
        return ChangeKind::Comments;
    }
    let mut old = ignored(&diff.lhs_src, &diff.lhs_tokens).peekable();
    let mut new = ignored(&diff.rhs_src, &diff.rhs_tokens).peekable();
    match status {
        // Under `ignore_comments` a file of only comments has no changed
        // tokens, just ignored ones.
        Status::Added | Status::Removed if old.peek().is_some() || new.peek().is_some() => {
            ChangeKind::Comments
        }
        Status::Added | Status::Removed => ChangeKind::Logic,
        _ if old.eq(new) => ChangeKind::Formatting,
        _ => ChangeKind::Comments,
    }
}

/// The text of each token difftastic didn't compare (comments, under
/// `ignore_comments`), in order.
fn ignored<'a>(src: &'a str, tokens: &'a [api::Token]) -> impl Iterator<Item = &'a str> {
    let mut starts = vec![0];
    starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
    tokens
        .iter()
        .filter(|t| t.change == Change::Ignored)
        .map(move |t| {
            let line = starts
                .get(t.span.line as usize)
                .copied()
                .unwrap_or(src.len());
            let at = |col: u32| line + col as usize;
            // As difftastic compares comments: a line's indentation and
            // a Windows line ending are layout, not part of the comment.
            let text = src.get(at(t.span.start_col)..at(t.span.end_col));
            text.unwrap_or_default().trim_start().trim_end_matches('\r')
        })
}
