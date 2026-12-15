//! `apply_edits` on real files. Each fixture is its own Git repository
//! (built with the `git` command), so backups never land in this one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use graftwood_engine::{Edit, EditOptions, apply_edits};

const SOURCE: &str = "struct Token;

impl Token {
    fn refresh(&self) -> u32 {
        let value = 1;
        value
    }

    fn validate(&self) -> bool {
        let value = 1;
        value == 1
    }
}

fn refresh() -> u32 {
    3
}
";

/// A fresh repository holding `files`, committed when `commit` is set.
fn repo(name: &str, files: &[(&str, &str)], commit: bool) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("apply")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    for (path, text) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    if commit {
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-q", "-m", "start"]);
    }
    dir
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git runs");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn edit(path: &str, definition: Option<&str>, find: &str, replace: &str) -> Edit {
    Edit {
        path: path.into(),
        definition: definition.map(Into::into),
        find: find.into(),
        replace: replace.into(),
    }
}

fn apply(dir: &Path, edits: &[Edit]) -> Result<graftwood_engine::EditResult, String> {
    apply_edits(dir, edits, &EditOptions::default()).map_err(|e| e.to_string())
}

fn read(dir: &Path, path: &str) -> String {
    fs::read_to_string(dir.join(path)).unwrap()
}

#[test]
fn a_definition_narrows_where_the_text_must_occur() {
    let dir = repo("narrows", &[("src/token.rs", SOURCE)], true);
    // `let value = 1;` occurs twice in the file, once in validate.
    let result = apply(
        &dir,
        &[edit(
            "src/token.rs",
            Some("validate"),
            "let value = 1;",
            "let value = 2;",
        )],
    )
    .unwrap();
    let text = read(&dir, "src/token.rs");
    assert_eq!(
        text,
        SOURCE.replacen(
            "value = 1;\n        value ==",
            "value = 2;\n        value ==",
            1
        )
    );
    assert_eq!(result.files.len(), 1);
    let file = &result.files[0];
    assert_eq!(file.path, "src/token.rs");
    assert_eq!(file.edits, 1);
    assert_eq!(file.backup, None, "Git can restore a committed file");
    assert!(!file.comparison.line_hunks.is_empty());
}

#[test]
fn the_same_text_twice_needs_more_context() {
    let dir = repo("twice", &[("a.rs", SOURCE)], true);
    let err = apply(&dir, &[edit("a.rs", None, "let value = 1;", "x")]).unwrap_err();
    assert!(
        err.contains("occurs 2 times in the file, at lines 5, 10;"),
        "{err}"
    );
    assert_eq!(read(&dir, "a.rs"), SOURCE);
}

#[test]
fn a_short_name_must_name_one_definition() {
    let two = "struct A;
struct B;

impl A {
    fn new() -> u32 {
        1
    }
}

impl B {
    fn new() -> u32 {
        1
    }
}
";
    let dir = repo("names", &[("a.rs", SOURCE), ("two.rs", two)], true);
    let err = apply(&dir, &[edit("two.rs", Some("new"), "1", "2")]).unwrap_err();
    assert!(
        err.contains("new could be A::new (lines 5-7) or B::new (lines 11-13)"),
        "{err}"
    );

    let err = apply(&dir, &[edit("a.rs", Some("missing"), "1", "2")]).unwrap_err();
    assert!(err.contains("no definition named missing"), "{err}");
    assert!(err.contains("Token::validate"), "{err}");

    // A qualified name wins over the ends of longer ones: `refresh` is
    // the top-level function, not the method.
    apply(&dir, &[edit("two.rs", Some("B::new"), "1", "2")]).unwrap();
    apply(&dir, &[edit("a.rs", Some("refresh"), "    3\n", "    4\n")]).unwrap();
    apply(&dir, &[edit("a.rs", Some("Token::refresh"), "= 1", "= 5")]).unwrap();
    let text = read(&dir, "a.rs");
    assert!(text.contains("let value = 5;\n        value\n"), "{text}");
    assert!(text.contains("    4\n"), "{text}");
    assert!(read(&dir, "two.rs").ends_with("fn new() -> u32 {\n        2\n    }\n}\n"));
}

