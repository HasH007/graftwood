//! `graftwood-diff`: compare two files structurally and line by line,
//! list the files that differ between two folders, or compare the
//! changes in a Git repository, check them against a task's scope, or
//! apply edits an agent wrote.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use graftwood_engine::{
    ChangeKind, Edit, EditOptions, EditResult, FileComparison, FolderOptions, FolderReport,
    GitChanges, LineRange, Mode, Options, Report, Scope, ScopeReason, ScopeReport, Status,
    apply_edits, check_scope, compare_files, compare_folders, compare_git,
};

/// Exit status when `--exit-code` is given and the files differ.
const EXIT_CHANGES: u8 = 1;
/// Exit status for bad arguments, unreadable files and other errors.
const EXIT_ERROR: u8 = 2;

#[derive(Parser)]
#[command(
    name = "graftwood-diff",
    version,
    about = "Compare two files: a line diff plus a structural diff that understands syntax.\nGiven two folders, list the files that differ.\nFor the changes in a Git repository, run `graftwood-diff git`.",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// The old version of the file, or the old folder.
    #[arg(required = true)]
    old: Option<PathBuf>,

    /// The new version of the file, or the new folder.
    #[arg(required = true)]
    new: Option<PathBuf>,

    /// Print the result as versioned JSON (see `schema_version`).
    #[arg(long)]
    json: bool,

    /// Exit with status 1 when the files differ, like `diff`.
    #[arg(long)]
    exit_code: bool,

    /// Treat comment changes as unchanged in the structural result.
    #[arg(long)]
    ignore_comments: bool,

    /// With folders: include hidden files and files a .gitignore excludes.
    #[arg(long)]
    all: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Run the MCP server over stdio, for AI agents.
    Mcp,
    /// Print the JSON Schema of the `--json` output.
    Schema {
        /// The schema of the output for two folders instead.
        #[arg(long, group = "output")]
        folders: bool,
        /// The schema of `check --json` instead.
        #[arg(long, group = "output")]
        scope: bool,
        /// The schema of `apply --json` instead.
        #[arg(long, group = "output")]
        apply: bool,
    },
    /// Apply edits: each names a file, optionally a definition in it,
    /// the exact text to replace there (which must occur once) and its
    /// replacement. Every edit applies or none does. Files Git can't
    /// restore are first copied to `.graftwood/backups/`.
    ///
    /// The edits are JSON, a list or `{"edits": [...]}`, of
    /// `{"path", "definition"?, "find", "replace"}`.
    Apply {
        /// The JSON file of edits; `-` reads standard input.
        #[arg(default_value = "-")]
        edits: PathBuf,

        /// The folder edit paths are relative to.
        #[arg(long, default_value = ".")]
        root: PathBuf,

        /// Check the edits and show the result without writing.
        #[arg(long)]
        dry_run: bool,

        /// Write even if the result has syntax errors the original
        /// didn't have.
        #[arg(long)]
        allow_syntax_errors: bool,

        /// Print the result as versioned JSON.
        #[arg(long)]
        json: bool,
    },
    /// Check that a repository's changes stay within what a task
    /// allowed: some files, some definitions. Lists every change outside
    /// them and exits with status 1 if there is any. Formatting-only
    /// changes are ignored.
    Check {
        /// A folder inside the repository.
        #[arg(default_value = ".")]
        path: PathBuf,

        /// Files that may change: a glob such as `src/auth/**`, or a
        /// folder. Repeat for more.
        #[arg(
            long = "files",
            value_name = "GLOB",
            required_unless_present = "definitions"
        )]
        files: Vec<String>,

        /// Definitions that may change: `refresh_token`,
        /// `Token::refresh_token`, a container such as `Token`, or
        /// `src/auth/token.rs#refresh_token`. Repeat for more.
        #[arg(long = "definitions", value_name = "NAME")]
        definitions: Vec<String>,

        /// Check the staged changes only. By default every uncommitted
        /// change is checked: the working tree against HEAD.
        #[arg(long, conflicts_with = "base")]
        staged: bool,

        /// Check this branch's changes since it forked from BASE.
        #[arg(long, value_name = "BASE")]
        base: Option<String>,

        /// With --base: check BRANCH's changes instead of the checked-out
        /// branch's. It needn't be checked out.
        #[arg(long, value_name = "BRANCH", requires = "base")]
        branch: Option<String>,

        /// Print the result as versioned JSON.
        #[arg(long)]
        json: bool,

        /// Ignore comment-only changes too, like formatting.
        #[arg(long)]
        ignore_comments: bool,
    },
    /// Compare the changes in a Git repository: by default the
    /// unstaged ones (`git diff` plus untracked files). No `git` install
    /// is needed.
    Git {
        /// A folder inside the repository.
        #[arg(default_value = ".")]
        path: PathBuf,

        /// The staged changes instead: the index against HEAD.
        #[arg(long, conflicts_with_all = ["base", "head"])]
        staged: bool,

        /// All uncommitted changes, staged or not: the working tree
        /// against HEAD (`git diff HEAD`).
        #[arg(long, conflicts_with = "base")]
        head: bool,

        /// This branch's changes since it forked from BASE, a branch or
        /// any revision (`git diff BASE...HEAD`).
        #[arg(long, value_name = "BASE")]
        base: Option<String>,

        /// With --base: BRANCH's changes instead of the checked-out
        /// branch's (`git diff BASE...BRANCH`). It needn't be checked out.
        #[arg(long, value_name = "BRANCH", requires = "base")]
        branch: Option<String>,

        /// Print the result as versioned JSON (see `schema_version`).
        #[arg(long)]
        json: bool,

        /// Exit with status 1 when there are changes, like `diff`.
        #[arg(long)]
        exit_code: bool,

        /// Treat comment changes as unchanged in the structural result.
        #[arg(long)]
        ignore_comments: bool,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("graftwood-diff: {e:#}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    match cli.command {
        Some(Command::Mcp) => {
            graftwood_mcp::run().map_err(anyhow::Error::msg)?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Command::Schema {
            folders,
            scope,
            apply,
        }) => {
            let schema = if folders {
                graftwood_engine::folder_json_schema()
            } else if scope {
                graftwood_engine::scope_json_schema()
            } else if apply {
                graftwood_engine::apply_json_schema()
            } else {
                graftwood_engine::json_schema()
            };
            io::stdout().lock().write_all(schema.as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        Some(Command::Git {
            path,
            staged,
            head,
            base,
            branch,
            json,
            exit_code,
            ignore_comments,
        }) => {
            let changes = match (base, staged, head) {
                (Some(base), _, _) => GitChanges::Branch { base, head: branch },
                (None, true, _) => GitChanges::Staged,
                (None, false, true) => GitChanges::Uncommitted,
                (None, false, false) => GitChanges::Unstaged,
            };
            let options = Options { ignore_comments };
            let report = compare_git(&path, &changes, &options)?;
            return print_report(&report, json, exit_code);
        }
        Some(Command::Check {
            path,
            files,
            definitions,
            staged,
            base,
            branch,
            json,
            ignore_comments,
        }) => {
            let changes = match (base, staged) {
                (Some(base), _) => GitChanges::Branch { base, head: branch },
                (None, true) => GitChanges::Staged,
                (None, false) => GitChanges::Uncommitted,
            };
            let report = compare_git(&path, &changes, &Options { ignore_comments })?;
            let result = check_scope(&report, &Scope { files, definitions })?;
            let mut out = io::stdout().lock();
            if json {
                serde_json::to_writer_pretty(&mut out, &result)?;
                writeln!(out)?;
            } else {
                print_scope(&mut out, &result)?;
            }
            return Ok(if result.in_scope {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(EXIT_CHANGES)
            });
        }
        Some(Command::Apply {
            edits,
            root,
            dry_run,
            allow_syntax_errors,
            json,
        }) => {
            let edits = read_edits(&edits)?;
            let options = EditOptions {
                dry_run,
                allow_syntax_errors,
            };
            let result = apply_edits(&root, &edits, &options)?;
            let mut out = io::stdout().lock();
            if json {
                serde_json::to_writer_pretty(&mut out, &result)?;
                writeln!(out)?;
            } else {
                print_applied(&mut out, &result)?;
            }
            return Ok(ExitCode::SUCCESS);
        }
        None => {}
    }

    let (old, new) = cli.old.zip(cli.new).expect("clap requires both paths");
    match (old.is_dir(), new.is_dir()) {
        (true, true) => return run_folders(&old, &new, cli.json, cli.exit_code, cli.all),
        (true, false) | (false, true) => {
            anyhow::bail!("compare two files or two folders, not one of each")
        }
        (false, false) => {}
    }
    let options = Options {
        ignore_comments: cli.ignore_comments,
    };
    let report = compare_files(&old, &new, &options)?;
    print_report(&report, cli.json, cli.exit_code)
}

fn print_report(report: &Report, json: bool, exit_code: bool) -> anyhow::Result<ExitCode> {
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, report)?;
        writeln!(out)?;
    } else {
        print_text(&mut out, report)?;
    }

    let changed = report.files.iter().any(|f| f.status != Status::Unchanged);
    Ok(if exit_code && changed {
        ExitCode::from(EXIT_CHANGES)
    } else {
        ExitCode::SUCCESS
    })
}

