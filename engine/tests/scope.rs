//! The scope check against real comparisons.

use std::path::Path;

use graftwood_engine::{Input, Options, Report, Scope, ScopeReport, check_scope, compare};

const OLD: &str = "use std::fmt;

struct Token;

impl Token {
    fn refresh(&self) -> u32 {
        1
    }

    fn validate(&self) -> bool {
        true
    }
}

fn helper() -> u32 {
    2
}
";

/// refresh and validate change; an import changes; helper is only
/// reformatted; extra is new.
const NEW: &str = "use std::io;

struct Token;

impl Token {
    fn refresh(&self) -> u32 {
        2
    }

    fn validate(&self) -> bool {
        false
    }
}

fn helper() -> u32 { 2 }

fn extra() {}
";

fn file(path: &str, old: Option<&str>, new: Option<&str>) -> graftwood_engine::FileComparison {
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
        &Options::default(),
    )
}

fn check(report: &Report, files: &[&str], definitions: &[&str]) -> ScopeReport {
    let scope = Scope {
        files: files.iter().map(|s| s.to_string()).collect(),
        definitions: definitions.iter().map(|s| s.to_string()).collect(),
    };
    check_scope(report, &scope).unwrap()
}

/// `path reason name-or-lines` for each change out of scope.
fn outside(report: &ScopeReport) -> Vec<String> {
    report
        .outside
        .iter()
        .map(|o| {
            let what = match (&o.definition, o.new_lines.or(o.old_lines)) {
                (Some(name), _) => name.clone(),
                (None, Some(lines)) => format!("lines {}-{}", lines.start, lines.end),
                (None, None) => "whole file".into(),
            };
            format!("{} {:?} {what}", o.path, o.reason)
        })
        .collect()
}

fn lib() -> Report {
    Report::new(vec![file("src/lib.rs", Some(OLD), Some(NEW))])
}

#[test]
fn changes_outside_the_allowed_definitions_are_listed() {
    let result = check(&lib(), &[], &["refresh"]);
    assert!(!result.in_scope);
    assert_eq!(
        outside(&result),
        [
            "src/lib.rs Definition Token::validate",
            "src/lib.rs Definition extra",
            // The import: no definition around it.
            "src/lib.rs OutsideDefinitions lines 1-1",
        ]
    );
    // helper was only reformatted: not a change in behaviour.
    assert!(!outside(&result).iter().any(|o| o.contains("helper")));
}

#[test]
fn a_container_allows_what_is_inside_it() {
    let result = check(&lib(), &[], &["Token", "extra"]);
    assert_eq!(
        outside(&result),
        ["src/lib.rs OutsideDefinitions lines 1-1"]
    );
}

#[test]
fn allowed_files_allow_every_change_in_them() {
    for files in [
        &["src/**"][..],
        &["src"],
        &["src/"],
        &["src/*.rs"],
        &["src/lib.rs"],
    ] {
        let result = check(&lib(), files, &[]);
        assert!(result.in_scope, "{files:?}: {:?}", outside(&result));
    }
    // `*` doesn't cross folders.
    assert!(!check(&lib(), &["*.rs"], &[]).in_scope);
}

#[test]
fn a_definition_can_be_limited_to_some_files() {
    let other = check(&lib(), &[], &["src/other.rs#Token", "extra"]);
    assert!(outside(&other).contains(&"src/lib.rs Definition Token::validate".to_string()));
    let here = check(&lib(), &[], &["src/*.rs#Token", "extra"]);
    assert_eq!(outside(&here), ["src/lib.rs OutsideDefinitions lines 1-1"]);
}

#[test]
fn files_without_definitions_are_checked_whole() {
    let report = Report::new(vec![
        file(
            "docs/guide.md",
            Some("# Guide\n"),
            Some("# Guide\n\nMore.\n"),
        ),
        file("notes.txt", None, Some("new\n")),
    ]);
    let result = check(&report, &[], &["refresh"]);
    assert_eq!(
        outside(&result),
        ["docs/guide.md File whole file", "notes.txt File whole file"]
    );
    let result = check(&report, &["docs/", "notes.txt"], &[]);
    assert!(result.in_scope);
}

#[test]
fn renaming_an_allowed_definition_is_in_scope() {
    let old = "fn old_name() -> u32 {\n    1\n}\n";
    let new = "fn new_name() -> u32 {\n    1\n}\n";
    let report = Report::new(vec![file("a.rs", Some(old), Some(new))]);
    assert!(check(&report, &[], &["old_name"]).in_scope);
    assert!(!check(&report, &[], &["other"]).in_scope);
}

#[test]
fn a_bad_glob_is_an_error() {
    let scope = Scope {
        files: vec!["src/[".into()],
        definitions: Vec::new(),
    };
    assert!(check_scope(&lib(), &scope).is_err());
}

#[test]
fn the_report_serializes_with_snake_case_reasons() {
    let result = check(&lib(), &[], &["refresh", "Token", "extra"]);
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["outside"][0]["reason"], "outside_definitions");
    assert!(json["outside"][0]["hunk"].is_string());
    assert!(json["outside"][0].get("definition").is_none());
}

#[test]
fn a_new_file_with_nothing_allowed_is_one_change() {
    let json = "{\n  \"a\": {\n    \"b\": {\n      \"c\": 1\n    }\n  },\n  \"d\": 2\n}\n";
    let report = Report::new(vec![file("config.json", None, Some(json))]);
    assert_eq!(
        outside(&check(&report, &[], &["refresh"])),
        ["config.json File whole file"]
    );
    // With one of its definitions allowed, the rest are listed one by
    // one; keys inside an added key are covered by it.
    assert_eq!(
        outside(&check(&report, &[], &["d"])),
        ["config.json Definition a"]
    );
}

#[test]
fn members_of_an_added_container_are_covered_by_it() {
    let old = "fn keep() {}\n";
    let new = "fn keep() {}\n\nstruct Cache;\n\nimpl Cache {\n    fn get(&self) {}\n\n    fn put(&self) {}\n}\n";
    let report = Report::new(vec![file("src/lib.rs", Some(old), Some(new))]);
    let listed = outside(&check(&report, &[], &["keep"]));
    assert!(
        !listed
            .iter()
            .any(|o| o.contains("get") || o.contains("put")),
        "{listed:?}"
    );
    assert!(listed.iter().any(|o| o.contains("Cache")), "{listed:?}");
    // A changed (not added) container doesn't hide its members.
    let changed = check(&lib(), &[], &["extra"]);
    assert!(outside(&changed).contains(&"src/lib.rs Definition Token::refresh".to_string()));
}
