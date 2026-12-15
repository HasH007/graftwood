//! Each file's `change_kind`: logic, comments only or formatting only.

use std::path::Path;

use graftwood_engine::{ChangeKind, Input, Options, compare};

/// The kind with and without `ignore_comments`, which must agree.
fn kind(path: &str, old: Option<&str>, new: Option<&str>) -> ChangeKind {
    let run = |ignore_comments| {
        let path = Path::new(path);
        compare(
            Input {
                path,
                content: old.map(str::as_bytes),
            },
            Input {
                path,
                content: new.map(str::as_bytes),
            },
            &Options { ignore_comments },
        )
        .change_kind
    };
    let kind = run(false);
    assert_eq!(run(true), kind, "{path}: {old:?} -> {new:?}");
    kind
}

fn modified(path: &str, old: &str, new: &str) -> ChangeKind {
    kind(path, Some(old), Some(new))
}

const RS: &str = "// Says one.
fn one() -> i32 {
    1
}
";

#[test]
fn comment_changes_are_comments() {
    use ChangeKind::Comments;
    let changed = RS.replace("Says one", "Returns one");
    assert_eq!(modified("a.rs", RS, &changed), Comments);
    let added = RS.replace("    1\n", "    // Always.\n    1\n");
    assert_eq!(modified("a.rs", RS, &added), Comments);
    let doc = RS.replace("// Says", "/// Says");
    assert_eq!(modified("a.rs", RS, &doc), Comments);
    let removed = RS.replace("// Says one.\n", "");
    assert_eq!(modified("a.rs", RS, &removed), Comments);
    let trailing = RS.replace("Says one.", "Says one.  ");
    assert_eq!(modified("a.rs", RS, &trailing), Comments);
    let spaced = RS.replace("Says one.", "Says  one.");
    assert_eq!(modified("a.rs", RS, &spaced), Comments);
    let py = "def one():\n    # Says one.\n    return 1\n";
    assert_eq!(modified("a.py", py, &py.replace("Says", "Gives")), Comments);
}

#[test]
fn layout_changes_are_formatting() {
    use ChangeKind::Formatting;
    let one_line = "// Says one.\nfn one() -> i32 { 1 }\n";
    assert_eq!(modified("a.rs", RS, one_line), Formatting);
    let blank = RS.replace("fn one", "\nfn one");
    assert_eq!(modified("a.rs", RS, &blank), Formatting);
    assert_eq!(
        modified("a.json", "{\"a\": 1}\n", "{\n  \"a\": 1\n}\n"),
        Formatting
    );
    let block = "/* Says\n   one. */\nfn one() {}\n";
    let indented = block.replace("   one", "     one");
    assert_eq!(modified("a.rs", block, &indented), Formatting);
    let crlf = RS.replace('\n', "\r\n");
    assert_eq!(modified("a.rs", RS, &crlf), Formatting);
}

#[test]
fn code_changes_are_logic() {
    use ChangeKind::Logic;
    let code = RS.replace("    1\n", "    2\n");
    assert_eq!(modified("a.rs", RS, &code), Logic);
    let both = code.replace("Says one", "Says two");
    assert_eq!(modified("a.rs", RS, &both), Logic);
    // Whitespace inside a string changes the string.
    let s = "fn s() -> &'static str {\n    \"a b\"\n}\n";
    assert_eq!(modified("a.rs", s, &s.replace("a b", "a  b")), Logic);
    // A docstring is a string.
    let py = "def one():\n    \"\"\"Says one.\"\"\"\n    return 1\n";
    assert_eq!(modified("a.py", py, &py.replace("Says", "Gives")), Logic);
}

#[test]
fn added_and_removed_files_are_logic_unless_only_comments() {
    use ChangeKind::{Comments, Logic};
    assert_eq!(kind("a.rs", None, Some(RS)), Logic);
    assert_eq!(kind("a.rs", Some(RS), None), Logic);
    assert_eq!(kind("a.rs", None, Some("")), Logic);
    assert_eq!(kind("a.rs", None, Some("// Nothing yet.\n")), Comments);
}

#[test]
fn unparsed_changes_are_unclassified() {
    use ChangeKind::{Unchanged, Unclassified};
    assert_eq!(
        modified("a.txt", "hello world\n", "hello  world\n"),
        Unclassified
    );
    assert_eq!(modified("a.md", "# Hi\n", "# Hello\n"), Unclassified);
    let binary = kind("a.bin", Some("\0\x01"), Some("\0\x02"));
    assert_eq!(binary, Unclassified);
    assert_eq!(modified("a.rs", RS, RS), Unchanged);
}
