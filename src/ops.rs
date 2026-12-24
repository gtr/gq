use std::env;
use std::fs;
use std::io::Write;
use std::iter::once;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::config;
use crate::git::{self, Change, Repo, Section};
use crate::worktrees;

pub type IndexEntry = (String, Option<(String, String)>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Undo {
    Soft(String),
    Mixed(String),
    Keep(String),
    Index(Vec<IndexEntry>),
    Patch(PathBuf),
    Switch(String),
    Created(String, String),
    Deleted(String, String),
    Removed(String, String, PathBuf),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub time: u64,
    pub label: String,
    pub undo: Undo,
}

fn log_path(repo: &Repo) -> PathBuf {
    repo.state_dir().join("oplog")
}

pub fn entries(repo: &Repo) -> Vec<Entry> {
    fs::read_to_string(log_path(repo))
        .unwrap_or_default()
        .lines()
        .filter_map(decode)
        .collect()
}

fn record(repo: &Repo, label: &str, undo: Undo) -> Result<()> {
    fs::create_dir_all(repo.state_dir())?;
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(repo))?;
    writeln!(
        f,
        "{}",
        encode(&Entry {
            time,
            label: label.into(),
            undo
        })
    )?;
    Ok(())
}

fn encode(e: &Entry) -> String {
    let (kind, payload) = match &e.undo {
        Undo::Soft(h) => ("soft", h.clone()),
        Undo::Mixed(h) => ("mixed", h.clone()),
        Undo::Keep(h) => ("keep", h.clone()),
        Undo::Patch(p) => ("patch", p.to_string_lossy().into_owned()),
        Undo::Switch(prev) => ("switch", prev.clone()),
        Undo::Created(prev, name) => ("created", format!("{prev}\x1f{name}")),
        Undo::Deleted(name, sha) => ("deleted", format!("{name}\x1f{sha}")),
        Undo::Removed(name, sha, path) => (
            "removed",
            format!("{name}\x1f{sha}\x1f{}", path.to_string_lossy()),
        ),
        Undo::Index(items) => (
            "index",
            items
                .iter()
                .map(|(path, entry)| match entry {
                    Some((mode, sha)) => format!("{path}\x1d{mode}\x1d{sha}"),
                    None => format!("{path}\x1d-\x1d-"),
                })
                .collect::<Vec<_>>()
                .join("\x1f"),
        ),
    };
    format!(
        "{}\t{}\t{}\t{}",
        e.time,
        e.label.replace('\t', " "),
        kind,
        payload
    )
}

fn decode(line: &str) -> Option<Entry> {
    let mut f = line.splitn(4, '\t');
    let time = f.next()?.parse().ok()?;
    let label = f.next()?.to_string();
    let kind = f.next()?;
    let payload = f.next().unwrap_or("");
    let undo = match kind {
        "soft" => Undo::Soft(payload.into()),
        "mixed" => Undo::Mixed(payload.into()),
        "keep" => Undo::Keep(payload.into()),
        "patch" => Undo::Patch(payload.into()),
        "switch" => Undo::Switch(payload.into()),
        "created" | "deleted" => {
            let (a, b) = payload.split_once('\x1f')?;
            if kind == "created" {
                Undo::Created(a.into(), b.into())
            } else {
                Undo::Deleted(a.into(), b.into())
            }
        }
        "removed" => {
            let mut p = payload.splitn(3, '\x1f');
            Undo::Removed(p.next()?.into(), p.next()?.into(), p.next()?.into())
        }
        "index" => Undo::Index(
            payload
                .split('\x1f')
                .filter(|s| !s.is_empty())
                .filter_map(|item| {
                    let mut p = item.split('\x1d');
                    let path = p.next()?.to_string();
                    let (mode, sha) = (p.next()?, p.next()?);
                    Some((
                        path,
                        (mode != "-").then(|| (mode.to_string(), sha.to_string())),
                    ))
                })
                .collect(),
        ),
        _ => return None,
    };
    Some(Entry { time, label, undo })
}

