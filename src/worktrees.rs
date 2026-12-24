use std::cmp::Reverse;

use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use anyhow::Result;

use crate::git::Repo;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    pub branch: String,
    pub time: i64,
}

pub fn list(repo: &Repo) -> Result<Vec<Worktree>> {
    let raw = repo.run(&["worktree", "list", "--porcelain"])?;
    let mut out: Vec<Worktree> = parse(&raw)
        .into_iter()
        .filter(|(path, _)| path.exists())
        .map(|(path, branch)| {
            let time = recency(&path, repo);
            Worktree { path, branch, time }
        })
        .collect();
    out.sort_by_key(|w| Reverse(w.time));
    Ok(out)
}

pub fn parse(raw: &str) -> Vec<(PathBuf, String)> {
    raw.split("\n\n")
        .filter_map(|block| {
            let mut path = None;
            let mut branch = None;
            let mut head = "";
            for line in block.lines() {
                if let Some(p) = line.strip_prefix("worktree ") {
                    path = Some(PathBuf::from(p));
                } else if let Some(b) = line.strip_prefix("branch ") {
                    branch = Some(b.trim_start_matches("refs/heads/").to_string());
                } else if let Some(h) = line.strip_prefix("HEAD ") {
                    head = h;
                } else if line == "bare" || line.starts_with("prunable") {
                    return None;
                }
            }
            let branch =
                branch.unwrap_or_else(|| format!("detached {}", &head[..head.len().min(7)]));
            Some((path?, branch))
        })
        .collect()
}

fn gitdir(path: &Path, repo: &Repo) -> PathBuf {
    let dotgit = path.join(".git");
    if dotgit.is_dir() {
        return dotgit;
    }
    fs::read_to_string(&dotgit)
        .ok()
        .and_then(|s| s.trim().strip_prefix("gitdir: ").map(|g| path.join(g)))
        .unwrap_or_else(|| repo.common_dir.clone())
}

fn mtime(path: &Path) -> Option<i64> {
    let t = fs::metadata(path).and_then(|m| m.modified()).ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64)
}

fn recency(path: &Path, repo: &Repo) -> i64 {
    let reflog = last_reflog_time(&gitdir(path, repo).join("logs/HEAD"));
    let build = mtime(&path.join("target/.rustc_info.json"));
    reflog.max(build).unwrap_or(0)
}

fn last_reflog_time(file: &Path) -> Option<i64> {
    let mut f = File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(4096))).ok()?;
    let mut tail = String::new();
    f.read_to_string(&mut tail).ok()?;
    reflog_time(tail.lines().rfind(|l| !l.trim().is_empty())?)
}

pub fn reflog_time(line: &str) -> Option<i64> {
    let meta = line.split('\t').next()?;
    let tokens: Vec<&str> = meta.split_whitespace().collect();
    tokens.get(tokens.len().checked_sub(2)?)?.parse().ok()
}

pub fn dirty(path: &Path) -> usize {
    Command::new("git")
        .arg("-C")
        .arg(path)
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()
        .map_or(0, |o| String::from_utf8_lossy(&o.stdout).lines().count())
}

pub fn tilde(path: &Path) -> String {
    let p = path.to_string_lossy().into_owned();
    match env::var("HOME") {
        Ok(h) if p.starts_with(&format!("{h}/")) => format!("~{}", &p[h.len()..]),
        _ => p,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_blocks() {
        let raw = "worktree /r\nHEAD aaaaaaaaaa\nbranch refs/heads/main\n\n\
                   worktree /r_x\nHEAD bbbbbbbbbb\nbranch refs/heads/topic/x\n\n\
                   worktree /r_d\nHEAD cccccccccc\ndetached\n\n\
                   worktree /gone\nHEAD dddddddddd\nbranch refs/heads/y\nprunable gitdir file points to non-existent location\n";
        let got = parse(raw);
        assert_eq!(
            got,
            [
                (PathBuf::from("/r"), "main".to_string()),
                (PathBuf::from("/r_x"), "topic/x".to_string()),
                (PathBuf::from("/r_d"), "detached ccccccc".to_string()),
            ]
        );
    }

    #[test]
    fn reflog_timestamp() {
        let line = "0000 1111 Example Author <author@example.org> 1733330000 -0500\tcommit: thing";
        assert_eq!(reflog_time(line), Some(1_733_330_000));
    }
}