fn run_folders(
    old: &Path,
    new: &Path,
    json: bool,
    exit_code: bool,
    all: bool,
) -> anyhow::Result<ExitCode> {
    let options = FolderOptions {
        include_ignored: all,
    };
    let report = compare_folders(old, new, &options)?;

    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(out)?;
    } else {
        print_folders(&mut out, &report)?;
    }

    let changed = report.entries.iter().any(|e| e.status != Status::Unchanged);
    Ok(if exit_code && changed {
        ExitCode::from(EXIT_CHANGES)
    } else {
        ExitCode::SUCCESS
    })
}

/// One line per file that differs, marked like `git status --short`:
/// `M` modified, `A` added, `D` deleted. Folders are left out; their
/// files are listed.
fn print_folders(out: &mut impl Write, report: &FolderReport) -> io::Result<()> {
    use graftwood_engine::EntryKind;
    for entry in &report.entries {
        let is_folder = |info: &Option<graftwood_engine::EntryInfo>| {
            info.as_ref().is_some_and(|i| i.kind == EntryKind::Folder)
        };
        let mark = match entry.status {
            Status::Unchanged => continue,
            Status::Modified if is_folder(&entry.old) && is_folder(&entry.new) => continue,
            Status::Added if is_folder(&entry.new) => continue,
            Status::Removed if is_folder(&entry.old) => continue,
            Status::Modified => 'M',
            Status::Added => 'A',
            Status::Removed => 'D',
        };
        writeln!(out, "{mark} {}", entry.path)?;
    }
    Ok(())
}