pub fn undo_last(repo: &Repo) -> Result<String> {
    undo_to(
        repo,
        entries(repo)
            .len()
            .checked_sub(1)
            .context("nothing to undo")?,
    )
}

pub fn undo_to(repo: &Repo, keep: usize) -> Result<String> {
    let mut all = entries(repo);
    if keep >= all.len() {
        bail!("nothing to undo");
    }
    let mut undone = Vec::new();
    while all.len() > keep {
        let e = all.last().cloned().context("nothing to undo")?;
        let result = apply(repo, &e.undo);
        if let Err(err) = result {
            rewrite_log(repo, &all)?;
            bail!("undo {} failed: {err}", e.label);
        }
        undone.push(e.label);
        all.pop();
    }
    rewrite_log(repo, &all)?;
    Ok(format!("undid {}", undone.join(", ")))
}

fn rewrite_log(repo: &Repo, all: &[Entry]) -> Result<()> {
    let body: String = all.iter().map(|e| encode(e) + "\n").collect();
    fs::write(log_path(repo), body)?;
    Ok(())
}

fn apply(repo: &Repo, undo: &Undo) -> Result<()> {
    if repo.rebase_in_progress() {
        bail!("a rebase is in progress");
    }
    match undo {
        Undo::Soft(h) if h.is_empty() => {
            repo.run(&["update-ref", "-d", "HEAD"])?;
        }
        Undo::Soft(h) => {
            repo.run(&["reset", "-q", "--soft", h])?;
        }
        Undo::Mixed(h) => {
            repo.run(&["reset", "-q", h])?;
            let _ = fs::remove_file(uncommitted_path(repo));
        }
        Undo::Keep(h) => {
            repo.run(&["reset", "-q", "--keep", h])?;
        }
        Undo::Patch(p) => {
            let path = p.to_string_lossy();
            repo.run(&["apply", "--binary", &path])?;
            let _ = fs::remove_file(p);
        }
        Undo::Switch(prev) => switch_to(repo, prev)?,
        Undo::Created(prev, name) => {
            switch_to(repo, prev)?;
            repo.run(&["branch", "-D", name])?;
        }
        Undo::Deleted(name, sha) => {
            repo.run(&["branch", name, sha])?;
        }
        Undo::Removed(name, sha, path) => {
            repo.run(&["branch", name, sha])?;
            let path = path.to_string_lossy();
            repo.run(&["worktree", "add", "-q", &path, name])?;
        }
        Undo::Index(items) => {
            let gone: Vec<&str> = items
                .iter()
                .filter(|(_, e)| e.is_none())
                .map(|(p, _)| p.as_str())
                .collect();
            if !gone.is_empty() {
                let mut args = vec!["update-index", "--force-remove", "--"];
                args.extend(gone);
                repo.run(&args)?;
            }
            let info: String = items
                .iter()
                .filter_map(|(p, e)| e.as_ref().map(|(m, s)| format!("{m} {s}\t{p}\n")))
                .collect();
            if !info.is_empty() {
                feed(repo, &["update-index", "--index-info"], &info)?;
            }
        }
    }
    Ok(())
}

fn feed(repo: &Repo, args: &[&str], input: &str) -> Result<()> {
    let mut child = repo
        .cmd(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .context("stdin")?
        .write_all(input.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "{}",
            git::last_line(&out.stderr).unwrap_or_else(|| "git failed".into())
        );
    }
    Ok(())
}

fn index_entries(repo: &Repo, paths: &[String]) -> Result<Vec<IndexEntry>> {
    let mut args = vec!["ls-files", "-s", "-z", "--"];
    args.extend(paths.iter().map(String::as_str));
    let raw = repo.run(&args)?;
    let known: Vec<(String, String, String)> = raw
        .split('\0')
        .filter_map(|rec| {
            let (meta, path) = rec.split_once('\t')?;
            let mut m = meta.split_whitespace();
            Some((
                path.to_string(),
                m.next()?.to_string(),
                m.next()?.to_string(),
            ))
        })
        .collect();
    Ok(paths
        .iter()
        .map(|p| {
            let hit = known
                .iter()
                .find(|(kp, _, _)| kp == p)
                .map(|(_, m, s)| (m.clone(), s.clone()));
            (p.clone(), hit)
        })
        .collect())
}

