use super::{App, LRow, Movement, Msg, Tab, open_url};
use crate::git::{Change, Commit, Target};
use crate::worktrees::Worktree;
use anyhow::Result;

impl App {
    pub(super) fn receive(&mut self, msg: Msg) -> Result<()> {
        match msg {
            Msg::Status(seq, result) => {
                if self.refresh.accept_status(seq) {
                    self.apply_status(result?);
                }
            }
            Msg::Info(seq, info) => {
                if self.refresh.accept_info(seq) {
                    let moved = info.head != self.info.head;
                    self.info = info;
                    if moved {
                        self.refresh_log();
                    }
                }
            }
            Msg::Log(seq, result) => {
                if self.refresh.accept_log(seq) {
                    self.apply_log(result?);
                }
            }
            Msg::Diff(key, id, lines) => self.previews.finish(key, id, lines),
            Msg::Files(sha, result) => {
                if let Some(detail) = self.detail.as_mut().filter(|d| d.commit.sha == sha) {
                    detail.files = Some(result?);
                }
            }
            Msg::Worktrees(epoch, result) => {
                if epoch == self.epoch {
                    self.apply_worktrees(result?);
                }
            }
            Msg::Sessions(sessions) => {
                self.sessions = sessions;
                self.previews.retain(|t| !matches!(t, Target::Tree(_)));
            }
            Msg::Prs(prs) => {
                if !prs.is_empty() {
                    self.prs = prs;
                }
            }
            Msg::Branches(epoch, result) => {
                if epoch == self.epoch {
                    self.branches
                        .restore(result?, |a, b| a.name == b.name, |b| b.current);
                    self.previews.retain(|t| !matches!(t, Target::Branch(_)));
                }
            }
            Msg::PrList(epoch, result) => {
                if epoch == self.epoch {
                    if result.is_err() && !self.pr_list.loaded() {
                        self.pr_list.replace(Vec::new());
                    }
                    self.pr_list.replace(result?);
                }
            }
            Msg::Url(result) => {
                let (n, url) = result?;
                if open_url(&url) {
                    self.msg = Some((format!("opened #{n}"), false));
                } else {
                    self.msg = Some((format!("copied {url}"), false));
                    self.clipboard = Some(url);
                }
            }
            Msg::Op(result) => self.finish_op(result),
        }
        Ok(())
    }

    fn apply_status(&mut self, changes: Vec<Change>) {
        let keep = self.selected_change().map(|c| (c.section, c.path.clone()));
        if changes != self.changes {
            self.previews
                .retain(|t| matches!(t, Target::Commit(_) | Target::CommitFile(..)));
        }
        self.changes = changes;
        self.loaded = true;
        self.restore_status_sel(keep);
    }

    fn apply_log(&mut self, commits: Vec<Commit>) {
        let keep = self.selected_commit().map(|c| c.sha.clone());
        self.commits = commits;
        let rows = self.log_rows();
        let previous = || {
            let sha = keep?;
            rows.iter()
                .position(|r| matches!(r, LRow::Commit(c) if self.commits[*c].sha == sha))
        };
        self.log_sel = self
            .follow
            .take()
            .or_else(previous)
            .unwrap_or(self.log_sel)
            .min(rows.len().saturating_sub(1));
        self.select_log(Movement::Stay, &rows);
    }

    fn apply_worktrees(&mut self, list: Vec<Worktree>) {
        self.worktrees
            .restore(list, |a, b| a.path == b.path, |w| w.path == self.repo.root);
        if let Some(branch) = &self.pending_enter
            && let Some(w) = self
                .worktrees
                .items()
                .iter()
                .find(|w| &w.branch == branch)
                .cloned()
        {
            self.pending_enter = None;
            self.enter_worktree(&w);
        }
    }

    fn finish_op(&mut self, result: Result<String>) {
        self.busy = None;
        match result {
            Ok(m) => self.msg = Some((m, false)),
            Err(e) => {
                self.pending_enter = None;
                self.error(e);
            }
        }
        self.refresh(true);
        if self.tab == Tab::Branches {
            self.refresh_branches();
        }
        if self.pending_enter.is_some() || self.tab == Tab::Worktrees {
            self.refresh_worktrees();
        }
    }
}
