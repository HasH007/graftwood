//! End-to-end tests of the `graftwood-diff` binary.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

/// A fresh directory holding the given files.
fn fixture(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (file, content) in files {
        fs::write(dir.join(file), content).unwrap();
    }
    dir
}

fn run(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_graftwood-diff"))
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

const A: &str = "fn main() {\n    let x = 1;\n    println!(\"{x}\");\n}\n";
const B: &str = "fn main() {\n    let x = 2;\n    println!(\"{x}\");\n}\n";

#[test]
fn json_output() {
    let dir = fixture("json_output", &[("a.rs", A), ("b.rs", B)]);
    let output = run(&dir, &["a.rs", "b.rs", "--json"]);
    assert!(output.status.success());
    insta::assert_snapshot!(stdout(&output));
}

#[test]
fn text_output_is_a_unified_diff() {
    let dir = fixture("text_output", &[("a.rs", A), ("b.rs", B)]);
    let output = run(&dir, &["a.rs", "b.rs"]);
    assert!(output.status.success());
    insta::assert_snapshot!(stdout(&output));
}

#[test]
fn formatting_only_change_is_flagged() {
    let dir = fixture(
        "formatting_only",
        &[("a.rs", "fn f() { 1 }\n"), ("b.rs", "fn f() {\n    1\n}\n")],
    );
    let output = run(&dir, &["a.rs", "b.rs", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["files"][0]["status"], "modified");
    assert_eq!(json["files"][0]["syntactic_changes"], false);
}

#[test]
fn exit_code_reports_changes() {
    let dir = fixture("exit_code", &[("a.rs", A), ("b.rs", B), ("c.rs", A)]);
    assert_eq!(
        run(&dir, &["a.rs", "b.rs", "--exit-code"]).status.code(),
        Some(1)
    );
    assert_eq!(
        run(&dir, &["a.rs", "c.rs", "--exit-code"]).status.code(),
        Some(0)
    );
    assert_eq!(run(&dir, &["a.rs", "b.rs"]).status.code(), Some(0));
}

#[test]
fn missing_file_is_an_error() {
    let dir = fixture("missing_file", &[("a.rs", A)]);
    let output = run(&dir, &["a.rs", "nope.rs"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("nope.rs"));
}

#[test]
fn mcp_subcommand_serves_until_stdin_closes() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = fixture("mcp", &[("a.rs", A), ("b.rs", B)]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_graftwood-diff"))
        .arg("mcp")
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#
    )
    .unwrap();
    // Paths relative to the server's working directory.
    writeln!(
        stdin,
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"compare_files","arguments":{{"old":"a.rs","new":"b.rs"}}}}}}"#
    )
    .unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let replies: Vec<serde_json::Value> = stdout(&output)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        replies[1]["result"]["structuredContent"]["files"][0]["status"],
        "modified"
    );
}

/// `schema/report.schema.json` is what `graftwood-diff schema` prints.
/// After changing a result type, regenerate it with
/// `UPDATE_SCHEMA=1 cargo test -p graftwood-cli schema_file_is_current`
/// and review the diff: a removed or renamed field needs a
/// `SCHEMA_VERSION` bump.
#[test]
fn schema_file_is_current() {
    for (file, args) in [
        ("report.schema.json", &["schema"][..]),
        ("folder-report.schema.json", &["schema", "--folders"][..]),
        ("scope-report.schema.json", &["schema", "--scope"][..]),
        ("apply-result.schema.json", &["schema", "--apply"][..]),
    ] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../schema")
            .join(file);
        let output = Command::new(env!("CARGO_BIN_EXE_graftwood-diff"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        let printed = stdout(&output);
        if std::env::var_os("UPDATE_SCHEMA").is_some() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, &printed).unwrap();
        }
        let committed = fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            committed == printed,
            "schema/{file} is out of date; rerun with UPDATE_SCHEMA=1"
        );
    }
}

