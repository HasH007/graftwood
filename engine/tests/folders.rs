//! `compare_folders` against real folders on disk.

use std::fs;
use std::path::{Path, PathBuf};

use graftwood_engine::{EntryKind, FolderOptions, Status, compare_folders};

/// A fresh directory with `old/` and `new/` holding the given files.
fn setup(name: &str, old: &[(&str, &[u8])], new: &[(&str, &[u8])]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    for (side, files) in [("old", old), ("new", new)] {
        fs::create_dir_all(dir.join(side)).unwrap();
        for (file, content) in files {
            let path = dir.join(side).join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }
    dir
}

fn statuses(dir: &Path, options: &FolderOptions) -> Vec<(String, Status)> {
    compare_folders(&dir.join("old"), &dir.join("new"), options)
        .unwrap()
        .entries
        .into_iter()
        .map(|e| (e.path, e.status))
        .collect()
}

fn owned(list: &[(&str, Status)]) -> Vec<(String, Status)> {
    list.iter().map(|(p, s)| (p.to_string(), *s)).collect()
}

#[test]
fn every_entry_is_classified_and_folders_sort_before_their_contents() {
    let dir = setup(
        "classified",
        &[
            ("a/same.txt", b"1"),
            ("a/changed.txt", b"old"),
            ("a-b.txt", b"x"),
            ("gone/x.txt", b"x"),
        ],
        &[
            ("a/same.txt", b"1"),
            ("a/changed.txt", b"new"),
            ("a-b.txt", b"x"),
            ("fresh/y.txt", b"y"),
        ],
    );
    use Status::*;
    assert_eq!(
        statuses(&dir, &FolderOptions::default()),
        owned(&[
            ("a", Modified),
            ("a/changed.txt", Modified),
            ("a/same.txt", Unchanged),
            ("a-b.txt", Unchanged),
            ("fresh", Added),
            ("fresh/y.txt", Added),
            ("gone", Removed),
            ("gone/x.txt", Removed),
        ])
    );
}

#[test]
fn same_size_files_are_compared_by_content_past_the_first_chunk() {
    let mut a = vec![b'x'; 200_000];
    let b = a.clone();
    let dir = setup("same_size", &[("big.bin", &a)], &[("big.bin", &b)]);
    assert_eq!(
        statuses(&dir, &FolderOptions::default()),
        owned(&[("big.bin", Status::Unchanged)])
    );

    a[150_000] = b'y';
    let dir = setup("same_size_differs", &[("big.bin", &a)], &[("big.bin", &b)]);
    assert_eq!(
        statuses(&dir, &FolderOptions::default()),
        owned(&[("big.bin", Status::Modified)])
    );
}

#[test]
fn hidden_and_ignored_files_are_skipped_unless_asked_for() {
    let files: &[(&str, &[u8])] = &[
        (".gitignore", b"*.log\n"),
        (".env", b"secret"),
        ("debug.log", b"1"),
        ("main.rs", b"fn main() {}"),
    ];
    let mut changed = files.to_vec();
    changed[1] = (".env", b"other");
    changed[2] = ("debug.log", b"2");
    let dir = setup("ignored", files, &changed);
    fs::create_dir_all(dir.join("old/.git")).unwrap();
    fs::write(dir.join("old/.git/HEAD"), "ref").unwrap();

    use Status::*;
    assert_eq!(
        statuses(&dir, &FolderOptions::default()),
        owned(&[("main.rs", Unchanged)])
    );
    assert_eq!(
        statuses(
            &dir,
            &FolderOptions {
                include_ignored: true
            }
        ),
        owned(&[
            (".env", Modified),
            (".gitignore", Unchanged),
            ("debug.log", Modified),
            ("main.rs", Unchanged),
        ])
    );
}

#[test]
fn a_file_replaced_by_a_folder_is_modified() {
    let dir = setup(
        "kind_change",
        &[("thing", b"file")],
        &[("thing/inside.txt", b"x")],
    );
    let report = compare_folders(
        &dir.join("old"),
        &dir.join("new"),
        &FolderOptions::default(),
    )
    .unwrap();
    let thing = &report.entries[0];
    assert_eq!(thing.status, Status::Modified);
    assert_eq!(thing.old.as_ref().unwrap().kind, EntryKind::File);
    assert_eq!(thing.new.as_ref().unwrap().kind, EntryKind::Folder);
    assert_eq!(report.entries[1].path, "thing/inside.txt");
    assert_eq!(report.entries[1].status, Status::Added);
}

#[test]
fn sizes_and_times_are_reported() {
    let dir = setup("info", &[("a.txt", b"12345")], &[("a.txt", b"12")]);
    let report = compare_folders(
        &dir.join("old"),
        &dir.join("new"),
        &FolderOptions::default(),
    )
    .unwrap();
    let entry = &report.entries[0];
    assert_eq!(entry.old.as_ref().unwrap().size, 5);
    assert_eq!(entry.new.as_ref().unwrap().size, 2);
    assert!(entry.new.as_ref().unwrap().modified.unwrap() > 1_600_000_000);
}

#[test]
fn a_file_is_not_a_folder() {
    let dir = setup("not_folder", &[("a.txt", b"1")], &[]);
    let err = compare_folders(
        &dir.join("old/a.txt"),
        &dir.join("new"),
        &FolderOptions::default(),
    )
    .unwrap_err();
    assert!(err.to_string().ends_with("a.txt is not a folder"), "{err}");
}