fn paths_of(repo: &Repo, c: &Change) -> Result<Vec<String>> {
    if c.section == Section::Untracked && c.path.ends_with('/') {
        let raw = repo.run(&["ls-files", "-o", "--exclude-standard", "-z", "--", &c.path])?;
        return Ok(raw
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect());
    }
    Ok(once(c.path.clone()).chain(c.orig.clone()).collect())
}

pub fn toggle_stage(repo: &Repo, c: &Change) -> Result<String> {
    let paths = paths_of(repo, c)?;
    let before = index_entries(repo, &paths)?;
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let (label, verb) = match c.section {
        Section::Staged => {
            let mut args = vec!["restore", "--staged", "--"];
            args.extend(&refs);
            repo.run(&args)?;
            ("unstage", "unstaged")
        }
        _ => {
            let mut args = vec!["add", "-A", "--"];
            args.extend(&refs);
            repo.run(&args)?;
            ("stage", "staged")
        }
    };
    record(repo, &format!("{label} {}", c.path), Undo::Index(before))?;
    Ok(format!("{verb} {}", c.path))
}

pub fn discard(repo: &Repo, c: &Change) -> Result<String> {
    if c.section != Section::Changed {
        bail!("only unstaged changes can be discarded");
    }
    let patch = repo.run_bytes(&["diff", "--no-ext-diff", "--binary", "--", &c.path])?;
    fs::create_dir_all(repo.state_dir())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let file = repo.state_dir().join(format!("discard-{stamp}.patch"));
    fs::write(&file, &patch)?;
    repo.run(&["restore", "--", &c.path])?;
    record(repo, &format!("discard {}", c.path), Undo::Patch(file))?;
    Ok(format!("discarded {}", c.path))
}

pub fn delete_untracked(repo: &Repo, c: &Change) -> Result<String> {
    let full = repo.root.join(&c.path);
    if full.is_dir() {
        fs::remove_dir_all(&full)?;
    } else {
        fs::remove_file(&full)?;
    }
    Ok(format!("deleted {}", c.path))
}

pub fn record_commit(repo: &Repo, before: Option<String>, label: &str) -> Result<bool> {
    let after = repo.head();
    if after == before {
        return Ok(false);
    }
    record(repo, label, Undo::Soft(before.unwrap_or_default()))?;
    Ok(true)
}

pub fn amend_head(repo: &Repo) -> Result<String> {
    let before = repo.head().context("no commit to amend")?;
    repo.run(&["commit", "-q", "--amend", "--no-edit"])?;
    record(repo, "amend HEAD", Undo::Soft(before))?;
    Ok("amended HEAD".into())
}

fn has_staged(repo: &Repo) -> bool {
    !repo.ok(&["diff", "--cached", "--quiet"])
}

fn parent(repo: &Repo, sha: &str) -> Option<String> {
    repo.run(&["rev-parse", "-q", "--verify", &format!("{sha}^")])
        .ok()
        .map(|s| s.trim().to_string())
}

fn check_linear(repo: &Repo, base: Option<&str>) -> Result<()> {
    let range = base
        .map(|b| format!("{b}..HEAD"))
        .unwrap_or_else(|| "HEAD".into());
    let merges = repo.run(&["rev-list", "--merges", &range])?;
    if !merges.trim().is_empty() {
        bail!("history above it has merge commits; not rewriting");
    }
    Ok(())
}

fn rebase(repo: &Repo, base: Option<&str>, extra: &[&str], sequence_editor: &str) -> Result<()> {
    let mut args = vec!["rebase", "-i", "--autostash", "--empty=keep"];
    args.extend(extra);
    match base {
        Some(b) => args.push(b),
        None => args.push("--root"),
    }
    let mut cmd = repo.cmd(&args);
    cmd.env("GIT_SEQUENCE_EDITOR", sequence_editor)
        .env("GIT_EDITOR", "true");
    let result = git::output(cmd, &args);
    if result.is_err() && repo.rebase_in_progress() {
        let _ = repo.run(&["rebase", "--abort"]);
    }
    result.map(|_| ()).context("conflict, nothing changed")
}

