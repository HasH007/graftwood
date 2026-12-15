//! Changes in a Git repository, read in process with gix: no `git`
//! install is needed.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use gix::bstr::{BStr, BString, ByteSlice};

use crate::{Input, Options, Report, compare};

/// Which changes to compare.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitChanges {
    /// The working tree against `HEAD`: every change not yet committed,
    /// staged or not, plus untracked files that aren't ignored. What
    /// `git diff HEAD` shows, with untracked files.
    Uncommitted,
    /// The working tree against the index: what `git diff` shows, plus
    /// untracked files that aren't ignored.
    Unstaged,
    /// The index against `HEAD`: what `git diff --staged` shows.
    Staged,
    /// A branch's changes since it forked from `base`: what
    /// `git diff base...head` shows. Both are branch names or any
    /// revision; `head` is `None` for the checked-out branch, `HEAD`.
    /// The branch needn't be checked out.
    Branch { base: String, head: Option<String> },
}

/// Compares the changes in the repository that contains `path`.
///
/// Each changed file becomes one [`crate::FileComparison`], with paths
/// relative to the repository root, sorted. See [`git_changed_files`]
/// for which files count as changed.
pub fn compare_git(path: &Path, changes: &GitChanges, options: &Options) -> io::Result<Report> {
    let files = git_changed_files(path, changes)?
        .iter()
        .map(|file| {
            let path = Path::new(&file.path);
            compare(
                Input {
                    path,
                    content: file.old.as_deref(),
                },
                Input {
                    path,
                    content: file.new.as_deref(),
                },
                options,
            )
        })
        .collect();
    Ok(Report::new(files))
}

/// A changed file's two versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitFile {
    /// Relative to the repository root, with `/` separators.
    pub path: String,
    /// The content before; `None` where the file didn't exist.
    pub old: Option<Vec<u8>>,
    /// The content after; `None` where the file is deleted.
    pub new: Option<Vec<u8>>,
}

/// The files that changed in the repository that contains `path`, with
/// both versions, sorted by path.
///
/// Working-tree files are read as Git would store them (line-ending and
/// other filters applied), so an unchanged file never shows as changed.
/// Submodules and conflicted files are left out.
pub fn git_changed_files(path: &Path, changes: &GitChanges) -> io::Result<Vec<GitFile>> {
    let repo = gix::discover(path).map_err(other)?;
    let versions = match changes {
        GitChanges::Uncommitted => uncommitted(&repo)?,
        GitChanges::Unstaged => unstaged(&repo)?,
        GitChanges::Staged => {
            let head = head_tree_entries(&repo)?;
            let index = repo.index_or_empty().map_err(other)?;
            changed(&repo, &head, &entries(&index))?
        }
        GitChanges::Branch { base, head } => {
            let head = match head {
                Some(head) => commit_id(&repo, head)?,
                None => repo.head_id().map_err(other)?.detach(),
            };
            let base_id = commit_id(&repo, base)?;
            let fork = repo.merge_base(base_id, head).map_err(other)?.detach();
            changed(
                &repo,
                &commit_entries(&repo, fork)?,
                &commit_entries(&repo, head)?,
            )?
        }
    };
    Ok(versions
        .into_iter()
        .map(|(path, (old, new))| GitFile { path, old, new })
        .collect())
}

/// The commit a revision names. Peeled: an annotated tag names a tag
/// object, not a commit.
fn commit_id(repo: &gix::Repository, rev: &str) -> io::Result<gix::ObjectId> {
    Ok(repo
        .rev_parse_single(rev)
        .map_err(|e| io::Error::new(io::ErrorKind::NotFound, format!("{rev}: {e}")))?
        .object()
        .map_err(other)?
        .peel_to_commit()
        .map_err(|e| other(format!("{rev} isn't a commit: {e}")))?
        .id)
}

/// Where a repository is and what is checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRepository {
    /// The working tree's root folder.
    pub root: PathBuf,
    /// The checked-out branch's short name, such as `main`; `None` when
    /// `HEAD` is detached.
    pub branch: Option<String>,
    /// The branch to compare a feature branch with by default: `main`,
    /// or else `master`, if one exists locally.
    pub default_base: Option<String>,
    /// Every local branch's short name, sorted.
    pub branches: Vec<String>,
}