/// Edits as JSON from a file or `-` for standard input: a list, or an
/// object whose `edits` is one (the MCP tool's shape).
fn read_edits(path: &Path) -> anyhow::Result<Vec<Edit>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Edits {
        List(Vec<Edit>),
        Object { edits: Vec<Edit> },
    }
    let text = if path == Path::new("-") {
        let mut text = String::new();
        io::stdin().read_to_string(&mut text)?;
        text
    } else {
        std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?
    };
    let edits = serde_json::from_str(&text).map_err(|e| {
        anyhow::anyhow!(
            "the edits must be JSON: a list of {{\"path\", \"definition\"?, \"find\", \"replace\"}} ({e})"
        )
    })?;
    Ok(match edits {
        Edits::List(edits) | Edits::Object { edits } => edits,
    })
}

/// A line per file (its edits, and where the original was backed up),
/// then the file's diff.
fn print_applied(out: &mut impl Write, result: &EditResult) -> io::Result<()> {
    let verb = if result.dry_run {
        "Would apply"
    } else {
        "Applied"
    };
    for file in &result.files {
        let edits = if file.edits == 1 { "edit" } else { "edits" };
        write!(out, "{verb} {} {edits} to {}", file.edits, file.path)?;
        match &file.backup {
            Some(backup) => writeln!(out, " (original backed up to {backup})")?,
            None => writeln!(out)?,
        }
        print_file(out, &file.comparison)?;
    }
    Ok(())
}

