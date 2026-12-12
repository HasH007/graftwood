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
fn mcp_subcommand_is_wired() {
    let dir = fixture("mcp", &[]);
    let output = run(&dir, &["mcp"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("not implemented"));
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
