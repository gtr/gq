use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::thread;

use anyhow::{Result, anyhow};
use ratatui::text::Line;

use crate::ansi;
use crate::git::{self, Repo};
use crate::preview;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pr {
    pub number: u32,
    pub title: String,
    pub branch: String,
    pub draft: bool,
    pub review: String,
    pub checks: String,
    pub author: String,
    pub updated: i64,
    pub mine: bool,
}

const ROW: &str = r#".[] | [.number, .title, .headRefName, (.isDraft|tostring), (.reviewDecision // ""),
  ([.statusCheckRollup[]? | (.conclusion // .state // "")] |
    if length == 0 then ""
    elif any(. == "FAILURE" or . == "ERROR" or . == "TIMED_OUT" or . == "CANCELLED" or . == "ACTION_REQUIRED") then "fail"
    elif any(. == "" or . == "PENDING" or . == "IN_PROGRESS" or . == "QUEUED" or . == "EXPECTED") then "pending"
    else "pass" end),
  .author.login, (.updatedAt | fromdate)] | @tsv"#;

const FIELDS: &str =
    "number,title,headRefName,isDraft,reviewDecision,statusCheckRollup,author,updatedAt";

fn gh(repo: &Repo, args: &[&str]) -> Result<Vec<u8>> {
    let mut cmd = Command::new("gh");
    cmd.args(args).current_dir(&repo.root).stdin(Stdio::null());
    git::output(cmd, args)
}

fn query(repo: &Repo, filter: &[&str], mine: bool) -> Result<Vec<Pr>> {
    let mut args = vec![
        "pr", "list", "--state", "open", "--limit", "100", "--json", FIELDS, "-q", ROW,
    ];
    args.extend(filter);
    let raw = String::from_utf8_lossy(&gh(repo, &args)?).into_owned();
    Ok(parse(&raw, mine))
}

pub fn parse(raw: &str, mine: bool) -> Vec<Pr> {
    raw.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            if f.len() < 8 {
                return None;
            }
            Some(Pr {
                number: f[0].parse().ok()?,
                title: f[1].replace("\\t", " "),
                branch: f[2].to_string(),
                draft: f[3] == "true",
                review: f[4].to_lowercase().replace('_', " "),
                checks: f[5].to_string(),
                author: f[6].to_string(),
                updated: f[7].parse().unwrap_or(0),
                mine,
            })
        })
        .collect()
}

pub fn list(repo: &Repo) -> Result<Vec<Pr>> {
    let other = repo.clone();
    let review = thread::spawn(move || query(&other, &["--search", "review-requested:@me"], false));
    let mut mine = query(repo, &["--author", "@me"], true)?;
    let review = review
        .join()
        .map_err(|_| anyhow!("review query panicked"))??;
    mine.extend(review.into_iter().filter(|p| !p.author.is_empty()));
    Ok(mine)
}

const VIEW: &str = r#"[.title, .author.login, .headRefName, .baseRefName, (.reviewDecision // ""),
  (.additions|tostring), (.deletions|tostring), (.changedFiles|tostring), .url, .body] | join("\u001f")"#;

pub fn view(repo: &Repo, number: u32, width: u16, diff: bool) -> Vec<Line<'static>> {
    let n = number.to_string();
    if diff {
        return match gh(repo, &["pr", "diff", &n, "--color=always"]) {
            Ok(bytes) => ansi::parse(&bytes),
            Err(e) => vec![Line::raw(format!("{e:#}"))],
        };
    }
    let fields = "title,author,headRefName,baseRefName,reviewDecision,additions,deletions,changedFiles,url,body";
    match gh(repo, &["pr", "view", &n, "--json", fields, "-q", VIEW]) {
        Ok(bytes) => preview::pr(&String::from_utf8_lossy(&bytes), width),
        Err(e) => vec![Line::raw(format!("{e:#}"))],
    }
}

pub fn number_in(subject: &str) -> Option<u32> {
    let rest = subject.trim_end().strip_suffix(')')?;
    let (_, n) = rest.rsplit_once("(#")?;
    n.parse().ok()
}

pub fn for_commit(repo: &Repo, sha: &str, hint: Option<u32>) -> Result<(u32, String)> {
    let raw = match hint {
        Some(n) => gh(
            repo,
            &[
                "pr",
                "view",
                &n.to_string(),
                "--json",
                "number,url",
                "-q",
                r#""\(.number)\t\(.url)""#,
            ],
        )?,
        None => gh(
            repo,
            &[
                "pr",
                "list",
                "--state",
                "all",
                "--search",
                sha,
                "--limit",
                "1",
                "--json",
                "number,url",
                "-q",
                r#".[0] | "\(.number)\t\(.url)""#,
            ],
        )?,
    };
    let text = String::from_utf8_lossy(&raw);
    let (n, url) = text
        .trim()
        .split_once('\t')
        .ok_or_else(|| anyhow!("no PR found for {}", &sha[..sha.len().min(10)]))?;
    let n = n
        .parse()
        .map_err(|_| anyhow!("no PR found for {}", &sha[..sha.len().min(10)]))?;
    Ok((n, url.to_string()))
}

pub type BranchPrs = HashMap<String, (String, u32)>;

pub fn by_branch(repo: &Repo) -> BranchPrs {
    let out = gh(
        repo,
        &[
            "pr",
            "list",
            "--author",
            "@me",
            "--state",
            "all",
            "--limit",
            "1000",
            "--json",
            "headRefName,state,number",
            "-q",
            r#".[] | "\(.headRefName)\t\(.state)\t\(.number)""#,
        ],
    );
    let mut map = BranchPrs::new();
    if let Ok(out) = out {
        for line in String::from_utf8_lossy(&out).lines() {
            let mut f = line.split('\t');
            if let (Some(b), Some(s), Some(n)) =
                (f.next(), f.next(), f.next().and_then(|n| n.parse().ok()))
            {
                map.entry(b.to_string()).or_insert((s.to_lowercase(), n));
            }
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_number_from_subject() {
        assert_eq!(number_in("Update dependency (CVE-1) (#123)"), Some(123));
        assert_eq!(number_in("no pr here"), None);
        assert_eq!(number_in("ends (#abc)"), None);
    }

    #[test]
    fn parses_rows() {
        let raw = "101\tupdate docs\ttopic/docs\tfalse\tAPPROVED\tpass\tauthor\t1764700000\n\
                   102\ta\\tb\tx/y\ttrue\tREVIEW_REQUIRED\tpending\treviewer\t1764800000";
        let prs = parse(raw, true);
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].review, "approved");
        assert_eq!(prs[1].review, "review required");
        assert_eq!(prs[1].title, "a b");
        assert!(prs[1].draft);
    }
}
