//! Snapshot tests over difftastic's `sample_files/`: each `name_1.ext`
//! is compared with `name_2.ext` and the JSON result is snapshotted.
//!
//! These are the safety net for fork drift: after moving the fork to a
//! new upstream tag, any changed result shows up here. Review changes
//! with `cargo insta review`.

use std::fs;
use std::path::Path;

use graftwood_engine::{Input, Options, Report, compare};

/// Larger pairs (difftastic's performance stress tests) are skipped.
const MAX_BYTES: u64 = 100_000;

/// The file's bytes as upstream committed them. Every sample text file
/// is stored with LF line endings, but git may check them out with CRLF
/// (`core.autocrlf` on Windows). Undo that so snapshots match on every
/// platform. Files that are not UTF-8 are never converted by git.
fn read_as_committed(path: &Path) -> Vec<u8> {
    let bytes = fs::read(path).unwrap();
    match String::from_utf8(bytes) {
        Ok(text) => text.replace("\r\n", "\n").into_bytes(),
        Err(e) => e.into_bytes(),
    }
}

#[test]
fn sample_files() {
    insta::glob!(graftwood_difft::SAMPLE_FILES_DIR, "*_1.*", |old_path| {
        let old_name = old_path.file_name().unwrap().to_str().unwrap();
        let new_name = old_name.replacen("_1.", "_2.", 1);
        let new_path = old_path.with_file_name(&new_name);

        let small = |p: &Path| fs::metadata(p).is_ok_and(|m| m.len() <= MAX_BYTES);
        if !small(old_path) || !small(&new_path) {
            return;
        }

        let old_bytes = read_as_committed(old_path);
        let new_bytes = read_as_committed(&new_path);
        let comparison = compare(
            Input {
                path: Path::new(old_name),
                content: Some(&old_bytes),
            },
            Input {
                path: Path::new(&new_name),
                content: Some(&new_bytes),
            },
            &Options::default(),
        );
        insta::assert_json_snapshot!(Report::new(vec![comparison]));
    });
}