#[test]
fn text_outside_the_definition_is_reported_as_elsewhere() {
    let dir = repo("elsewhere", &[("a.rs", SOURCE)], true);
    let err = apply(
        &dir,
        &[edit("a.rs", Some("validate"), "    3\n", "    4\n")],
    )
    .unwrap_err();
    assert!(err.contains("occurs once elsewhere"), "{err}");
    let err = apply(&dir, &[edit("a.rs", None, "nowhere", "x")]).unwrap_err();
    assert!(err.contains("doesn't occur in the file"), "{err}");
}

#[test]
fn edits_apply_in_order_and_all_or_none() {
    let dir = repo(
        "all_or_none",
        &[("a.rs", SOURCE), ("b.rs", "fn b() {}\n")],
        true,
    );
    // The second edit sees the first's result.
    let ok = [
        edit("a.rs", Some("validate"), "value == 1", "value == 7"),
        edit("a.rs", Some("validate"), "value == 7", "value == 8"),
        edit("b.rs", None, "fn b() {}", "fn b() { b2() }"),
    ];
    let failing = [
        ok[0].clone(),
        ok[2].clone(),
        edit("a.rs", None, "absent", "x"),
    ];
    let err = apply_edits(&dir, &failing, &EditOptions::default()).unwrap_err();
    assert_eq!(err.edit, Some(2));
    assert!(err.to_string().starts_with("edit 3: "), "{err}");
    assert_eq!(read(&dir, "a.rs"), SOURCE);
    assert_eq!(read(&dir, "b.rs"), "fn b() {}\n");

    let result = apply(&dir, &ok).unwrap();
    let paths: Vec<_> = result
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.edits))
        .collect();
    assert_eq!(paths, [("a.rs", 2), ("b.rs", 1)]);
    assert!(read(&dir, "a.rs").contains("value == 8"));
    assert_eq!(read(&dir, "b.rs"), "fn b() { b2() }\n");
}

#[test]
fn a_dry_run_writes_nothing() {
    let dir = repo("dry_run", &[("a.rs", SOURCE)], false);
    let options = EditOptions {
        dry_run: true,
        ..EditOptions::default()
    };
    let result = apply_edits(&dir, &[edit("a.rs", None, "3\n", "4\n")], &options).unwrap();
    assert!(result.dry_run);
    assert_eq!(result.files[0].backup, None);
    assert!(!result.files[0].comparison.line_hunks.is_empty());
    assert_eq!(read(&dir, "a.rs"), SOURCE);
    assert!(!dir.join(".graftwood").exists());
}

#[test]
fn windows_line_endings_are_kept() {
    let crlf = SOURCE.replace('\n', "\r\n");
    let dir = repo("crlf", &[("a.rs", &crlf)], true);
    apply(
        &dir,
        &[edit(
            "a.rs",
            Some("Token::validate"),
            "let value = 1;\n        value == 1",
            "let value = 2;\n        value == 2",
        )],
    )
    .unwrap();
    let text = read(&dir, "a.rs");
    assert!(
        text.contains("let value = 2;\r\n        value == 2\r\n"),
        "{text:?}"
    );
    assert!(!text.replace("\r\n", "").contains('\n'));
}

