# AGENTS.md

Graftwood is an agent-first code diff tool: a structural diff engine
built on a thin fork of difftastic, shipped as the `graftwood-diff` CLI
and its MCP server (`graftwood-diff mcp`). A desktop app comes later.

## Commands

```bash
cargo test --workspace                 # everything, including snapshots
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt
cargo insta review                     # accept or reject changed snapshots (needs cargo-insta)
cargo run -p graftwood-cli -- a.rs b.rs --json
```

A change is done when CI's checks pass locally: fmt, clippy with
`-D warnings`, and `cargo test --workspace`.

## Layout

| Crate | Role |
| --- | --- |
| `engine` (`graftwood-engine`) | All diff logic and the JSON schema. Plain Rust, no UI or I/O framework |
| `cli` (`graftwood-cli`, binary `graftwood-diff`) | Argument parsing and output only |
| `mcp` (`graftwood-mcp`) | The MCP server, run by `graftwood-diff mcp`: JSON-RPC over stdio, spoken directly (no SDK), and one function per tool in `tools.rs` |

Keep the engine the single home for behaviour: the CLI, the MCP server
and the app each call it the same way. This keeps an Electron fallback
for the app cheap.

## The engine's contract

- Its public API speaks only its own types. `graftwood-difft` types stay
  inside the engine (`structural.rs` converts them), so upgrading the
  fork never ripples outward.
- Results serialize to a versioned JSON schema. Adding a field is
  compatible; removing, renaming or changing a field's meaning bumps
  `SCHEMA_VERSION`.
  `schema/report.schema.json`, `schema/folder-report.schema.json`,
  `schema/scope-report.schema.json` and `schema/apply-result.schema.json`
  are generated from the types (the engine's `schema` feature); after
  changing a result type, regenerate them with
  `UPDATE_SCHEMA=1 cargo test -p graftwood-cli schema_file_is_current`.
- Output is reproducible: the same input gives the same bytes on every
  platform. Paths use `/`; collections are sorted.
- Each result carries two views: `line_hunks` for Standard mode (a
  classic line diff, stable content-based IDs, copyable either way with
  `apply_hunk`) and `structural` for Dev mode and agents.
- `functions.rs` finds definitions with its own tree-sitter pass, using
  the grammar `graftwood_difft::api::grammar` returns, so the fork's
  algorithm stays untouched. Supporting a language means adding its
  node kinds to `recognise` and a test.
- `apply.rs` writes files, the one module that does. It checks every
  edit before writing any, writes each file through a temporary
  sibling and a rename, and backs up what Git can't restore. Tests
  that apply edits build their fixture as its own Git repository:
  under `target/`, a plain folder would find this repository and put
  backups in it.
- Read git data with the `gix` library, in process (`git.rs`). The tool
  must work with no `git` installed; tests may run `git` to build
  fixtures. `gix` is held at 0.87, the newest release that builds on
  the workspace's `rust-version`.

## Snapshot tests

`engine/tests/sample_files.rs` snapshots the result for every pair in
difftastic's `sample_files/`. These are the safety net for fork drift:
a changed snapshot after a fork upgrade is a behaviour change to
explain, not noise to accept. Review each one before accepting it.

## The difftastic fork

The engine depends on `graftwood-difft`, a package inside the fork repo
(`HasH007/difftastic`, branch `graftwood`), pinned by tag in the root
`Cargo.toml`. The package builds difftastic's own `src/` as a library
and exposes `api.rs`. Its README covers the layout and the rebase
procedure.

Rules for the fork:

1. Add files; leave upstream files exactly as they are. Reformatting,
   renaming or moving upstream code turns every upstream release into
   merge conflicts.
2. Build features on difftastic's results (the change map, token
   positions, `content_id`), in Graftwood's crates, rather than inside
   its algorithm.
3. New languages go upstream, not into `tree_sitter_parser.rs`.
4. Generic fixes go upstream under difftastic's `AI_POLICY.md`: code the
   author understands, AI use disclosed, and issue and PR discussion
   written by a human. Draft that text for the owner to review and post.
5. The fork rebases onto each upstream release tag; it never merges.
   `git log <tag>..graftwood` then stays an exact list of Graftwood's
   changes.

Upgrading the pinned tag:

1. In the fork, rebase and run `graftwood-difft/drift-check.sh OLD NEW`;
   port any change it shows into `api.rs` or `build.rs`. Tag `NEW-gw.1`.
2. Here, bump the tag in `Cargo.toml`, then copy the versions of
   difftastic's dependencies from the fork's `graftwood-difft/Cargo.lock`
   into this `Cargo.lock`. Cargo ignores a git dependency's lockfile, and
   some newer grammar and tree-sitter versions break difftastic (for
   example tree-sitter 0.26.11 with tree-sitter-solidity).
3. Run the tests and review every changed snapshot.

## Gotchas

- **Windows symlinks.** difftastic stores a few `vendored_parsers/`
  paths as git symlinks, which Windows checks out as plain files. The
  fork's `build.rs` works around them (see its README), so builds need
  no symlink support.
- **CRLF.** With `core.autocrlf`, sample files check out with CRLF on
  Windows. The snapshot test converts them back to the committed LF.
- **Slow debug builds.** difftastic is slow unoptimised, so the
  workspace optimises dependencies in dev builds. Keep that setting.

## Policies

- License: new code is MIT OR Apache-2.0. Keep difftastic's MIT notice
  in `NOTICE`.
- Open core: paid features live in a separate private repository. This
  repository holds only open-source code.
- Telemetry: none. Crash reports, when added, are opt-in local files.
- Releases go to GitHub Releases only: push a tag like `v0.1.0`
  (`v0.1.0-alpha.1` makes a pre-release). Crates.io, Homebrew and winget
  come later, by the owner's decision.