/// Two folders under one fresh directory: `old/` and `new/`.
fn folders(name: &str, old: &[(&str, &str)], new: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    for (side, files) in [("old", old), ("new", new)] {
        for (file, content) in files {
            let path = dir.join(side).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }
    dir
}

#[test]
fn folders_list_the_files_that_differ() {
    let dir = folders(
        "folders_text",
        &[("same.txt", "x"), ("src/a.rs", A), ("gone.md", "bye")],
        &[("same.txt", "x"), ("src/a.rs", B), ("docs/new.md", "hi")],
    );
    let output = run(&dir, &["old", "new", "--exit-code"]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "A docs/new.md\nD gone.md\nM src/a.rs\n");
}

#[test]
fn folders_json_and_ignored_files() {
    let dir = folders(
        "folders_json",
        &[(".gitignore", "build/\n"), ("build/out.bin", "1")],
        &[(".gitignore", "build/\n"), ("build/out.bin", "2")],
    );
    let output = run(&dir, &["old", "new", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["entries"], serde_json::json!([]));

    let output = run(&dir, &["old", "new", "--json", "--all"]);
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let paths: Vec<_> = json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            format!(
                "{} {}",
                e["path"].as_str().unwrap(),
                e["status"].as_str().unwrap()
            )
        })
        .collect();
    assert_eq!(
        paths,
        [
            ".gitignore unchanged",
            "build modified",
            "build/out.bin modified"
        ]
    );
}

