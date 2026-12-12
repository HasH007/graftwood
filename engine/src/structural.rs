//! The structural result: difftastic's view of what changed.
//!
//! This is what Dev mode and agents build on. Later passes (per-function
//! changes, moves, classification) add to it; the fork's types never
//! leave this module.

use graftwood_difft::api::{self, Change, FileDiff};
use serde::Serialize;

/// What a changed token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TokenKind {
    Delimiter,
    Normal,
    String,
    Text,
    Type,
    Keyword,
    Comment,
    Error,
    Ignorable,
}

impl From<api::TokenKind> for TokenKind {
    fn from(kind: api::TokenKind) -> Self {
        match kind {
            api::TokenKind::Delimiter => Self::Delimiter,
            api::TokenKind::Normal => Self::Normal,
            api::TokenKind::String => Self::String,
            api::TokenKind::Text => Self::Text,
            api::TokenKind::Type => Self::Type,
            api::TokenKind::Keyword => Self::Keyword,
            api::TokenKind::Comment => Self::Comment,
            api::TokenKind::Error => Self::Error,
            api::TokenKind::Ignorable => Self::Ignorable,
        }
    }
}

/// A changed token. `line` is 1-based; columns are 0-based byte offsets
/// into the line, `end_col` exclusive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct TokenChange {
    pub line: u32,
    pub start_col: u32,
    pub end_col: u32,
    pub kind: TokenKind,
}

/// Changed lines aligned across the two sides, with context. Each pair
/// is `[old_line, new_line]`, 1-based; `null` means the line has no
/// counterpart on that side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AlignedHunk {
    pub lines: Vec<[Option<u32>; 2]>,
}

/// difftastic's result for one file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Structural {
    pub hunks: Vec<AlignedHunk>,
    /// Tokens only on the old side, in file order.
    pub old_changes: Vec<TokenChange>,
    /// Tokens only on the new side, in file order.
    pub new_changes: Vec<TokenChange>,
}

impl Structural {
    pub(crate) fn from_diff(diff: &FileDiff) -> Self {
        Self {
            hunks: diff
                .hunks
                .iter()
                .map(|h| AlignedHunk {
                    lines: h
                        .lines
                        .iter()
                        .map(|(l, r)| [l.map(|l| l + 1), r.map(|r| r + 1)])
                        .collect(),
                })
                .collect(),
            old_changes: changes(&diff.lhs_tokens),
            new_changes: changes(&diff.rhs_tokens),
        }
    }
}

/// Tokens unique to one side. Zero-width tokens (difftastic reports
/// one for an empty file's root) and the unchanged parts of changed
/// strings and comments are left out.
fn changes(tokens: &[api::Token]) -> Vec<TokenChange> {
    let mut out: Vec<TokenChange> = tokens
        .iter()
        .filter(|t| matches!(t.change, Change::Novel | Change::NovelWord))
        .filter(|t| t.span.start_col < t.span.end_col)
        .map(|t| TokenChange {
            line: t.span.line + 1,
            start_col: t.span.start_col,
            end_col: t.span.end_col,
            kind: t.kind.into(),
        })
        .collect();
    out.sort_by_key(|t| (t.line, t.start_col, t.end_col));
    out.dedup();
    out
}