/// "In scope.", or one line per change outside it:
/// `src/auth/token.rs:12-20  validate_token (signature changed)`.
fn print_scope(out: &mut impl Write, result: &ScopeReport) -> io::Result<()> {
    if result.in_scope {
        return writeln!(out, "In scope.");
    }
    let n = result.outside.len();
    writeln!(
        out,
        "{n} {} outside the scope:",
        if n == 1 { "change" } else { "changes" }
    )?;
    for o in &result.outside {
        let lines = o
            .new_lines
            .or(o.old_lines)
            .map(|l| {
                if l.start == l.end {
                    format!(":{}", l.start)
                } else {
                    format!(":{}-{}", l.start, l.end)
                }
            })
            .unwrap_or_default();
        let what = match o.reason {
            ScopeReason::Definition => {
                let changes: Vec<String> = o
                    .changes
                    .iter()
                    .map(|c| format!("{c:?}"))
                    .map(|c| words(&c))
                    .collect();
                format!(
                    "{} ({})",
                    o.definition.as_deref().unwrap_or("?"),
                    changes.join(", ")
                )
            }
            ScopeReason::OutsideDefinitions => "outside any definition".to_owned(),
            ScopeReason::File => "the whole file".to_owned(),
        };
        writeln!(out, "  {}{lines}  {what}", o.path)?;
    }
    Ok(())
}

/// `SignatureChanged` as "signature changed".
fn words(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// A unified diff with no context lines, which `patch` accepts. Each
/// hunk header carries the hunk's ID.
fn print_text(out: &mut impl Write, report: &Report) -> io::Result<()> {
    for file in &report.files {
        print_file(out, file)?;
    }
    Ok(())
}

fn print_file(out: &mut impl Write, file: &FileComparison) -> io::Result<()> {
    let old = file.old_path.as_deref().unwrap_or("/dev/null");
    let new = file.new_path.as_deref().unwrap_or("/dev/null");

    match (file.status, file.mode) {
        (Status::Unchanged, _) => return Ok(()),
        (_, Mode::Binary) => return writeln!(out, "Binary files {old} and {new} differ"),
        _ => {}
    }
    if file.line_hunks.is_empty() {
        return writeln!(out, "Files {old} and {new} differ, but not as UTF-8 text");
    }

    writeln!(out, "--- {old}")?;
    writeln!(out, "+++ {new}")?;
    match file.change_kind {
        ChangeKind::Formatting => writeln!(out, "# Formatting only: no syntactic changes.")?,
        ChangeKind::Comments => writeln!(out, "# Comments only.")?,
        _ => {}
    }
    for hunk in &file.line_hunks {
        writeln!(
            out,
            "@@ -{} +{} @@ {}",
            unified_range(hunk.old),
            unified_range(hunk.new),
            hunk.id
        )?;
        for line in &hunk.old_lines {
            writeln!(out, "-{line}")?;
        }
        for line in &hunk.new_lines {
            writeln!(out, "+{line}")?;
        }
    }
    Ok(())
}

/// Unified diff numbers an empty range by the line before it.
fn unified_range(range: LineRange) -> String {
    let start = if range.count == 0 {
        range.start - 1
    } else {
        range.start
    };
    format!("{start},{}", range.count)
}