#[test]
fn a_syntax_error_is_refused_unless_allowed() {
    let dir = repo("syntax", &[("a.rs", SOURCE)], true);
    let broken = [edit(
        "a.rs",
        Some("validate"),
        "value == 1\n    }",
        "value == 1\n",
    )];
    let err = apply(&dir, &broken).unwrap_err();
    assert!(err.contains("syntax error"), "{err}");
    assert_eq!(read(&dir, "a.rs"), SOURCE);

    let options = EditOptions {
        allow_syntax_errors: true,
        ..EditOptions::default()
    };
    apply_edits(&dir, &broken, &options).unwrap();
    assert_ne!(read(&dir, "a.rs"), SOURCE);

    // A file that was already broken can still be edited.
    apply(&dir, &[edit("a.rs", None, "3\n", "4\n")]).unwrap();
}

#[test]
fn files_git_cannot_restore_are_backed_up() {
    let dir = repo(
        "backups",
        &[
            ("src/clean.rs", "fn a() {}\n"),
            ("src/changed.rs", "fn b() {}\n"),
        ],
        true,
    );
    fs::write(dir.join("src/changed.rs"), "fn b() { 1 }\n").unwrap();
    fs::write(dir.join("src/new.rs"), "fn c() {}\n").unwrap();

    // Run from a subfolder: backups still go to the repository root,
    // outside the folder, so their paths are absolute.
    let sub = dir.join("src");
    let result = apply(
        &sub,
        &[
            edit("clean.rs", None, "{}", "{ 2 }"),
            edit("changed.rs", None, "1", "3"),
            edit("new.rs", None, "{}", "{ 4 }"),
        ],
    )
    .unwrap();
    let backups: Vec<_> = result.files.iter().map(|f| f.backup.clone()).collect();
    assert_eq!(backups[0], None);
    for (backup, (name, original)) in backups[1..]
        .iter()
        .zip([("changed.rs", "fn b() { 1 }\n"), ("new.rs", "fn c() {}\n")])
    {
        let backup = backup.as_deref().expect("backed up");
        assert!(Path::new(backup).is_absolute(), "{backup}");
        assert!(backup.contains("/.graftwood/backups/"), "{backup}");
        assert!(backup.ends_with(&format!("/src/{name}")), "{backup}");
        assert_eq!(fs::read_to_string(backup).unwrap(), original);
    }
    assert_eq!(read(&dir, ".graftwood/.gitignore"), "*\n");
    assert_eq!(read(&dir, "src/new.rs"), "fn c() { 4 }\n");

    // The backups don't show as changes.
    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let status = String::from_utf8(status.stdout).unwrap();
    assert!(!status.contains(".graftwood"), "{status}");
}

#[test]
fn outside_a_repository_every_file_is_backed_up() {
    let dir = std::env::temp_dir().join(format!("graftwood-apply-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.rs"), "fn a() {}\n").unwrap();
    let result = apply(&dir, &[edit("a.rs", None, "{}", "{ 1 }")]);
    // A temp folder inside some repository would decide otherwise; skip
    // rather than guess.
    if let Ok(result) = &result {
        let backup = result.files[0].backup.as_deref().expect("backed up");
        assert!(backup.starts_with(".graftwood/backups/"), "{backup}");
        assert_eq!(read(&dir, backup), "fn a() {}\n");
        assert_eq!(read(&dir, "a.rs"), "fn a() { 1 }\n");
    }
    fs::remove_dir_all(&dir).unwrap();
    result.unwrap();
}

#[test]
fn an_unreadable_or_empty_edit_fails_clearly() {
    let dir = repo("bad_input", &[("a.rs", SOURCE)], true);
    let err = apply(&dir, &[edit("missing.rs", None, "a", "b")]).unwrap_err();
    assert!(err.starts_with("edit 1: missing.rs: "), "{err}");
    let err = apply(&dir, &[edit("a.rs", None, "", "b")]).unwrap_err();
    assert!(err.contains("find is empty"), "{err}");
    fs::write(dir.join("bin.dat"), [0xff, 0xfe, 0x00]).unwrap();
    let err = apply(&dir, &[edit("bin.dat", None, "a", "b")]).unwrap_err();
    assert!(err.contains("isn't UTF-8"), "{err}");
}
