//! A section too large to diff as syntax is diffed line by line on its
//! own; the rest of the file keeps its structural diff.

use std::path::Path;

use graftwood_engine::{
    ChangeKind, FallbackRegion, FileComparison, Input, LineSpan, Mode, Options, TokenKind, compare,
};

/// A function of `n` statements, each written with `op`.
fn big_fn(n: usize, op: &str) -> String {
    let mut s = "fn big() {\n".to_owned();
    for i in 0..n {
        s.push_str(&format!("    let v{i} = x {op} {i};\n"));
    }
    s.push_str("}\n");
    s
}

/// Enough changed statements to pass difftastic's default graph limit.
const BIG: usize = 2500;

fn compare_rs(old: &str, new: &str) -> FileComparison {
    let path = Path::new("a.rs");
    compare(
        Input {
            path,
            content: Some(old.as_bytes()),
        },
        Input {
            path,
            content: Some(new.as_bytes()),
        },
        &Options::default(),
    )
}

#[test]
fn a_section_over_the_graph_limit_is_line_diffed_alone() {
    let old = format!("fn small() -> i32 {{ 1 }}\n\n{}", big_fn(BIG, "+"));
    let new = format!("fn small() -> i32 {{ 2 }}\n\n{}", big_fn(BIG, "*"));
    let c = compare_rs(&old, &new);

    assert_eq!(c.mode, Mode::Structural);
    assert_eq!(
        c.fallback_reason.as_deref(),
        Some("exceeded DFT_GRAPH_LIMIT in part of the file")
    );
    let big = LineSpan {
        start: 3,
        end: 3 + BIG as u32 + 1,
    };
    assert_eq!(
        c.fallback_regions,
        vec![FallbackRegion {
            old_lines: big,
            new_lines: big,
        }]
    );

    // `small` is still a syntax diff: one changed token, the literal.
    let line1: Vec<_> = c
        .structural
        .new_changes
        .iter()
        .filter(|t| t.line == 1)
        .collect();
    assert_eq!(line1.len(), 1);
    assert_eq!((line1[0].start_col, line1[0].end_col), (20, 21));
    // `big` is a word diff: the operator on each line.
    let ops = c
        .structural
        .new_changes
        .iter()
        .filter(|t| t.line > 3 && t.kind == TokenKind::Normal)
        .count();
    assert_eq!(ops, BIG);

    // A logic change outside the regions still says logic.
    assert_eq!(c.change_kind, ChangeKind::Logic);
}

#[test]
fn changes_only_in_a_fallback_region_are_unclassified() {
    let c = compare_rs(&big_fn(BIG, "+"), &big_fn(BIG, "*"));

    assert_eq!(c.mode, Mode::Structural);
    assert_eq!(c.fallback_regions.len(), 1);
    assert_eq!(c.change_kind, ChangeKind::Unclassified);
}

#[test]
fn small_files_have_no_fallback_regions() {
    let c = compare_rs("fn a() { 1 }\n", "fn a() { 2 }\n");

    assert!(c.fallback_regions.is_empty());
    assert_eq!(c.fallback_reason, None);
    let json = serde_json::to_value(&c).unwrap();
    assert!(json.get("fallback_regions").is_none());
}
