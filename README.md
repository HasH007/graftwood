# Graftwood

`graftwood-diff` compares two files twice over: a classic line diff you
can apply hunk by hunk, and a structural diff that understands syntax,
built on [difftastic](https://github.com/Wilfred/difftastic). Both come
out as versioned JSON for agents and tools.

Early development: the CLI compares two files, two folders, or the
changes in a Git repository, and `graftwood-diff mcp` offers the same
to AI agents.

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/HasH007/graftwood/main/install/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/HasH007/graftwood/main/install/install.ps1 | iex
```

Builds are for x64 and ARM64 on each OS. They are not code-signed yet.
Set `GRAFTWOOD_VERSION` to install a specific release.

## Use

```sh
graftwood-diff old.rs new.rs           # unified diff, with hunk IDs
graftwood-diff old.rs new.rs --json    # the full result as JSON
graftwood-diff old.rs new.rs --exit-code   # exit 1 when the files differ
graftwood-diff old/ new/               # which files differ: M, A or D per line
graftwood-diff old/ new/ --all         # include hidden and .gitignored files
graftwood-diff git                     # unstaged changes (`git diff`), untracked files included
graftwood-diff git --staged            # what `git diff --staged` shows
graftwood-diff git --head              # staged and unstaged together: `git diff HEAD`
graftwood-diff git --base main         # this branch since it forked from main
graftwood-diff git --base main --branch agent/x   # another branch, not checked out
graftwood-diff check --files 'src/auth/**' --definitions refresh_token
                                       # changes outside what a task allowed; exit 1 if any
graftwood-diff apply edits.json        # apply edits an agent wrote; --dry-run to preview
```

`graftwood-diff check` lists each uncommitted change outside the files
and definitions you allow: a definition that isn't allowed, a change
outside any definition (imports, top-level code), or a whole file. A
name allows qualified forms (`refresh_token` allows
`Token::refresh_token`), a container allows what's inside it, and
`src/auth/token.rs#refresh_token` limits a name to some files.
Formatting-only changes are ignored. `--staged` and `--base` (with
`--branch` for a branch that isn't checked out) check
other changes; `--json` prints a report whose schema is
[`schema/scope-report.schema.json`](schema/scope-report.schema.json).

`graftwood-diff apply` takes a JSON list of edits, from a file or `-`
for standard input:

```json
[{ "path": "src/auth/token.rs", "definition": "Token::refresh",
   "find": "let ttl = 60;", "replace": "let ttl = 300;" }]
```

`find` must occur exactly once in the definition (by qualified name or
the end of one), or in the file when `definition` is left out. Edits
apply in order and all or none; a result with new syntax errors is
refused unless `--allow-syntax-errors` is given. Git is the undo: a
file Git can't restore (untracked, or with uncommitted changes) is
first copied to `.graftwood/backups/` at the repository root, which
ignores itself and is pruned after seven days. The output is each
file's diff; `--json` follows
[`schema/apply-result.schema.json`](schema/apply-result.schema.json).

`graftwood-diff git` reads the repository itself, so it needs no `git`
install. Its output, text or `--json`, is the same as for two files,
one entry per changed file with paths relative to the repository root.

The JSON holds, for each file:

- `status`, `language` and `mode` (`structural`, `text`,
  `text_fallback` or `binary`);
- `fallback_regions`: in a `structural` diff, the parts too large to
  diff as syntax, which were diffed line by line instead (left out
  when there are none);
- `syntactic_changes`: false when only formatting changed;
- `change_kind`: `logic`, `comments` (only comments changed),
  `formatting` (only layout), `unchanged`, or `unclassified` for a file
  that wasn't parsed (plain text, binary). Text output marks
  comment-only and formatting-only files;
- `line_hunks`: the line diff, each hunk with a stable `id`;
- `functions`: each function, method, class or similar definition
  that was added, removed, renamed, moved, or had its signature or
  body changed, with its line range on each side. Rust, Python, Go,
  Java, C#, JavaScript and TypeScript, plus keys in JSON and YAML
  (named by path, such as `scripts.build`); `null` for other
  languages;
- `structural`: difftastic's changed tokens and aligned hunks.

`schema_version` changes whenever a field is removed or changes meaning.

The full JSON Schema (draft 7) is in
[`schema/report.schema.json`](schema/report.schema.json); `graftwood-diff schema`
prints the same. Generate types for your language from it.

For two folders, `--json` lists every file and folder on either side
with its status, size and modified time; files are compared byte for
byte, not diffed. Its schema is
[`schema/folder-report.schema.json`](schema/folder-report.schema.json)
(`graftwood-diff schema --folders`).

## Agents (MCP)

`graftwood-diff mcp` runs an MCP server over stdio. Register it with
your agent; for Claude Code:

```sh
claude mcp add graftwood -- graftwood-diff mcp
```

Its tools:

- `git_changes`: a repository's changes, file by file. By default
  everything uncommitted (the working tree against HEAD, untracked
  files included); also `unstaged`, `staged`, or `branch` with a `base`
  (plus `branch` to review one that isn't checked out). For a large change,
  `hunks: false` gives an overview (files and changed definitions) and
  `paths` fetches only the files named.
- `check_scope`: the same check as `graftwood-diff check`; worth
  running before an agent reports a task done.
- `compare_files`: two files.
- `compare_folders`: which files differ between two folders.
- `apply_edits`: the same edits as `graftwood-diff apply`. The one
  tool that writes; the others only read.

Results are the same JSON as `--json`, minus each file's token-level
`structural` diff unless `include_structural` is set: agents work from
the line hunks and the changed definitions.

## License

MIT OR Apache-2.0, at your option. Includes difftastic (MIT); see
`NOTICE`.
