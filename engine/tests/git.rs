//! `compare_git` against real repositories. The `git` command only
//! builds the fixtures; the engine reads them with gix.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use graftwood_engine::{
    GitChanges, GitFile, Options, Status, compare_git, git_changed_files, git_repository,
};

/// A fresh repository with `core.autocrlf` as given, so the developer's
/// own Git config can't change the results.
fn repo(name: &str, autocrlf: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("git")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["config", "core.autocrlf", autocrlf]);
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

fn write(dir: &Path, file: &str, content: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

/// `path status` for each changed file.
fn changes(dir: &Path, which: GitChanges) -> Vec<String> {
    compare_git(dir, &which, &Options::default())
        .unwrap()
        .files
        .iter()
        .map(|f| {
            let path = f.new_path.as_deref().or(f.old_path.as_deref()).unwrap();
            let status = match f.status {
                Status::Added => "added",
                Status::Removed => "removed",
                Status::Modified => "modified",
                Status::Unchanged => "unchanged",
            };
            format!("{path} {status}")
        })
        .collect()
}

const A: &str = "fn main() {\n    println!(\"one\");\n}\n";
const A2: &str = "fn main() {\n    println!(\"two\");\n}\n";

#[test]
fn unstaged_changes_include_untracked_files_but_not_ignored_ones() {
    let dir = repo("unstaged", "false");
    write(&dir, "src/a.rs", A);
    write(&dir, "b.txt", "bye\n");
    write(&dir, ".gitignore", "*.log\n");
    commit_all(&dir, "first");

    write(&dir, "src/a.rs", A2);
    fs::remove_file(dir.join("b.txt")).unwrap();
    write(&dir, "docs/new.md", "hi\n");
    write(&dir, "debug.log", "noise\n");

    assert_eq!(
        changes(&dir, GitChanges::Unstaged),
        ["b.txt removed", "docs/new.md added", "src/a.rs modified"]
    );
    // Paths are relative to the repository, from any folder inside it.
    assert_eq!(changes(&dir.join("src"), GitChanges::Unstaged).len(), 3);

    let report = compare_git(&dir, &GitChanges::Unstaged, &Options::default()).unwrap();
    let a = &report.files[2];
    assert_eq!(a.language.as_deref(), Some("Rust"));
    assert_eq!(a.line_hunks.len(), 1);
}

#[test]
fn staged_changes_are_separate_from_unstaged_ones() {
    let dir = repo("staged", "false");
    write(&dir, "a.rs", A);
    write(&dir, "b.rs", A);
    commit_all(&dir, "first");

    write(&dir, "a.rs", A2);
    git(&dir, &["add", "a.rs"]);
    write(&dir, "b.rs", A2);

    assert_eq!(changes(&dir, GitChanges::Staged), ["a.rs modified"]);
    assert_eq!(changes(&dir, GitChanges::Unstaged), ["b.rs modified"]);
}

#[test]
fn staged_files_in_a_repository_with_no_commits() {
    let dir = repo("unborn", "false");
    write(&dir, "a.rs", A);
    git(&dir, &["add", "a.rs"]);
    assert_eq!(changes(&dir, GitChanges::Staged), ["a.rs added"]);
}

#[test]
fn a_branch_is_compared_with_where_it_forked() {
    let dir = repo("branch", "false");
    write(&dir, "a.rs", A);
    write(&dir, "shared.txt", "1\n");
    commit_all(&dir, "first");
    git(&dir, &["checkout", "-q", "-b", "feature"]);
    write(&dir, "a.rs", A2);
    write(&dir, "feature.txt", "new\n");
    commit_all(&dir, "feature work");
    git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "shared.txt", "2\n");
    commit_all(&dir, "main moves on");
    let branch = |base: &str, head: Option<&str>| GitChanges::Branch {
        base: base.into(),
        head: head.map(Into::into),
    };

    // Not checked out: named as the head. main's later change is not
    // part of the branch.
    assert_eq!(
        changes(&dir, branch("main", Some("feature"))),
        ["a.rs modified", "feature.txt added"]
    );
    // The other way round: main's change since it forked from feature.
    assert_eq!(
        changes(&dir, branch("feature", Some("main"))),
        ["shared.txt modified"]
    );

    git(&dir, &["checkout", "-q", "feature"]);
    assert_eq!(
        changes(&dir, branch("main", None)),
        ["a.rs modified", "feature.txt added"]
    );
    // An annotated tag works as a base too: it names a tag object, not
    // a commit.
    git(&dir, &["tag", "-a", "v1", "-m", "release", "main~1"]);
    assert_eq!(
        changes(&dir, branch("v1", None)),
        ["a.rs modified", "feature.txt added"]
    );
    for (base, head) in [("nope", None), ("main", Some("nope"))] {
        let err = compare_git(&dir, &branch(base, head), &Options::default()).unwrap_err();
        assert!(err.to_string().starts_with("nope:"), "{err}");
    }
}