#[test]
fn a_file_and_a_folder_is_an_error() {
    let dir = folders("folders_mixed", &[("a.txt", "x")], &[("a.txt", "x")]);
    let output = run(&dir, &["old", "old/a.txt"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("two files or two folders"));
}

/// Runs `git` to build a fixture repository; the tool itself never does.
fn git(dir: &PathBuf, args: &[&str]) {
    let status = Command::new("git")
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
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
fn git_compares_uncommitted_staged_and_branch_changes() {
    let dir = fixture("git_changes", &[("a.rs", A)]);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    git(&dir, &["switch", "-q", "-c", "feature"]);
    fs::write(dir.join("a.rs"), B).unwrap();
    git(&dir, &["commit", "-q", "-am", "two"]);
    fs::write(dir.join("new.rs"), A).unwrap();
    git(&dir, &["add", "new.rs"]);
    fs::write(dir.join("note.txt"), "hi\n").unwrap();

    let files = |args: &[&str]| {
        let output = run(&dir, args);
        assert!(output.status.success(), "{args:?}");
        let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        json["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| format!("{} {}", f["new_path"].as_str().unwrap(), f["status"]))
            .collect::<Vec<_>>()
    };
    assert_eq!(files(&["git", "--json"]), ["note.txt \"added\""]);
    assert_eq!(files(&["git", "--staged", "--json"]), ["new.rs \"added\""]);
    assert_eq!(
        files(&["git", "--head", "--json"]),
        ["new.rs \"added\"", "note.txt \"added\""]
    );
    assert_eq!(
        files(&["git", "--base", "main", "--json"]),
        ["a.rs \"modified\""]
    );

    // A branch that isn't checked out: main has nothing since feature
    // forked from it, and feature from main is what HEAD showed.
    git(&dir, &["switch", "-q", "-c", "other"]);
    assert_eq!(
        files(&["git", "--base", "main", "--branch", "feature", "--json"]),
        ["a.rs \"modified\""]
    );
    assert_eq!(
        files(&["git", "--base", "feature", "--branch", "main", "--json"]),
        Vec::<String>::new()
    );
    let no_base = run(&dir, &["git", "--branch", "feature"]);
    assert_eq!(no_base.status.code(), Some(2));
    git(&dir, &["switch", "-q", "feature"]);

    let text = run(&dir, &["git", "--base", "main", "--exit-code"]);
    assert_eq!(text.status.code(), Some(1));
    assert!(stdout(&text).starts_with("--- a.rs\n+++ a.rs\n"));

    let unknown = run(&dir, &["git", "--base", "nope"]);
    assert_eq!(unknown.status.code(), Some(2));
}

#[test]
fn check_lists_changes_outside_the_scope() {
    let old = "fn a() -> i32 {\n    1\n}\n\nfn b() -> i32 {\n    1\n}\n";
    let new = "fn a() -> i32 {\n    2\n}\n\nfn b() -> i32 {\n    2\n}\n";
    let dir = fixture("check", &[("lib.rs", old)]);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);
    fs::write(dir.join("lib.rs"), new).unwrap();

    let out = run(&dir, &["check", "--definitions", "a"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        stdout(&out),
        "1 change outside the scope:\n  lib.rs:5-7  b (body changed)\n"
    );

    let json = run(&dir, &["check", "--definitions", "a", "--json"]);
    let json: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(json["in_scope"], false);
    assert_eq!(json["outside"][0]["definition"], "b");

    let ok = run(&dir, &["check", "--definitions", "a", "--definitions", "b"]);
    assert_eq!(ok.status.code(), Some(0));
    assert_eq!(stdout(&ok), "In scope.\n");
    assert_eq!(
        run(&dir, &["check", "--files", "*.rs"]).status.code(),
        Some(0)
    );

    // Nothing allowed at all is a usage error, not "everything is out".
    assert_eq!(run(&dir, &["check"]).status.code(), Some(2));
}

#[test]
fn apply_reads_edits_from_a_file_or_stdin() {
    use std::io::Write;
    use std::process::Stdio;

    // Its own repository, committed, so no backup is written.
    let dir = fixture("apply", &[("a.rs", A)]);
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", "false"]);
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "one"]);

    fs::write(
        dir.join("edits.json"),
        r#"[{"path": "a.rs", "definition": "main", "find": "let x = 1;", "replace": "let x = 2;"}]"#,
    )
    .unwrap();
    let output = run(&dir, &["apply", "edits.json", "--dry-run"]);
    assert!(output.status.success());
    let text = stdout(&output);
    assert!(
        text.starts_with("Would apply 1 edit to a.rs\n--- a.rs\n+++ a.rs\n"),
        "{text}"
    );
    assert!(
        text.contains("\n-    let x = 1;\n+    let x = 2;\n"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(dir.join("a.rs")).unwrap(), A);

    let mut child = Command::new(env!("CARGO_BIN_EXE_graftwood-diff"))
        .args(["apply", "--json"])
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            br#"{"edits": [{"path": "a.rs", "find": "let x = 1;", "replace": "let x = 2;"}]}"#,
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["dry_run"], false);
    assert_eq!(json["files"][0]["path"], "a.rs");
    assert!(json["files"][0].get("backup").is_none());
    assert_eq!(fs::read_to_string(dir.join("a.rs")).unwrap(), B);

    // A failing edit is an error, and changes nothing.
    let output = run(&dir, &["apply", "edits.json"]);
    assert_eq!(output.status.code(), Some(2));
    let err = String::from_utf8(output.stderr).unwrap();
    assert!(err.contains("edit 1: find doesn't occur in main"), "{err}");
    assert_eq!(fs::read_to_string(dir.join("a.rs")).unwrap(), B);
}

#[test]
fn text_output_marks_comment_and_formatting_only_files() {
    let commented = A.replace("let x = 1;", "let x = 1; // one");
    let reformatted = A.replace("    let x = 1;\n", "    let x =\n        1;\n");
    let dir = fixture(
        "change_kind",
        &[("a.rs", A), ("c.rs", &commented), ("f.rs", &reformatted)],
    );
    let output = run(&dir, &["a.rs", "c.rs"]);
    assert!(stdout(&output).contains("+++ c.rs\n# Comments only.\n"));
    let output = run(&dir, &["a.rs", "f.rs"]);
    assert!(stdout(&output).contains("+++ f.rs\n# Formatting only: no syntactic changes.\n"));
    let output = run(&dir, &["a.rs", "c.rs", "--json"]);
    assert!(stdout(&output).contains("\"change_kind\": \"comments\""));
}
