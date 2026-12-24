//! Preferences use Git's normal global and per-repository precedence.
#[cfg(unix)]
use std::env;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::git::{Mode, Repo};

fn get(repo: &Repo, key: &str) -> Option<String> {
    repo.run(&["config", "--get", key])
        .ok()
        .map(|s| s.trim_end().to_owned())
}

#[cfg(not(unix))]
pub fn on_path(name: &str) -> bool {
    use std::process::Command;
    Command::new(name)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(unix)]
pub fn on_path(name: &str) -> bool {
    env::var_os("PATH").is_some_and(|paths| {
        env::split_paths(&paths).any(|dir| {
            dir.join(name)
                .metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

pub struct DiffSettings {
    pub initial: Mode,
    pub alternate: Mode,
    pub warning: Option<String>,
}

impl DiffSettings {
    pub fn load(repo: &Repo) -> Self {
        let requested = get(repo, "gq.diff");
        let external = get(repo, "diff.external");
        let available = on_path("difft");
        Self::resolve(requested.as_deref(), external.as_deref(), available)
    }

    fn resolve(requested: Option<&str>, external: Option<&str>, available: bool) -> Self {
        let configured = match external {
            Some("difft") if available => Some(Mode::Difft),
            None | Some("" | "difft") => None,
            Some(_) => Some(Mode::External),
        };
        let mut warning = None;
        let initial = match (requested, configured) {
            (None, Some(Mode::Difft)) => Mode::Difft,
            (None | Some("git"), _) => Mode::Unified,
            (Some("difft"), _) if available => Mode::Difft,
            (Some("external"), Some(mode)) => mode,
            (Some(name), _) => {
                warning = Some(format!(
                    "unknown or unavailable diff client '{name}', using git"
                ));
                Mode::Unified
            }
        };
        let alternate = match initial {
            Mode::Unified => configured.unwrap_or(if available {
                Mode::Difft
            } else {
                Mode::Unified
            }),
            mode => mode,
        };
        Self {
            initial,
            alternate,
            warning,
        }
    }
}

pub fn worktree_path(repo: &Repo, main: &Path, branch: &str) -> Result<PathBuf> {
    let template = get(repo, "gq.worktreePath").unwrap_or_else(|| "{repo}_{branch}".into());
    expand(main, branch, &template)
}

fn expand(main: &Path, branch: &str, template: &str) -> Result<PathBuf> {
    let name = main
        .file_name()
        .context("missing repository name")?
        .to_string_lossy();
    let flat = branch.replace('/', "-");
    let mut path = String::new();
    let mut rest = template;
    let mut has_branch = false;
    while let Some((prefix, tail)) = rest.split_once('{') {
        path.push_str(prefix);
        let (key, suffix) = tail
            .split_once('}')
            .context("unclosed gq.worktreePath placeholder")?;
        match key {
            "repo" => path.push_str(&name),
            "branch" => {
                has_branch = true;
                path.push_str(&flat);
            }
            "branchPath" => {
                has_branch = true;
                path.push_str(branch);
            }
            _ => bail!("unknown gq.worktreePath placeholder: {key}"),
        }
        rest = suffix;
    }
    if !has_branch {
        bail!("gq.worktreePath needs {{branch}} or {{branchPath}}");
    }
    path.push_str(rest);
    Ok(main.parent().context("missing worktree parent")?.join(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preferences_and_fallback() {
        let mode = |name, tool, available| DiffSettings::resolve(name, tool, available).initial;
        assert_eq!(mode(None, None, true), Mode::Unified);
        assert_eq!(mode(None, Some("difft"), true), Mode::Difft);
        assert_eq!(mode(Some("git"), Some("difft"), true), Mode::Unified);
        assert_eq!(mode(Some("difft"), None, false), Mode::Unified);
        assert_eq!(mode(Some("difft"), None, true), Mode::Difft);
        assert_eq!(
            mode(Some("external"), Some("viewer"), false),
            Mode::External
        );
    }

    #[test]
    fn templates() {
        let path = |t| expand(Path::new("/code/app"), "topic/docs", t);
        assert_eq!(
            path("{repo}-{branch}").unwrap(),
            Path::new("/code/app-topic-docs")
        );
        assert_eq!(
            path("/trees/{repo}/{branchPath}").unwrap(),
            Path::new("/trees/app/topic/docs")
        );
        assert!(path("{unknown}").is_err());
        assert!(path("{repo}").is_err());
    }
}
