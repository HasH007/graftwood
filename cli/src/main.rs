//! `graftwood-diff`: compare two files structurally and line by line.

use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use graftwood_engine::{FileComparison, LineRange, Mode, Options, Report, Status, compare_files};

/// Exit status when `--exit-code` is given and the files differ.
const EXIT_CHANGES: u8 = 1;
/// Exit status for bad arguments, unreadable files and other errors.
const EXIT_ERROR: u8 = 2;

#[derive(Parser)]
#[command(
    name = "graftwood-diff",
    version,
    about = "Compare two files: a line diff plus a structural diff that understands syntax.",
    args_conflicts_with_subcommands = true,
    subcommand_negates_reqs = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// The old version of the file.
    #[arg(required = true)]
    old: Option<PathBuf>,

    /// The new version of the file.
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
}

#[derive(Subcommand)]
enum Command {
    /// Run the MCP server over stdio, for AI agents.
    Mcp,
    /// Print the JSON Schema of the `--json` output.
    Schema,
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
        Some(Command::Schema) => {
            io::stdout()
                .lock()
                .write_all(graftwood_engine::json_schema().as_bytes())?;
            return Ok(ExitCode::SUCCESS);
        }
        None => {}
    }

    let (old, new) = cli.old.zip(cli.new).expect("clap requires both paths");
    let options = Options {
        ignore_comments: cli.ignore_comments,
    };
    let report = compare_files(&old, &new, &options)?;

    let mut out = io::stdout().lock();
    if cli.json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(out)?;
    } else {
        print_text(&mut out, &report)?;
    }

    let changed = report.files.iter().any(|f| f.status != Status::Unchanged);
    Ok(if cli.exit_code && changed {
        ExitCode::from(EXIT_CHANGES)
    } else {
        ExitCode::SUCCESS
    })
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
    if !file.syntactic_changes {
        writeln!(out, "# No syntactic changes: formatting only.")?;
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
