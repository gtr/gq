use super::{App, Fg};
use crate::git::{self, Target};
use crate::ops::{self, Edit};
use anyhow::Result;
use std::env;
use std::fs;
use std::io::stdin;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

impl App {
    pub fn run_fg(&mut self, fg: Fg) {
        match fg {
            Fg::Commit => {
                let before = self.repo.head();
                let mut cmd = Command::new("git");
                cmd.arg("-C").arg(&self.repo.root).arg("commit");
                if let Some(sha) = ops::reuse_message(&self.repo) {
                    cmd.args(["-c", &sha, "--reset-author"]);
                }
                let ok = cmd.status().is_ok_and(|s| s.success());
                if ok {
                    ops::forget_message(&self.repo);
                }
                if !ok {
                    pause("commit did not complete");
                }
                match ops::record_commit(&self.repo, before, "commit") {
                    Ok(true) => self.msg = Some(("committed".into(), false)),
                    Ok(false) => self.msg = Some(("no commit made".into(), true)),
                    Err(e) => self.error(e),
                }
            }
            Fg::Edit(path) => {
                if let Err(e) = edit(&path) {
                    self.error(e);
                }
            }
            Fg::Reword(sha) => match self.reword_message(&sha) {
                Ok(Some(file)) => self.op("rewording", move |r| {
                    ops::rewrite(r, &sha, Edit::Reword(file))
                }),
                Ok(None) => self.msg = Some(("message unchanged".into(), false)),
                Err(e) => self.error(e),
            },
            Fg::Resume(session) => {
                if !session.command().status().is_ok_and(|s| s.success()) {
                    pause(&format!("could not resume {}", session.agent.program()));
                }
                self.sessions_at = None;
                self.refresh_worktrees();
            }
        }
        self.previews.retain(|target| {
            matches!(
                target,
                Target::Commit(_) | Target::CommitFile(..) | Target::Message(_)
            )
        });
        self.refresh(true);
    }

    fn reword_message(&self, sha: &str) -> Result<Option<PathBuf>> {
        let old = git::message(&self.repo, sha)?;
        fs::create_dir_all(self.repo.state_dir())?;
        let file = self.repo.state_dir().join("MESSAGE");
        let short = &sha[..sha.len().min(7)];
        fs::write(
            &file,
            format!(
                "{}\n\n# reword {short}; an empty message cancels\n",
                old.trim_end()
            ),
        )?;
        let editor = self
            .repo
            .run(&["var", "GIT_EDITOR"])
            .map(|e| e.trim().to_string())?;
        edit_with(&editor, &file)?;
        let new: String = fs::read_to_string(&file)?
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        let new = new.trim();
        if new.is_empty() || new == old.trim() {
            return Ok(None);
        }
        fs::write(&file, format!("{new}\n"))?;
        Ok(Some(file))
    }
}

fn edit(path: &Path) -> Result<()> {
    let editor = env::var("VISUAL")
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| "nvim".into());
    edit_with(&editor, path)
}

fn edit_with(editor: &str, path: &Path) -> Result<()> {
    Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("sh")
        .arg(path)
        .status()?;
    Ok(())
}

pub(super) fn open_url(url: &str) -> bool {
    let opener = if let Ok(b) = env::var("BROWSER") {
        b
    } else if cfg!(target_os = "macos") {
        "open".into()
    } else if env::var_os("DISPLAY").is_some() || env::var_os("WAYLAND_DISPLAY").is_some() {
        "xdg-open".into()
    } else {
        return false;
    };
    Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn pause(why: &str) {
    println!("\n{why}; press enter to return to gq");
    let mut s = String::new();
    let _ = stdin().read_line(&mut s);
}