/// Finds the repository that contains `path`.
pub fn git_repository(path: &Path) -> io::Result<GitRepository> {
    let repo = gix::discover(path).map_err(other)?;
    let root = repo
        .workdir()
        .ok_or_else(|| other("a bare repository has no working tree"))?;
    let branch = repo
        .head_name()
        .map_err(other)?
        .map(|name| name.shorten().to_string());
    let mut default_base = None;
    for candidate in ["main", "master"] {
        let full = format!("refs/heads/{candidate}");
        if repo
            .try_find_reference(full.as_str())
            .map_err(other)?
            .is_some()
        {
            default_base = Some(candidate.to_owned());
            break;
        }
    }
    let mut branches = Vec::new();
    for reference in repo
        .references()
        .map_err(other)?
        .local_branches()
        .map_err(other)?
    {
        branches.push(reference.map_err(other)?.name().shorten().to_string());
    }
    branches.sort();
    Ok(GitRepository {
        root: std::path::absolute(root)?,
        branch,
        default_base,
        branches,
    })
}

/// A file's two versions by repository-relative path; `None` where it
/// doesn't exist.
type Versions = BTreeMap<String, (Option<Vec<u8>>, Option<Vec<u8>>)>;

/// An index's or tree's files: path to blob id. Submodules and conflict
/// stages are skipped.
type Entries = BTreeMap<BString, gix::ObjectId>;

fn entries(state: &gix::index::State) -> Entries {
    state
        .entries()
        .iter()
        .filter(|e| e.stage() == gix::index::entry::Stage::Unconflicted && !e.mode.is_submodule())
        .map(|e| (e.path(state).to_owned(), e.id))
        .collect()
}

fn commit_entries(repo: &gix::Repository, commit: gix::ObjectId) -> io::Result<Entries> {
    let tree = repo
        .find_commit(commit)
        .map_err(other)?
        .tree_id()
        .map_err(other)?;
    let index = repo.index_from_tree(&tree).map_err(other)?;
    Ok(entries(&index))
}

/// `HEAD`'s files, or none on a branch with no commits yet.
fn head_tree_entries(repo: &gix::Repository) -> io::Result<Entries> {
    match repo.head_id() {
        Ok(id) => commit_entries(repo, id.detach()),
        Err(_) if repo.head().map_err(other)?.is_unborn() => Ok(Entries::new()),
        Err(e) => Err(other(e)),
    }
}

/// Files whose blob differs between two sets of entries.
fn changed(repo: &gix::Repository, old: &Entries, new: &Entries) -> io::Result<Versions> {
    let paths: BTreeSet<&BString> = old.keys().chain(new.keys()).collect();
    let mut out = Versions::new();
    for path in paths {
        let (a, b) = (old.get(path), new.get(path));
        if a == b {
            continue;
        }
        out.insert(
            path.to_str_lossy().into_owned(),
            (blob(repo, a)?, blob(repo, b)?),
        );
    }
    Ok(out)
}

fn blob(repo: &gix::Repository, id: Option<&gix::ObjectId>) -> io::Result<Option<Vec<u8>>> {
    id.map(|id| Ok(repo.find_blob(*id).map_err(other)?.detach().data))
        .transpose()
}

/// `HEAD` against the working tree: the paths staged or unstaged
/// changes touch, with `HEAD`'s version and the working tree's.
fn uncommitted(repo: &gix::Repository) -> io::Result<Versions> {
    let head = head_tree_entries(repo)?;
    let index = repo.index_or_empty().map_err(other)?;
    let staged = changed(repo, &head, &entries(&index))?;
    let unstaged = unstaged(repo)?;
    let paths: BTreeSet<&String> = staged.keys().chain(unstaged.keys()).collect();
    let mut out = Versions::new();
    for path in paths {
        // The working tree's version: from the unstaged changes if it has
        // any, otherwise it matches the index.
        let new = match (unstaged.get(path), staged.get(path)) {
            (Some((_, worktree)), _) => worktree.clone(),
            (None, Some((_, index))) => index.clone(),
            (None, None) => unreachable!("path came from one of the two"),
        };
        let old = blob(repo, head.get(&BString::from(path.as_str())))?;
        // Staged, then undone in the working tree: no change.
        if old != new {
            out.insert(path.clone(), (old, new));
        }
    }
    Ok(out)
}

