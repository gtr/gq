use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

#[derive(Clone, Debug)]
pub struct Repo {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
}

impl Repo {
    pub fn discover(dir: &Path) -> Result<Repo> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-dir",
                "--git-common-dir",
            ])
            .output()
            .context("running git")?;
        if !out.status.success() {
            bail!("not in a git repository");
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut lines = text.lines();
        let mut next = || {
            lines
                .next()
                .map(PathBuf::from)
                .context("unexpected rev-parse output")
        };
        Ok(Repo {
            root: next()?,
            git_dir: next()?,
            common_dir: next()?,
        })
    }

    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.arg("-C").arg(&self.root).args(args);
        c.env("GIT_OPTIONAL_LOCKS", "0");
        c.stdin(Stdio::null());
        c
    }

    pub fn run(&self, args: &[&str]) -> Result<String> {
        let out = self.run_bytes(args)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    pub fn run_bytes(&self, args: &[&str]) -> Result<Vec<u8>> {
        output(self.cmd(args), args)
    }

    pub fn ok(&self, args: &[&str]) -> bool {
        self.cmd(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    pub fn state_dir(&self) -> PathBuf {
        self.git_dir.join("gq")
    }

    pub fn name(&self) -> String {
        let dir = if self.common_dir.ends_with(".git") {
            self.common_dir.parent().unwrap_or(&self.common_dir)
        } else {
            &self.common_dir
        };
        dir.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    pub fn head(&self) -> Option<String> {
        self.run(&["rev-parse", "-q", "--verify", "HEAD"])
            .ok()
            .map(|s| s.trim().to_string())
    }

    pub fn rebase_in_progress(&self) -> bool {
        self.git_dir.join("rebase-merge").exists() || self.git_dir.join("rebase-apply").exists()
    }
}

pub fn output(mut cmd: Command, args: &[&str]) -> Result<Vec<u8>> {
    let out = cmd
        .output()
        .with_context(|| format!("running git {}", args.join(" ")))?;
    if !out.status.success() {
        bail!(
            "{}",
            last_line(&out.stderr).unwrap_or_else(|| format!("git {} failed", args[0]))
        );
    }
    Ok(out.stdout)
}

pub fn last_line(bytes: &[u8]) -> Option<String> {
    String::from_utf8_lossy(bytes)
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty() && !l.starts_with("hint:"))
        .map(str::to_string)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Conflict,
    Staged,
    Changed,
    Untracked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub section: Section,
    pub code: char,
    pub path: String,
    pub orig: Option<String>,
    pub add: Option<u32>,
    pub del: Option<u32>,
}

pub fn status(repo: &Repo) -> Result<Vec<Change>> {
    let raw = repo.run(&["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
    let mut changes = parse_status(&raw);
    let unstaged = parse_numstat(&repo.run(&["diff", "--numstat", "-z", "--no-renames"])?);
    let staged =
        parse_numstat(&repo.run(&["diff", "--cached", "--numstat", "-z", "--no-renames"])?);
    for c in &mut changes {
        let stats = match c.section {
            Section::Staged => &staged,
            Section::Changed => &unstaged,
            _ => continue,
        };
        if let Some((_, a, d)) = stats.iter().find(|(p, _, _)| *p == c.path) {
            c.add = *a;
            c.del = *d;
        }
    }
    Ok(changes)
}

pub fn parse_status(raw: &str) -> Vec<Change> {
    let mut out = Vec::new();
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let mut xy = f.chars();
        let (x, y) = (xy.next().unwrap_or(' '), xy.next().unwrap_or(' '));
        let path = f[3..].to_string();
        let orig = if matches!(x, 'R' | 'C') {
            fields.next().map(str::to_string)
        } else {
            None
        };
        let change = |section, code, orig| Change {
            section,
            code,
            path: path.clone(),
            orig,
            add: None,
            del: None,
        };
        let unmerged = x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D');
        if unmerged {
            out.push(change(Section::Conflict, 'U', None));
        } else if x == '?' {
            out.push(change(Section::Untracked, '?', None));
        } else {
            if x != ' ' {
                out.push(change(Section::Staged, x, orig));
            }
            if y != ' ' {
                out.push(change(Section::Changed, y, None));
            }
        }
    }
    let rank = |s: Section| match s {
        Section::Conflict => 0,
        Section::Staged => 1,
        Section::Changed => 2,
        Section::Untracked => 3,
    };
    out.sort_by(|a, b| {
        rank(a.section)
            .cmp(&rank(b.section))
            .then(a.path.cmp(&b.path))
    });
    out
}

pub type Numstat = (String, Option<u32>, Option<u32>);

pub fn parse_numstat(raw: &str) -> Vec<Numstat> {
    raw.split('\0')
        .filter_map(|rec| {
            let mut parts = rec.trim_start_matches('\n').splitn(3, '\t');
            let add = parts.next()?.parse().ok();
            let del = parts.next()?.parse().ok();
            let path = parts.next()?;
            (!path.is_empty()).then(|| (path.to_string(), add, del))
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub sha: String,
    pub short: String,
    pub time: i64,
    pub author: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub reach: Reach,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach {
    Remote,
    Local,
    #[default]
    Branch,
}

const LOG_LIMIT: &str = "-n400";

pub fn log(repo: &Repo) -> Result<Vec<Commit>> {
    if repo.head().is_none() {
        return Ok(Vec::new());
    }
    let raw = repo.run(&[
        "log",
        LOG_LIMIT,
        "--no-color",
        "--format=%x1e%H%x1f%h%x1f%ct%x1f%an%x1f%P%x1f%s",
        "HEAD",
    ])?;
    let mut commits = parse_log(&raw);
    let unreached = |r: &str| -> Option<HashSet<String>> {
        let out = repo
            .run(&["rev-list", "HEAD", &format!("^{r}"), "--"])
            .ok()?;
        Some(out.lines().map(str::to_string).collect())
    };
    let closest = |names: &[&str]| -> Option<(String, HashSet<String>)> {
        let mut seen = HashSet::new();
        names
            .iter()
            .filter(|n| seen.insert(**n))
            .filter(|n| !n.is_empty() && **n != "origin/HEAD")
            .filter_map(|n| Some((n.to_string(), unreached(n)?)))
            .min_by_key(|(_, set)| set.len())
    };
    let origin_head = repo
        .run(&["rev-parse", "--abbrev-ref", "-q", "origin/HEAD"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let remote = closest(&[origin_head.as_str(), "origin/main", "origin/master"]);
    let local = match remote.as_ref().and_then(|(n, _)| n.strip_prefix("origin/")) {
        Some(name) => unreached(name).map(|set| (name.to_string(), set)),
        None => closest(&["main", "master"]),
    };
    let on = |set: &Option<(String, HashSet<String>)>, sha: &str| {
        set.as_ref().is_some_and(|(_, s)| !s.contains(sha))
    };
    for c in &mut commits {
        c.reach = if on(&remote, &c.sha) {
            Reach::Remote
        } else if on(&local, &c.sha) {
            Reach::Local
        } else {
            Reach::Branch
        };
    }
    Ok(commits)
}

pub fn parse_log(raw: &str) -> Vec<Commit> {
    raw.split('\x1e')
        .filter_map(|rec| {
            let head = rec.trim_end_matches('\n');
            let mut f = head.split('\x1f');
            let sha = f.next()?.to_string();
            if sha.is_empty() {
                return None;
            }
            let short = f.next()?.to_string();
            let time = f.next()?.parse().unwrap_or(0);
            let author = f.next()?.to_string();
            let parents = f.next()?.split_whitespace().map(str::to_string).collect();
            let subject = f.next().unwrap_or("").to_string();
            Some(Commit {
                sha,
                short,
                time,
                author,
                parents,
                subject,
                reach: Reach::default(),
            })
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub head: Option<String>,
    pub branch: String,
    pub base: Option<Base>,
    pub upstream: Option<(String, u32, u32)>,
    pub fetched: Option<SystemTime>,
}

#[derive(Clone, Debug)]
pub struct Base {
    pub name: String,
    pub sha: String,
    pub ahead: u32,
    pub behind: u32,
}

pub fn info(repo: &Repo) -> Info {
    let head = repo.head();
    let branch = match repo.run(&["symbolic-ref", "--short", "-q", "HEAD"]) {
        Ok(b) if !b.trim().is_empty() => b.trim().to_string(),
        _ => head
            .as_deref()
            .map(|h| format!("detached {}", &h[..h.len().min(7)]))
            .unwrap_or_else(|| "no commits".into()),
    };
    let base = head.as_ref().and_then(|_| base(repo, &branch));
    let upstream = repo
        .run(&["rev-parse", "--abbrev-ref", "@{upstream}"])
        .ok()
        .and_then(|name| {
            let (behind, ahead) = counts(repo, "@{upstream}...HEAD")?;
            Some((name.trim().to_string(), ahead, behind))
        });
    let fetched = fs::metadata(repo.common_dir.join("FETCH_HEAD"))
        .and_then(|m| m.modified())
        .ok();
    Info {
        head,
        branch,
        base,
        upstream,
        fetched,
    }
}

fn base(repo: &Repo, branch: &str) -> Option<Base> {
    let origin_head = repo
        .run(&["rev-parse", "--abbrev-ref", "-q", "origin/HEAD"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "origin/HEAD");
    let mut names: Vec<String> = origin_head.into_iter().collect();
    for c in ["origin/main", "origin/master", "main", "master"] {
        if !names.iter().any(|n| n == c) {
            names.push(c.into());
        }
    }
    names
        .into_iter()
        .filter(|c| c != branch)
        .filter_map(|name| {
            let (behind, ahead) = counts(repo, &format!("{name}...HEAD"))?;
            Some((name, ahead, behind))
        })
        .min_by_key(|(_, ahead, _)| *ahead)
        .and_then(|(name, ahead, behind)| {
            let sha = repo
                .run(&["merge-base", "HEAD", &name])
                .ok()?
                .trim()
                .to_string();
            let short = name.strip_prefix("origin/").unwrap_or(&name).to_string();
            Some(Base {
                name: short,
                sha,
                ahead,
                behind,
            })
        })
}

fn counts(repo: &Repo, range: &str) -> Option<(u32, u32)> {
    let out = repo
        .run(&["rev-list", "--left-right", "--count", range, "--"])
        .ok()?;
    let mut it = out.split_whitespace().map(|n| n.parse().ok());
    Some((it.next()??, it.next()??))
}

pub fn commit_files(repo: &Repo, sha: &str) -> Result<Vec<Numstat>> {
    let raw = repo.run(&[
        "diff-tree",
        "-r",
        "--root",
        "--no-commit-id",
        "--numstat",
        "-z",
        "--no-renames",
        sha,
    ])?;
    Ok(parse_numstat(&raw))
}

pub fn message(repo: &Repo, sha: &str) -> Result<String> {
    repo.run(&["log", "-1", "--format=%B", sha])
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    Unstaged(String),
    Index(String),
    Untracked(String),
    AllWorking,
    Commit(String),
    CommitFile(String, String),
    Message(String),
    Tree(String),
    Branch(String),
    Pr(u32, bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Difft,
    External,
    Unified,
}

impl Mode {
    fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Unified => &["--no-ext-diff", "--color=always"],
            Self::Difft | Self::External => &["--ext-diff"],
        }
    }

    fn command(self, repo: &Repo, args: &[&str], width: u16) -> Command {
        let mut cmd = repo.cmd(args);
        if self == Self::Difft {
            cmd.env("GIT_EXTERNAL_DIFF", "difft")
                .env("DFT_COLOR", "always")
                .env("DFT_WIDTH", width.max(20).to_string());
        }
        cmd
    }
}

const PREVIEW_MAX_BYTES: usize = 2 << 20;

pub fn diff(
    repo: &Repo,
    target: &Target,
    mode: Mode,
    width: u16,
    stale: &(dyn Fn() -> bool + Sync),
) -> Result<Vec<u8>> {
    if let Target::Untracked(path) = target {
        return untracked(repo, path, mode, width);
    }
    if let (Target::Commit(sha), Mode::Difft) = (target, mode)
        && let Some(out) = commit_difft_parallel(repo, sha, width, stale)?
    {
        return Ok(out);
    }
    let fmt = mode.flags();
    let mut args: Vec<&str> = Vec::new();
    match target {
        Target::Unstaged(p) => args.extend(["diff"].iter().chain(fmt).chain(&["--", p.as_str()])),
        Target::Index(p) => args.extend(
            ["diff", "--cached"]
                .iter()
                .chain(fmt)
                .chain(&["--", p.as_str()]),
        ),
        Target::AllWorking => args.extend(["diff", "HEAD"].iter().chain(fmt)),
        Target::Commit(sha) => args.extend(
            ["show", "--format="]
                .iter()
                .chain(fmt)
                .chain(&[sha.as_str()]),
        ),
        Target::CommitFile(sha, p) => {
            args.extend(["show", "--format="].iter().chain(fmt).chain(&[
                sha.as_str(),
                "--",
                p.as_str(),
            ]))
        }
        Target::Untracked(_)
        | Target::Message(_)
        | Target::Tree(_)
        | Target::Branch(_)
        | Target::Pr(..) => return Ok(Vec::new()),
    }
    let cmd = mode.command(repo, &args, width);
    let mut out = output(cmd, &args)?;
    out.truncate(PREVIEW_MAX_BYTES);
    Ok(out)
}

fn commit_difft_parallel(
    repo: &Repo,
    sha: &str,
    width: u16,
    stale: &(dyn Fn() -> bool + Sync),
) -> Result<Option<Vec<u8>>> {
    let raw = repo.run(&["show", "--format=", "--name-status", "-z", "-M", sha])?;
    let mut fields = raw.split('\0').filter(|f| !f.is_empty());
    let mut files: Vec<Vec<&str>> = Vec::new();
    while let Some(status) = fields.next() {
        let n = if status.starts_with(['R', 'C']) { 2 } else { 1 };
        files.push(fields.by_ref().take(n).collect());
    }
    if files.len() < 2 {
        return Ok(None);
    }
    let workers = thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(files.len());
    let next = AtomicUsize::new(0);
    let parts: Vec<Mutex<Option<Result<Vec<u8>>>>> =
        files.iter().map(|_| Mutex::new(None)).collect();
    thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(paths) = files.get(i) else { break };
                    if stale() {
                        break;
                    }
                    let mut args = vec!["show", "--format=", "--ext-diff", "-M", sha, "--"];
                    args.extend(paths);
                    let cmd = Mode::Difft.command(repo, &args, width);
                    let r = output(cmd, &args);
                    *parts[i].lock().unwrap_or_else(|e| e.into_inner()) = Some(r);
                }
            });
        }
    });
    let mut out = Vec::new();
    for part in parts {
        let Some(part) = part.into_inner().unwrap_or_else(|e| e.into_inner()) else {
            break;
        };
        out.extend(part?);
        if out.len() >= PREVIEW_MAX_BYTES {
            break;
        }
    }
    out.truncate(PREVIEW_MAX_BYTES);
    Ok(Some(out))
}

fn untracked(repo: &Repo, path: &str, mode: Mode, width: u16) -> Result<Vec<u8>> {
    let full = repo.root.join(path);
    if full.is_dir() {
        let list = repo.run_bytes(&["ls-files", "-o", "--exclude-standard", "--", path])?;
        return Ok(list);
    }
    let fmt = mode.flags();
    let mut args = vec!["diff", "--no-index"];
    args.extend(fmt);
    args.extend(["--", "/dev/null", path]);
    let mut cmd = mode.command(repo, &args, width);
    let out = cmd.output().with_context(|| format!("diffing {path}"))?;
    if out.status.code() != Some(1) && !out.status.success() {
        bail!(
            "{}",
            last_line(&out.stderr).unwrap_or_else(|| format!("could not diff {path}"))
        );
    }
    let mut bytes: Vec<u8> = out
        .stdout
        .split_inclusive(|b| *b == b'\n')
        .filter(|line| !String::from_utf8_lossy(line).contains("Renamed from /dev/null"))
        .flatten()
        .copied()
        .collect();
    bytes.truncate(PREVIEW_MAX_BYTES);
    Ok(bytes)
}