pub fn amend_into(repo: &Repo, sha: &str) -> Result<String> {
    if !has_staged(repo) {
        bail!("nothing staged");
    }
    let before = repo.head().context("no commits")?;
    let base = parent(repo, sha);
    check_linear(repo, base.as_deref())?;
    repo.run(&["commit", "-q", "--no-verify", &format!("--fixup={sha}")])?;
    if let Err(e) = rebase(repo, base.as_deref(), &["--autosquash"], "true") {
        repo.run(&["reset", "-q", "--soft", &before])?;
        return Err(e);
    }
    let short = &sha[..sha.len().min(7)];
    record(repo, &format!("amend into {short}"), Undo::Soft(before))?;
    Ok(format!("amended into {short}"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Reword(PathBuf),
    Older,
    Newer,
    Squash,
    Drop,
}

pub fn todo(commits: &[String], target: &str, edit: &Edit) -> Result<Vec<String>> {
    let mut lines: Vec<(String, String)> =
        commits.iter().map(|c| ("pick".into(), c.clone())).collect();
    let i = commits
        .iter()
        .position(|c| c == target)
        .context("commit not in range")?;
    let mut extra = None;
    match edit {
        Edit::Reword(file) => {
            let path = file.to_string_lossy().replace('\'', r"'\''");
            extra = Some(format!(
                "exec git commit -q --amend --allow-empty --no-verify -F '{path}'"
            ));
        }
        Edit::Older => {
            if i == 0 {
                bail!("already the oldest");
            }
            lines.swap(i, i - 1);
        }
        Edit::Newer => {
            if i + 1 >= lines.len() {
                bail!("already the newest");
            }
            lines.swap(i, i + 1);
        }
        Edit::Squash => {
            if i == 0 {
                bail!("no commit below to squash into");
            }
            lines[i].0 = "fixup".into();
        }
        Edit::Drop => {
            lines.remove(i);
        }
    }
    let mut out: Vec<String> = lines.iter().map(|(v, c)| format!("{v} {c}")).collect();
    if let Some(x) = extra {
        out.insert(i + 1, x);
    }
    if out.is_empty() {
        out.push("noop".into());
    }
    Ok(out)
}

pub fn rewrite(repo: &Repo, sha: &str, edit: Edit) -> Result<String> {
    let before = repo.head().context("no commits")?;
    let lowest = match edit {
        Edit::Older | Edit::Squash => parent(repo, sha).context("no commit below")?,
        _ => sha.to_string(),
    };
    let base = parent(repo, &lowest);
    check_linear(repo, base.as_deref())?;
    let range = base
        .as_ref()
        .map(|b| format!("{b}..HEAD"))
        .unwrap_or_else(|| "HEAD".into());
    let commits: Vec<String> = repo
        .run(&["rev-list", "--reverse", &range])?
        .lines()
        .map(str::to_string)
        .collect();
    let lines = todo(&commits, sha, &edit)?;
    fs::create_dir_all(repo.state_dir())?;
    let file = repo.state_dir().join("todo");
    fs::write(&file, lines.join("\n") + "\n")?;
    let editor = format!("cp '{}'", file.to_string_lossy().replace('\'', r"'\''"));
    rebase(repo, base.as_deref(), &[], &editor)?;
    let short = &sha[..sha.len().min(7)];
    let label = match edit {
        Edit::Reword(_) => "reword",
        Edit::Older => "move down",
        Edit::Newer => "move up",
        Edit::Squash => "squash",
        Edit::Drop => "drop",
    };
    record(repo, &format!("{label} {short}"), Undo::Keep(before))?;
    Ok(format!("{label} {short}"))
}

fn where_am_i(repo: &Repo) -> Result<String> {
    let name = repo
        .run(&["rev-parse", "--abbrev-ref", "HEAD"])?
        .trim()
        .to_string();
    if name == "HEAD" {
        return repo.head().context("no commits");
    }
    Ok(name)
}

fn switch_to(repo: &Repo, target: &str) -> Result<()> {
    let is_branch = repo.ok(&[
        "show-ref",
        "--verify",
        "--quiet",
        &format!("refs/heads/{target}"),
    ]);
    if is_branch {
        repo.run(&["switch", "-q", target])?;
    } else {
        repo.run(&["switch", "-q", "--detach", target])?;
    }
    Ok(())
}

pub fn switch_branch(repo: &Repo, name: &str) -> Result<String> {
    let prev = where_am_i(repo)?;
    switch_to(repo, name)?;
    record(repo, &format!("switch to {name}"), Undo::Switch(prev))?;
    Ok(format!("on {name}"))
}

pub fn create_branch(repo: &Repo, name: &str) -> Result<String> {
    let prev = where_am_i(repo)?;
    repo.run(&["switch", "-q", "-c", name])?;
    record(
        repo,
        &format!("new branch {name}"),
        Undo::Created(prev, name.into()),
    )?;
    Ok(format!("on new branch {name}"))
}

pub fn remove(
    repo: &Repo,
    branch: Option<&str>,
    worktree: Option<&Path>,
    pr_merged: bool,
) -> Result<String> {
    let Some(name) = branch else {
        let path = worktree.context("nothing to remove")?;
        remove_worktree(repo, path)?;
        return Ok(format!("removed {}", worktrees::tilde(path)));
    };
    let Some(path) = worktree else {
        return delete_branch(repo, name);
    };
    let sha = repo
        .run(&["rev-parse", &format!("refs/heads/{name}")])?
        .trim()
        .to_string();
    if !pr_merged && !safe_to_drop(repo, name) {
        bail!("{name} has unmerged, unpushed commits; not deleting");
    }
    remove_worktree(repo, path)?;
    repo.run(&["branch", "-D", name])?;
    record(
        repo,
        &format!("delete {name} + worktree"),
        Undo::Removed(name.into(), sha, path.to_path_buf()),
    )?;
    Ok(format!("deleted {name} and its worktree (u restores both)"))
}

fn remove_worktree(repo: &Repo, path: &Path) -> Result<()> {
    if path.exists() {
        repo.run(&["worktree", "remove", "--force", &path.to_string_lossy()])?;
    } else {
        repo.run(&["worktree", "prune"])?;
    }
    Ok(())
}

fn fully_pushed(repo: &Repo, name: &str) -> bool {
    let upstream = format!("{name}@{{upstream}}");
    repo.ok(&["rev-parse", "-q", "--verify", &upstream])
        && repo
            .run(&["rev-list", &format!("{upstream}..{name}")])
            .is_ok_and(|s| s.trim().is_empty())
}

fn safe_to_drop(repo: &Repo, name: &str) -> bool {
    let merged = [
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
        "refs/heads/main",
    ]
    .iter()
    .any(|base| repo.ok(&["merge-base", "--is-ancestor", name, base]));
    merged || fully_pushed(repo, name)
}

pub fn delete_branch(repo: &Repo, name: &str) -> Result<String> {
    let sha = repo
        .run(&["rev-parse", &format!("refs/heads/{name}")])?
        .trim()
        .to_string();
    if !repo.ok(&["branch", "-d", name]) {
        if !fully_pushed(repo, name) {
            bail!("{name} has unmerged, unpushed commits; not deleting");
        }
        repo.run(&["branch", "-D", name])?;
    }
    record(
        repo,
        &format!("delete {name}"),
        Undo::Deleted(name.into(), sha),
    )?;
    Ok(format!("deleted {name} (u restores it)"))
}

pub fn new_worktree(repo: &Repo, branch: &str) -> Result<String> {
    if branch.starts_with('-') || !repo.ok(&["check-ref-format", &format!("refs/heads/{branch}")]) {
        bail!("invalid branch name");
    }
    let roots = repo.run(&["worktree", "list", "--porcelain", "-z"])?;
    let main = roots
        .split('\0')
        .next()
        .and_then(|row| row.strip_prefix("worktree "))
        .map(Path::new)
        .context("missing main worktree")?;
    let path = config::worktree_path(repo, main, branch)?;
    let dest = path.to_str().context("invalid worktree path")?;
    if path.exists() {
        bail!("already exists: {dest}");
    }

    let has_ref = |name: &str| repo.ok(&["show-ref", "--verify", "--quiet", name]);
    if has_ref(&format!("refs/heads/{branch}")) {
        repo.run(&["worktree", "add", dest, branch])?;
    } else {
        // A missing remote branch is expected for a new local topic.
        let remote = format!("refs/remotes/origin/{branch}");
        if repo.ok(&["remote", "get-url", "origin"]) {
            let spec = format!("refs/heads/{branch}:{remote}");
            let _ = remote_cmd(repo, &["fetch", "origin", &spec]).output();
        }
        if has_ref(&remote) {
            repo.run(&["worktree", "add", "--track", "-b", branch, dest, &remote])?;
        } else {
            repo.run(&["worktree", "add", "-b", branch, dest, "HEAD"])?;
        }
    }
    if path.join(".gitmodules").is_file() {
        let args = ["-C", dest, "submodule", "update", "--init", "--recursive"];
        if git::output(remote_cmd(repo, &args), &args).is_err() {
            return Ok(format!(
                "worktree ready for {branch}, submodule init incomplete"
            ));
        }
    }
    Ok(format!("worktree ready for {branch}"))
}

fn default_branch(repo: &Repo) -> String {
    repo.run(&["rev-parse", "--abbrev-ref", "-q", "origin/HEAD"])
        .ok()
        .and_then(|s| s.trim().strip_prefix("origin/").map(str::to_string))
        .filter(|s| !s.is_empty() && s != "HEAD")
        .unwrap_or_else(|| {
            if repo.ok(&["rev-parse", "-q", "--verify", "refs/remotes/origin/master"]) {
                "master".into()
            } else {
                "main".into()
            }
        })
}

fn uncommitted_path(repo: &Repo) -> PathBuf {
    repo.state_dir().join("uncommitted")
}

pub fn uncommit(repo: &Repo, sha: &str) -> Result<String> {
    let head = repo.head().context("no commits")?;
    if head != sha {
        bail!("only the newest commit can be uncommitted");
    }
    if repo.rebase_in_progress() {
        bail!("a rebase is in progress");
    }
    let parent = repo
        .run(&["rev-parse", "-q", "--verify", "HEAD^"])
        .map(|s| s.trim().to_string())
        .map_err(|_| anyhow::anyhow!("the first commit can't be uncommitted"))?;
    if repo.ok(&["merge-base", "--is-ancestor", "HEAD", "@{upstream}"]) {
        bail!("already pushed; not uncommitting");
    }
    let added = repo.run(&[
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        "--diff-filter=A",
        &parent,
        &head,
    ])?;
    repo.run(&["reset", "-q", &parent])?;
    let added: Vec<&str> = added.split('\0').filter(|p| !p.is_empty()).collect();
    if !added.is_empty() {
        let mut args = vec!["add", "-N", "--"];
        args.extend(&added);
        repo.run(&args)?;
    }
    fs::create_dir_all(repo.state_dir())?;
    fs::write(uncommitted_path(repo), &head)?;
    let short = &head[..head.len().min(7)];
    record(
        repo,
        &format!("uncommit {short}"),
        Undo::Mixed(head.clone()),
    )?;
    Ok(format!(
        "uncommitted {short}; its message is kept for the next commit"
    ))
}

pub fn reuse_message(repo: &Repo) -> Option<String> {
    let sha = fs::read_to_string(uncommitted_path(repo)).ok()?;
    let sha = sha.trim();
    let parent = repo
        .run(&["rev-parse", "-q", "--verify", &format!("{sha}^")])
        .ok()?;
    (repo.head().as_deref() == Some(parent.trim())).then(|| sha.to_string())
}

pub fn forget_message(repo: &Repo) {
    let _ = fs::remove_file(uncommitted_path(repo));
}

fn remote_cmd(repo: &Repo, args: &[&str]) -> Command {
    let mut cmd = repo.cmd(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    if env::var_os("GIT_SSH_COMMAND").is_none() {
        cmd.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    cmd
}

pub fn push(repo: &Repo) -> Result<String> {
    let branch = repo
        .run(&["symbolic-ref", "--short", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|b| !b.is_empty())
        .context("detached HEAD; nothing to push")?;
    let upstream = repo
        .run(&["rev-parse", "--abbrev-ref", "-q", "@{upstream}"])
        .ok()
        .map(|s| s.trim().to_string());
    let args: Vec<&str> = match &upstream {
        Some(_) => vec!["push", "-q"],
        None => vec!["push", "-q", "-u", "origin", &branch],
    };
    git::output(remote_cmd(repo, &args), &args).context("push rejected")?;
    let target = upstream.unwrap_or_else(|| format!("origin/{branch}"));
    Ok(format!("pushed {branch} → {target}"))
}

pub fn rebase_worktrees(repo: &Repo) -> Result<String> {
    let main = default_branch(repo);
    if !repo.ok(&["rev-parse", "-q", "--verify", &format!("refs/heads/{main}")]) {
        bail!("no local {main} to rebase onto");
    }
    let trees = worktrees::parse(&repo.run(&["worktree", "list", "--porcelain"])?);
    let (mut done, mut current, mut skipped) = (Vec::new(), 0, Vec::new());
    for (path, branch) in trees {
        if branch == main || branch.starts_with("detached ") || !path.exists() {
            continue;
        }
        let name = worktrees::tilde(&path);
        let Ok(wt) = Repo::discover(&path) else {
            skipped.push(format!("{name} (unreadable)"));
            continue;
        };
        match rebase_one(&wt, &main) {
            Ok(true) => done.push(branch),
            Ok(false) => current += 1,
            Err(e) => skipped.push(format!("{branch} ({e})")),
        }
    }
    let mut parts = Vec::new();
    if !done.is_empty() {
        parts.push(format!("rebased {}", done.join(", ")));
    }
    if current > 0 {
        parts.push(format!("{current} already on {main}"));
    }
    if !skipped.is_empty() {
        parts.push(format!("skipped {}", skipped.join(", ")));
    }
    if parts.is_empty() {
        return Ok("no other worktrees".into());
    }
    Ok(parts.join(" · "))
}

fn rebase_one(wt: &Repo, main: &str) -> Result<bool> {
    if wt.rebase_in_progress() {
        bail!("rebase in progress");
    }
    if wt.ok(&["merge-base", "--is-ancestor", main, "HEAD"]) {
        return Ok(false);
    }
    let dirty = wt.run(&["status", "--porcelain", "--untracked-files=no"])?;
    if !dirty.trim().is_empty() {
        bail!("uncommitted changes");
    }
    if !wt
        .run(&["rev-list", "--merges", &format!("{main}..HEAD")])?
        .trim()
        .is_empty()
    {
        bail!("has merge commits");
    }
    let before = wt.head().context("no commits")?;
    if git::output(wt.cmd(&["rebase", "-q", main]), &["rebase"]).is_err() {
        if wt.rebase_in_progress() {
            let _ = wt.run(&["rebase", "--abort"]);
        }
        bail!("conflict");
    }
    record(wt, &format!("rebase onto {main}"), Undo::Keep(before))?;
    Ok(true)
}

pub fn pull_main(repo: &Repo) -> Result<String> {
    let main = default_branch(repo);
    let local = format!("refs/heads/{main}");
    let remote = format!("refs/remotes/origin/{main}");
    repo.run(&["fetch", "-q", "origin", &main])?;
    let before = repo
        .run(&["rev-parse", "-q", "--verify", &local])
        .ok()
        .map(|s| s.trim().to_string());
    let current = repo
        .run(&["symbolic-ref", "-q", "HEAD"])
        .unwrap_or_default();
    let elsewhere = worktrees::parse(&repo.run(&["worktree", "list", "--porcelain"])?)
        .into_iter()
        .find(|(_, b)| *b == main)
        .map(|(p, _)| p);
    if current.trim() == local {
        repo.run(&["merge", "-q", "--ff-only", &remote])?;
        if let Some(b) = &before
            && repo.head().as_ref() != Some(b)
        {
            record(repo, &format!("pull {main}"), Undo::Keep(b.clone()))?;
        }
    } else if let Some(path) = elsewhere {
        let args = ["merge", "-q", "--ff-only", remote.as_str()];
        let mut cmd = Command::new("git");
        cmd.arg("-C").arg(&path).args(args).stdin(Stdio::null());
        git::output(cmd, &args)
            .with_context(|| format!("{main} in {}", worktrees::tilde(&path)))?;
    } else if before.is_none() {
        repo.run(&["branch", "-q", &main, &remote])?;
    } else if repo.ok(&["merge-base", "--is-ancestor", &local, &remote]) {
        repo.run(&["update-ref", &local, &remote])?;
    } else {
        bail!("{main} has commits origin doesn't; not touching it");
    }
    let new = match &before {
        Some(b) => repo
            .run(&["rev-list", "--count", &format!("{b}..{local}")])?
            .trim()
            .parse()
            .unwrap_or(0),
        None => 0,
    };
    Ok(match new {
        0 => format!("{main} already up to date"),
        1 => format!("{main} +1 commit"),
        n => format!("{main} +{n} commits"),
    })
}

pub fn fetch(repo: &Repo) -> Result<String> {
    repo.run(&["fetch", "-q", "--all", "--prune"])?;
    Ok("fetched".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_round_trip() {
        let cases = [
            Undo::Soft("abc".into()),
            Undo::Soft(String::new()),
            Undo::Keep("def".into()),
            Undo::Patch("/tmp/x.patch".into()),
            Undo::Switch("main".into()),
            Undo::Created("main".into(), "topic/x".into()),
            Undo::Deleted("topic/y".into(), "abc".into()),
            Undo::Index(vec![
                ("a b.rs".into(), Some(("100644".into(), "f00".into()))),
                ("new.rs".into(), None),
            ]),
        ];
        for undo in cases {
            let e = Entry {
                time: 7,
                label: "stage x".into(),
                undo,
            };
            assert_eq!(decode(&encode(&e)), Some(e));
        }
    }

    fn shas(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("c{i}")).collect()
    }

    #[test]
    fn todo_moves_and_folds() {
        let c = shas(3);
        assert_eq!(
            todo(&c, "c1", &Edit::Older).unwrap(),
            ["pick c1", "pick c0", "pick c2"]
        );
        assert_eq!(
            todo(&c, "c1", &Edit::Newer).unwrap(),
            ["pick c0", "pick c2", "pick c1"]
        );
        assert_eq!(
            todo(&c, "c2", &Edit::Squash).unwrap(),
            ["pick c0", "pick c1", "fixup c2"]
        );
        assert_eq!(todo(&c, "c0", &Edit::Drop).unwrap(), ["pick c1", "pick c2"]);
        assert_eq!(todo(&shas(1), "c0", &Edit::Drop).unwrap(), ["noop"]);
        assert!(todo(&c, "c0", &Edit::Older).is_err());
        assert!(todo(&c, "c2", &Edit::Newer).is_err());
    }

    #[test]
    fn todo_reword_runs_after_its_pick() {
        let t = todo(&shas(2), "c0", &Edit::Reword("/g/msg".into())).unwrap();
        assert_eq!(t[0], "pick c0");
        assert!(t[1].starts_with("exec git commit -q --amend") && t[1].ends_with("-F '/g/msg'"));
        assert_eq!(t[2], "pick c1");
    }
}