#[test]
fn line_endings_converted_by_git_are_not_changes() {
    let dir = repo("crlf", "true");
    write(&dir, "a.txt", "one\ntwo\n");
    commit_all(&dir, "first");
    // What a Windows checkout with autocrlf holds: the same text, CRLF.
    write(&dir, "a.txt", "one\r\ntwo\r\n");
    assert_eq!(changes(&dir, GitChanges::Unstaged), Vec::<String>::new());

    write(&dir, "a.txt", "one\r\nthree\r\n");
    let report = compare_git(&dir, &GitChanges::Unstaged, &Options::default()).unwrap();
    // Compared as Git stores it, so only the real change shows.
    assert_eq!(report.files[0].line_hunks.len(), 1);
    assert_eq!(report.files[0].line_hunks[0].new_lines, ["three"]);
}

#[test]
fn a_folder_outside_any_repository_is_an_error() {
    let outside = std::env::temp_dir().join("graftwood-not-a-repo");
    fs::create_dir_all(&outside).unwrap();
    assert!(compare_git(&outside, &GitChanges::Unstaged, &Options::default()).is_err());
}

#[test]
fn the_repository_root_branch_and_default_base() {
    let dir = repo("info", "false");
    write(&dir, "src/a.rs", "fn a() {}\n");

    // No commits yet: the branch exists in name only.
    let info = git_repository(&dir.join("src")).unwrap();
    assert_eq!(info.root, std::path::absolute(&dir).unwrap());
    assert_eq!(info.branch.as_deref(), Some("main"));
    assert_eq!(info.default_base, None);

    commit_all(&dir, "one");
    git(&dir, &["switch", "-q", "-c", "feature/x"]);
    let info = git_repository(&dir).unwrap();
    assert_eq!(info.branch.as_deref(), Some("feature/x"));
    assert_eq!(info.default_base.as_deref(), Some("main"));
    assert_eq!(info.branches, ["feature/x", "main"]);

    git(&dir, &["switch", "-q", "--detach"]);
    assert_eq!(git_repository(&dir).unwrap().branch, None);
}

#[test]
fn changed_files_carry_both_versions() {
    let dir = repo("versions", "false");
    write(&dir, "a.txt", "one\n");
    write(&dir, "gone.txt", "bye\n");
    commit_all(&dir, "one");
    write(&dir, "a.txt", "two\n");
    fs::remove_file(dir.join("gone.txt")).unwrap();

    let files = git_changed_files(&dir, &GitChanges::Unstaged).unwrap();
    assert_eq!(
        files,
        [
            GitFile {
                path: "a.txt".into(),
                old: Some(b"one\n".to_vec()),
                new: Some(b"two\n".to_vec()),
            },
            GitFile {
                path: "gone.txt".into(),
                old: Some(b"bye\n".to_vec()),
                new: None,
            },
        ]
    );
}

#[test]
fn uncommitted_changes_are_the_working_tree_against_head() {
    let dir = repo("uncommitted", "false");
    write(&dir, "staged.rs", A);
    write(&dir, "both.rs", A);
    write(&dir, "undone.rs", A);
    write(&dir, "same.rs", A);
    commit_all(&dir, "first");

    write(&dir, "staged.rs", A2);
    git(&dir, &["add", "staged.rs"]);
    // Staged, then changed again: HEAD against the latest version.
    write(&dir, "both.rs", A2);
    git(&dir, &["add", "both.rs"]);
    write(&dir, "both.rs", "fn main() {}\n");
    // Staged, then put back as committed: no change at all.
    write(&dir, "undone.rs", A2);
    git(&dir, &["add", "undone.rs"]);
    write(&dir, "undone.rs", A);
    write(&dir, "new.txt", "new\n");

    assert_eq!(
        changes(&dir, GitChanges::Uncommitted),
        ["both.rs modified", "new.txt added", "staged.rs modified"]
    );
    let files = git_changed_files(&dir, &GitChanges::Uncommitted).unwrap();
    assert_eq!(files[0].old.as_deref(), Some(A.as_bytes()));
    assert_eq!(files[0].new.as_deref(), Some(&b"fn main() {}\n"[..]));
}
