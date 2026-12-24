use anyhow::Result;

use crate::git::Repo;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Branch {
    pub name: String,
    pub sha: String,
    pub time: i64,
    pub upstream: String,
    pub track: String,
    pub worktree: String,
    pub current: bool,
    pub subject: String,
}

const FORMAT: &str = "--format=%(refname:short)%1f%(objectname)%1f%(committerdate:unix)%1f%(upstream:short)%1f%(upstream:track,nobracket)%1f%(worktreepath)%1f%(HEAD)%1f%(subject)";

pub fn list(repo: &Repo) -> Result<Vec<Branch>> {
    let raw = repo.run(&[
        "for-each-ref",
        "refs/heads",
        "--sort=-committerdate",
        FORMAT,
    ])?;
    Ok(parse(&raw))
}

pub fn parse(raw: &str) -> Vec<Branch> {
    raw.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\x1f').collect();
            if f.len() < 8 {
                return None;
            }
            Some(Branch {
                name: f[0].to_string(),
                sha: f[1].to_string(),
                time: f[2].parse().unwrap_or(0),
                upstream: f[3].to_string(),
                track: f[4]
                    .replace("ahead ", "↑")
                    .replace("behind ", "↓")
                    .replace(", ", " "),
                worktree: f[5].to_string(),
                current: f[6] == "*",
                subject: f[7].to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_refs() {
        let raw = "main\x1fabc\x1f100\x1forigin/main\x1fahead 2, behind 1\x1f/r\x1f*\x1fsubject\n\
                   topic/x\x1fdef\x1f90\x1f\x1f\x1f\x1f \x1fother";
        let b = parse(raw);
        assert_eq!(b.len(), 2);
        assert!(b[0].current);
        assert_eq!(b[0].track, "↑2 ↓1");
        assert_eq!(b[1].worktree, "");
        assert!(!b[1].current);
    }
}