/// Index against working tree. gix's status finds the candidates
/// quickly, using the index's file stats; each is then read and compared
/// after Git's filters, so only real content changes remain.
fn unstaged(repo: &gix::Repository) -> io::Result<Versions> {
    let workdir: PathBuf = repo
        .workdir()
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "a bare repository has no working tree",
            )
        })?
        .to_owned();

    let mut candidates = BTreeSet::new();
    let status = repo
        .status(gix::progress::Discard)
        .map_err(other)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_rewrites(None)
        .into_index_worktree_iter(Vec::<BString>::new())
        .map_err(other)?;
    for item in status {
        let item = item.map_err(other)?;
        use gix::status::index_worktree::iter::Summary;
        match item.summary() {
            None | Some(Summary::Conflict) => {}
            Some(_) => {
                candidates.insert(item.rela_path().to_owned());
            }
        }
    }

    let index = repo.index_or_empty().map_err(other)?;
    let (mut pipeline, _) = repo.filter_pipeline(None).map_err(other)?;
    let mut out = Versions::new();
    for rel in candidates {
        let old = match index.entry_by_path(rel.as_bstr()) {
            Some(e) if e.mode.is_submodule() => continue,
            Some(e) => Some(repo.find_blob(e.id).map_err(other)?.detach().data),
            None => None,
        };
        let new = worktree_file(&mut pipeline, &index, &workdir, rel.as_bstr())?;
        if old != new {
            out.insert(rel.to_str_lossy().into_owned(), (old, new));
        }
    }
    Ok(out)
}

/// For each of `files`, whether it is committed and unchanged since, so
/// Git can restore it; and the root of the repository holding `root`
/// (an ancestor of `root` as given), if there is one. Outside a
/// repository no file counts as committed.
pub(crate) fn committed_unchanged(
    root: &Path,
    files: &[PathBuf],
) -> io::Result<(Option<PathBuf>, Vec<bool>)> {
    let none = || Ok((None, vec![false; files.len()]));
    let Ok(repo) = gix::discover(root) else {
        return none();
    };
    let Some(workdir) = repo.workdir() else {
        return none();
    };
    // Compare real paths: Git may report the folder in another form than
    // the caller's (a Windows short name, a symlinked temp folder).
    let real = |p: &Path| std::fs::canonicalize(p).or_else(|_| std::path::absolute(p));
    let real_workdir = real(workdir)?;
    let Ok(depth) = real(root)?
        .strip_prefix(&real_workdir)
        .map(|rel| rel.components().count())
    else {
        return none();
    };
    let mut repo_root = std::path::absolute(root)?;
    for _ in 0..depth {
        repo_root.pop();
    }
    let head = head_tree_entries(&repo)?;
    let index = repo.index_or_empty().map_err(other)?;
    let (mut pipeline, _) = repo.filter_pipeline(None).map_err(other)?;
    let mut out = Vec::with_capacity(files.len());
    for file in files {
        let Ok(rel) = real(file)?.strip_prefix(&real_workdir).map(Path::to_owned) else {
            out.push(false);
            continue;
        };
        let rel = gix::path::to_unix_separators_on_windows(gix::path::into_bstr(rel)).into_owned();
        let committed = blob(&repo, head.get(&rel))?;
        let current = worktree_file(&mut pipeline, &index, &real_workdir, rel.as_bstr())?;
        out.push(committed.is_some() && committed == current);
    }
    Ok((Some(repo_root), out))
}

/// A working-tree file as Git would store it; `None` if it's gone or
/// isn't a file.
fn worktree_file(
    pipeline: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    workdir: &Path,
    rel: &BStr,
) -> io::Result<Option<Vec<u8>>> {
    let rel_path = gix::path::from_bstr(rel);
    let full = workdir.join(&rel_path);
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if meta.file_type().is_symlink() {
        let target = std::fs::read_link(&full)?;
        return Ok(Some(gix::path::into_bstr(target).into_owned().into()));
    }
    if !meta.is_file() {
        return Ok(None);
    }
    let file = std::fs::File::open(&full)?;
    let mut data = Vec::new();
    match pipeline
        .convert_to_git(file, &rel_path, index)
        .map_err(other)?
    {
        gix::filter::plumbing::pipeline::convert::ToGitOutcome::Unchanged(mut r) => {
            r.read_to_end(&mut data)?;
        }
        gix::filter::plumbing::pipeline::convert::ToGitOutcome::Process(mut r) => {
            r.read_to_end(&mut data)?;
        }
        gix::filter::plumbing::pipeline::convert::ToGitOutcome::Buffer(buf) => {
            data.extend_from_slice(buf)
        }
    }
    Ok(Some(data))
}

fn other(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}
