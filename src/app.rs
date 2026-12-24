mod events;
mod foreground;
pub mod list;
mod previews;
mod refresh;

use foreground::open_url;
use list::{List, Movement};
use previews::{DiffKey, Previews};
use refresh::Refresh;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Line;

use crate::branches::{self, Branch};
use crate::config::DiffSettings;
use crate::git::{self, Change, Commit, Info, Mode, Numstat, Reach, Repo, Section};
use crate::ops::{self, Edit};
use crate::prs::{self, BranchPrs, Pr};
use crate::sessions::{self, Session};
use crate::worktrees::{self, Worktree};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Status,
    Log,
    Branches,
    Worktrees,
    Prs,
}

pub const TABS: [(Tab, &str); 5] = [
    (Tab::Status, "Status"),
    (Tab::Log, "Log"),
    (Tab::Worktrees, "Worktrees"),
    (Tab::Prs, "PRs"),
    (Tab::Branches, "Branches"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    NewBranch,
    NewWorktree,
}

pub enum Overlay {
    Help,
    Oplog {
        sel: usize,
        entries: Vec<ops::Entry>,
    },
    Confirm(Danger),
    Prompt(Ask, String),
}

pub enum Danger {
    Push {
        branch: String,
        target: String,
        commits: Option<u32>,
    },
    Fetch,
    Pull(String),
    Untracked(Change),
    Remove {
        branch: Option<String>,
        worktree: Option<PathBuf>,
        dirty: usize,
        pr_merged: bool,
    },
}

pub enum Fg {
    Commit,
    Edit(PathBuf),
    Reword(String),
    Resume(Session),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SRow {
    Header(Section),
    File(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LRow {
    Working,
    Commit(usize),
    Base,
}

pub struct Detail {
    pub commit: Commit,
    pub files: Option<Vec<Numstat>>,
    pub sel: usize,
    pub off: usize,
}

enum SessionAction {
    Copy,
    Resume,
}

enum Msg {
    Status(u64, Result<Vec<Change>>),
    Log(u64, Result<Vec<Commit>>),
    Info(u64, Info),
    Diff(DiffKey, u64, Option<Vec<Line<'static>>>),
    Files(String, Result<Vec<Numstat>>),
    Op(Result<String>),
    Worktrees(u64, Result<Vec<Worktree>>),
    Sessions(HashMap<PathBuf, Session>),
    Prs(BranchPrs),
    Branches(u64, Result<Vec<Branch>>),
    PrList(u64, Result<Vec<Pr>>),
    Url(Result<(u32, String)>),
}

pub struct App {
    pub repo: Repo,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub tab: Tab,
    pub changes: Vec<Change>,
    pub status_sel: usize,
    pub status_off: usize,
    pub commits: Vec<Commit>,
    pub log_sel: usize,
    pub log_off: usize,
    pub detail: Option<Detail>,
    pub picking: bool,
    pub info: Info,
    pub mode: Mode,
    pub alternate: Mode,
    previews: Previews,
    pub scroll: usize,
    pub preview_w: u16,
    pub preview_h: u16,
    pub busy: Option<String>,
    pub msg: Option<(String, bool)>,
    pub overlay: Option<Overlay>,
    pub fg: Option<Fg>,
    pub clipboard: Option<String>,
    pub loaded: bool,
    refresh: Refresh,
    last_poll: Instant,
    follow: Option<usize>,
    pub quit: bool,
    pub worktrees: List<Worktree>,
    pub sessions: HashMap<PathBuf, Session>,
    pub prs: BranchPrs,
    prs_at: Option<Instant>,
    sessions_at: Option<Instant>,
    epoch: u64,
    pub show_message: bool,
    pub branches: List<Branch>,
    pub pr_list: List<Pr>,
    pr_list_at: Option<Instant>,
    pending_enter: Option<String>,
}

const POLL: Duration = Duration::from_secs(2);
const SESSIONS_EVERY: Duration = Duration::from_secs(60);
const PRS_EVERY: Duration = Duration::from_secs(300);

impl App {
    pub fn new(repo: Repo) -> App {
        let (tx, rx) = channel();
        let diff = DiffSettings::load(&repo);
        let mut app = App {
            repo,
            tx,
            rx,
            tab: Tab::Status,
            changes: Vec::new(),
            status_sel: 0,
            status_off: 0,
            commits: Vec::new(),
            log_sel: 0,
            log_off: 0,
            detail: None,
            picking: false,
            info: Info::default(),
            mode: diff.initial,
            alternate: diff.alternate,
            previews: Previews::new(),
            scroll: 0,
            preview_w: 0,
            preview_h: 0,
            busy: None,
            msg: diff.warning.map(|w| (w, true)),
            overlay: None,
            fg: None,
            clipboard: None,
            loaded: false,
            refresh: Refresh::default(),
            last_poll: Instant::now(),
            follow: None,
            quit: false,
            worktrees: List::default(),
            sessions: HashMap::new(),
            prs: BranchPrs::new(),
            prs_at: None,
            sessions_at: None,
            epoch: 0,
            show_message: true,
            branches: List::default(),
            pr_list: List::default(),
            pr_list_at: None,
            pending_enter: None,
        };
        app.refresh(true);
        app
    }

    fn spawn(&self, f: impl FnOnce() -> Msg + Send + 'static) {
        let tx = self.tx.clone();
        thread::spawn(move || {
            let _ = tx.send(f());
        });
    }

    fn refresh(&mut self, with_log: bool) {
        let seq = self.refresh.begin();
        let repo = self.repo.clone();
        self.spawn(move || Msg::Status(seq, git::status(&repo)));
        let repo = self.repo.clone();
        self.spawn(move || Msg::Info(seq, git::info(&repo)));
        if with_log {
            self.refresh_log();
        }
        self.last_poll = Instant::now();
    }

    fn refresh_worktrees(&mut self) {
        let epoch = self.epoch;
        let repo = self.repo.clone();
        let scan = self
            .sessions_at
            .is_none_or(|t| t.elapsed() >= SESSIONS_EVERY);
        if scan {
            self.sessions_at = Some(Instant::now());
        }
        let tx = self.tx.clone();
        thread::spawn(move || {
            let list = worktrees::list(&repo);
            let roots: Vec<_> = list.iter().flatten().map(|w| w.path.clone()).collect();
            if tx.send(Msg::Worktrees(epoch, list)).is_err() || !scan || roots.is_empty() {
                return;
            }
            if repo
                .run(&["config", "--bool", "--get", "gq.sessions"])
                .is_ok_and(|v| v.trim() == "false")
            {
                let _ = tx.send(Msg::Sessions(HashMap::new()));
                return;
            }
            let _ = tx.send(Msg::Sessions(sessions::load(&roots)));
        });
        self.refresh_pr_states();
    }

    fn refresh_pr_states(&mut self) {
        if self.prs_at.is_none_or(|t| t.elapsed() >= PRS_EVERY) {
            self.prs_at = Some(Instant::now());
            let repo = self.repo.clone();
            self.spawn(move || Msg::Prs(prs::by_branch(&repo)));
        }
    }

    fn refresh_branches(&mut self) {
        let epoch = self.epoch;
        let repo = self.repo.clone();
        self.spawn(move || Msg::Branches(epoch, branches::list(&repo)));
        self.refresh_pr_states();
    }

    fn refresh_pr_list(&mut self, force: bool) {
        if !force && self.pr_list_at.is_some_and(|t| t.elapsed() < PRS_EVERY) {
            return;
        }
        self.pr_list_at = Some(Instant::now());
        let epoch = self.epoch;
        let repo = self.repo.clone();
        self.spawn(move || Msg::PrList(epoch, prs::list(&repo)));
        if self.worktrees.items().is_empty() {
            self.refresh_worktrees();
        }
    }

    fn refresh_log(&mut self) {
        let Some(seq) = self.refresh.request_log() else {
            return;
        };
        let repo = self.repo.clone();
        self.spawn(move || Msg::Log(seq, git::log(&repo)));
    }

    pub fn tick(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            if let Err(error) = self.receive(m) {
                self.error(error);
            }
        }
        if !self.refresh.status_pending() && self.busy.is_none() && self.last_poll.elapsed() >= POLL
        {
            self.refresh(false);
        }
        self.ensure_preview();
    }

    fn error(&mut self, e: anyhow::Error) {
        self.msg = Some((format!("{e:#}"), true));
    }

    pub fn status_rows(&self) -> Vec<SRow> {
        let mut rows = Vec::new();
        let mut last = None;
        for (i, c) in self.changes.iter().enumerate() {
            if last != Some(c.section) {
                rows.push(SRow::Header(c.section));
                last = Some(c.section);
            }
            rows.push(SRow::File(i));
        }
        rows
    }

    pub fn log_rows(&self) -> Vec<LRow> {
        let mut rows = vec![LRow::Working];
        let base = self.info.base.as_ref().map(|b| b.sha.as_str());
        for (i, c) in self.commits.iter().enumerate() {
            if Some(c.sha.as_str()) == base {
                rows.push(LRow::Base);
            }
            rows.push(LRow::Commit(i));
        }
        rows
    }

    pub fn selected_change(&self) -> Option<&Change> {
        match self.status_rows().get(self.status_sel) {
            Some(SRow::File(i)) => self.changes.get(*i),
            _ => None,
        }
    }

    pub fn selected_commit(&self) -> Option<&Commit> {
        match self.log_rows().get(self.log_sel) {
            Some(LRow::Commit(i)) => self.commits.get(*i),
            _ => None,
        }
    }

    fn restore_status_sel(&mut self, keep: Option<(Section, String)>) {
        let rows = self.status_rows();
        if let Some((s, p)) = keep
            && let Some(i) = rows.iter().position(|r| {
                matches!(r, SRow::File(i) if self.changes[*i].section == s && self.changes[*i].path == p)
            })
        {
            self.status_sel = i;
            return;
        }
        self.status_sel =
            Movement::Stay.seek(self.status_sel, &rows, |r| matches!(r, SRow::File(_)));
    }

    fn select_log(&mut self, movement: Movement, rows: &[LRow]) {
        self.log_sel = movement.seek(self.log_sel, rows, |row| match row {
            LRow::Working => !self.picking,
            LRow::Commit(_) => true,
            LRow::Base => false,
        });
    }

    fn op(&mut self, label: &str, f: impl FnOnce(&Repo) -> Result<String> + Send + 'static) {
        if let Some(b) = &self.busy {
            self.msg = Some((format!("still {b}"), true));
            return;
        }
        self.busy = Some(label.to_string());
        self.msg = None;
        let repo = self.repo.clone();
        self.spawn(move || Msg::Op(f(&repo)));
    }

    pub fn handle(&mut self, k: KeyEvent) {
        if let Some(o) = self.overlay.take() {
            self.handle_overlay(o, k);
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('d') if ctrl => self.scroll_preview(true),
            KeyCode::Char('u') if ctrl => self.scroll_preview(false),
            KeyCode::Char('q') | KeyCode::Esc => {
                if self.detail.is_some() {
                    self.detail = None;
                } else if self.picking {
                    self.end_picking();
                } else {
                    self.quit = true;
                }
            }
            KeyCode::Tab | KeyCode::BackTab if !self.picking => {
                let i = TABS.iter().position(|(t, _)| *t == self.tab).unwrap_or(0);
                let n = TABS.len();
                let next = if k.code == KeyCode::BackTab {
                    (i + n - 1) % n
                } else {
                    (i + 1) % n
                };
                self.switch(TABS[next].0);
            }
            KeyCode::Char(c @ '1'..='5') if !self.picking => {
                self.switch(TABS[c as usize - '1' as usize].0)
            }
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char('v') => {
                if self.alternate == Mode::Unified {
                    self.msg = Some(("install difft or configure diff.external".into(), true));
                } else {
                    self.mode = if self.mode == Mode::Unified {
                        self.alternate
                    } else {
                        Mode::Unified
                    };
                }
            }
            KeyCode::Char('u') => self.op("undoing", ops::undo_last),
            KeyCode::Char('U') => {
                let entries = ops::entries(&self.repo);
                if entries.is_empty() {
                    self.msg = Some(("nothing to undo".into(), false));
                } else {
                    self.overlay = Some(Overlay::Oplog {
                        sel: entries.len() - 1,
                        entries,
                    });
                }
            }
            KeyCode::Char('r') if self.tab == Tab::Prs => self.refresh_pr_list(true),
            KeyCode::Char('r') => self.overlay = Some(Overlay::Confirm(Danger::Fetch)),
            KeyCode::Char('p') if !self.picking => {
                let main = self
                    .info
                    .base
                    .as_ref()
                    .map_or("main".into(), |b| b.name.clone());
                self.overlay = Some(Overlay::Confirm(Danger::Pull(main)));
            }
            KeyCode::Char('P') if !self.picking => self.ask_push(),
            _ if self.detail.is_some() => self.handle_detail(k),
            _ => match self.tab {
                Tab::Status => self.handle_status(k),
                Tab::Log => self.handle_log(k),
                Tab::Worktrees => self.handle_worktrees(k),
                Tab::Branches => self.handle_branches(k),
                Tab::Prs => self.handle_prs(k),
            },
        }
    }

    fn handle_branches(&mut self, k: KeyEvent) {
        if self.branches.navigate(k.code) {
            return;
        }
        let b = self.branches.selected().cloned();
        match k.code {
            KeyCode::Char('a') => {
                self.overlay = Some(Overlay::Prompt(Ask::NewBranch, String::new()))
            }
            KeyCode::Enter => {
                let Some(b) = b else { return };
                if b.current {
                    return self.switch(Tab::Status);
                }
                if !b.worktree.is_empty() {
                    let w = Worktree {
                        path: PathBuf::from(&b.worktree),
                        branch: b.name.clone(),
                        time: 0,
                    };
                    return self.enter_worktree(&w);
                }
                let name = b.name.clone();
                self.op("switching", move |r| ops::switch_branch(r, &name));
            }
            KeyCode::Char('w') => {
                let Some(b) = b else { return };
                if !b.worktree.is_empty() {
                    self.msg = Some((format!("already checked out in {}", b.worktree), true));
                    return;
                }
                self.new_worktree(b.name);
            }
            KeyCode::Char('D') => {
                let Some(b) = b else { return };
                let worktree = (!b.worktree.is_empty()).then(|| PathBuf::from(&b.worktree));
                self.ask_remove(Some(b.name), worktree);
            }
            _ => {}
        }
    }

    fn handle_prs(&mut self, k: KeyEvent) {
        if self.pr_list.navigate(k.code) {
            return;
        }
        match k.code {
            KeyCode::Char('m') => self.show_message = !self.show_message,
            KeyCode::Enter => {
                let Some(pr) = self.pr_list.selected().cloned() else {
                    return;
                };
                if let Some(w) = self
                    .worktrees
                    .items()
                    .iter()
                    .find(|w| w.branch == pr.branch)
                    .cloned()
                {
                    return self.enter_worktree(&w);
                }
                self.new_worktree(pr.branch);
            }
            _ => {}
        }
    }

    fn ask_push(&mut self) {
        if self.info.branch.starts_with("detached ") || self.info.head.is_none() {
            self.msg = Some(("nothing to push".into(), true));
            return;
        }
        let branch = self.info.branch.clone();
        let (target, commits) = match &self.info.upstream {
            Some((name, ahead, _)) => (name.clone(), Some(*ahead)),
            None => (format!("origin/{branch} (new)"), None),
        };
        if commits == Some(0) {
            self.msg = Some((format!("{branch} is already on {target}"), false));
            return;
        }
        self.overlay = Some(Overlay::Confirm(Danger::Push {
            branch,
            target,
            commits,
        }));
    }

    fn ask_remove(&mut self, branch: Option<String>, worktree: Option<PathBuf>) {
        if worktree.as_deref() == Some(self.repo.root.as_path()) {
            self.msg = Some(("switch to another worktree first".into(), true));
            return;
        }
        if branch.as_deref() == Some(self.info.branch.as_str()) {
            self.msg = Some(("switch to another branch first".into(), true));
            return;
        }

        let dirty = worktree
            .as_deref()
            .filter(|path| path.exists())
            .map_or(0, worktrees::dirty);
        let pr_merged = branch
            .as_deref()
            .and_then(|name| self.prs.get(name))
            .is_some_and(|(state, _)| state == "merged");

        self.overlay = Some(Overlay::Confirm(Danger::Remove {
            branch,
            worktree,
            dirty,
            pr_merged,
        }));
    }

    fn new_worktree(&mut self, branch: String) {
        self.pending_enter = Some(branch.clone());
        self.op("making worktree", move |r| ops::new_worktree(r, &branch));
    }

    fn handle_worktrees(&mut self, k: KeyEvent) {
        if self.worktrees.navigate(k.code) {
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Char('a') => {
                self.overlay = Some(Overlay::Prompt(Ask::NewWorktree, String::new()))
            }
            KeyCode::Char('R') => self.op("rebasing worktrees", ops::rebase_worktrees),
            KeyCode::Char('D') => {
                let Some(w) = self.worktrees.selected().cloned() else {
                    return;
                };
                let branch = (!w.branch.starts_with("detached ")).then_some(w.branch);
                self.ask_remove(branch, Some(w.path));
            }
            KeyCode::Enter => {
                if let Some(w) = self.worktrees.selected().cloned() {
                    self.enter_worktree(&w);
                }
            }
            KeyCode::Char('y') => self.session_action(SessionAction::Copy),
            KeyCode::Char('o') if ctrl => self.session_action(SessionAction::Resume),
            _ => {}
        }
    }

    fn session_action(&mut self, action: SessionAction) {
        let Some(w) = self.worktrees.selected() else {
            return;
        };
        let Some(session) = self.sessions.get(&w.path) else {
            self.msg = Some(("no agent session for this worktree".into(), true));
            return;
        };
        match action {
            SessionAction::Copy => {
                let cmd = session.resume_command();
                self.msg = Some((format!("copied {cmd}"), false));
                self.clipboard = Some(cmd);
            }
            SessionAction::Resume => self.fg = Some(Fg::Resume(session.clone())),
        }
    }

    fn enter_worktree(&mut self, w: &Worktree) {
        let repo = match Repo::discover(&w.path) {
            Ok(r) => r,
            Err(e) => return self.error(e),
        };
        self.repo = repo;
        self.epoch += 1;
        self.previews = Previews::new();
        self.scroll = 0;
        self.changes.clear();
        self.commits.clear();
        self.detail = None;
        self.status_sel = 0;
        self.log_sel = 0;
        self.loaded = false;
        self.info = Info::default();
        self.refresh.switch_worktree();
        self.branches = List::default();
        self.pending_enter = None;
        self.tab = Tab::Status;
        self.msg = Some((format!("now in {}", w.branch), false));
        self.refresh(true);
    }

    fn switch(&mut self, tab: Tab) {
        self.detail = None;
        self.tab = tab;
        self.refresh(false);
        match tab {
            Tab::Worktrees => self.refresh_worktrees(),
            Tab::Branches => self.refresh_branches(),
            Tab::Prs => self.refresh_pr_list(false),
            _ => {}
        }
    }

    fn scroll_preview(&mut self, down: bool) {
        let half = (self.preview_h / 2).max(1) as usize;
        let len = self.preview().map_or(0, <[_]>::len);
        self.scroll = if down {
            (self.scroll + half).min(len.saturating_sub(1))
        } else {
            self.scroll.saturating_sub(half)
        };
    }

    fn handle_status(&mut self, k: KeyEvent) {
        if let Some(movement) = Movement::from_key(k.code) {
            self.status_sel = movement.seek(self.status_sel, &self.status_rows(), |r| {
                matches!(r, SRow::File(_))
            });
            return;
        }
        let c = self.selected_change().cloned();
        match k.code {
            KeyCode::Char(' ') => {
                if let Some(c) = c {
                    self.op("staging", move |r| ops::toggle_stage(r, &c));
                }
            }
            KeyCode::Enter => {
                if let Some(c) = c {
                    self.fg = Some(Fg::Edit(self.repo.root.join(c.path.trim_end_matches('/'))));
                }
            }
            KeyCode::Char('y') => {
                if let Some(c) = c {
                    let path = c.path.trim_end_matches('/').to_string();
                    self.msg = Some((format!("copied {path}"), false));
                    self.clipboard = Some(path);
                }
            }
            KeyCode::Char('c') => self.fg = Some(Fg::Commit),
            KeyCode::Char('a') => self.op("amending", ops::amend_head),
            KeyCode::Char('A') => {
                if !self.changes.iter().any(|c| c.section == Section::Staged) {
                    self.msg = Some(("nothing staged".into(), true));
                } else {
                    self.picking = true;
                    self.tab = Tab::Log;
                    self.log_sel = 1;
                    self.select_log(Movement::Stay, &self.log_rows());
                }
            }
            KeyCode::Char('x') => match c {
                Some(c) if c.section == Section::Untracked => {
                    self.overlay = Some(Overlay::Confirm(Danger::Untracked(c)))
                }
                Some(c) => self.op("discarding", move |r| ops::discard(r, &c)),
                None => {}
            },
            _ => {}
        }
    }

    fn end_picking(&mut self) {
        self.picking = false;
        self.tab = Tab::Status;
    }

    fn handle_log(&mut self, k: KeyEvent) {
        if let Some(movement) = Movement::from_key(k.code) {
            self.select_log(movement, &self.log_rows());
            return;
        }
        let sha = self.selected_commit().map(|c| c.sha.clone());
        match k.code {
            KeyCode::Enter if self.picking => {
                if let Some(sha) = sha {
                    self.end_picking();
                    self.op("amending", move |r| ops::amend_into(r, &sha));
                }
            }
            KeyCode::Enter => {
                if let Some(c) = self.selected_commit().cloned() {
                    self.open_detail(c);
                } else {
                    self.tab = Tab::Status;
                }
            }
            _ if self.picking => {}
            KeyCode::Char('o') if k.modifiers.contains(KeyModifiers::CONTROL) => {
                let Some(c) = self.selected_commit() else {
                    return;
                };
                let hint = prs::number_in(&c.subject).or_else(|| {
                    (c.reach == Reach::Branch)
                        .then(|| self.prs.get(&self.info.branch).map(|(_, n)| *n))
                        .flatten()
                });
                let sha = c.sha.clone();
                let repo = self.repo.clone();
                self.msg = Some(("finding PR…".into(), false));
                self.spawn(move || Msg::Url(prs::for_commit(&repo, &sha, hint)));
            }
            KeyCode::Char('e') => {
                if let Some(sha) = sha {
                    self.fg = Some(Fg::Reword(sha));
                }
            }
            KeyCode::Char('m') => self.show_message = !self.show_message,
            KeyCode::Char('J') => self.rewrite(sha, Edit::Older, "moving", 1),
            KeyCode::Char('K') => self.rewrite(sha, Edit::Newer, "moving", -1),
            KeyCode::Char('s') => self.rewrite(sha, Edit::Squash, "squashing", 0),
            KeyCode::Char('D') => self.rewrite(sha, Edit::Drop, "dropping", 0),
            KeyCode::Char('x') => {
                if let Some(sha) = sha {
                    self.op("uncommitting", move |r| ops::uncommit(r, &sha));
                }
            }
            _ => {}
        }
    }

    fn rewrite(&mut self, sha: Option<String>, edit: Edit, label: &str, delta: isize) {
        let Some(sha) = sha else { return };
        self.follow = Some((self.log_sel as isize + delta).max(1) as usize);
        self.op(label, move |r| ops::rewrite(r, &sha, edit));
    }

    fn open_detail(&mut self, commit: Commit) {
        let sha = commit.sha.clone();
        self.detail = Some(Detail {
            commit,
            files: None,
            sel: 0,
            off: 0,
        });
        let repo = self.repo.clone();
        self.spawn(move || {
            let files = git::commit_files(&repo, &sha);
            Msg::Files(sha, files)
        });
    }

    fn handle_detail(&mut self, k: KeyEvent) {
        let Some(d) = self.detail.as_mut() else {
            return;
        };
        let len = d.files.as_ref().map_or(0, Vec::len);
        match k.code {
            KeyCode::Char('j' | 'l') | KeyCode::Down | KeyCode::Right => {
                d.sel = (d.sel + 1).min(len.saturating_sub(1));
            }
            KeyCode::Char('k' | 'h') | KeyCode::Up | KeyCode::Left => {
                d.sel = d.sel.saturating_sub(1)
            }
            KeyCode::Char('e') => {
                let sha = d.commit.sha.clone();
                self.detail = None;
                self.fg = Some(Fg::Reword(sha));
            }
            _ => {}
        }
    }

    fn handle_overlay(&mut self, o: Overlay, k: KeyEvent) {
        match o {
            Overlay::Help => {}
            Overlay::Prompt(ask, mut buf) => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    let name = buf.trim().to_string();
                    if name.is_empty() {
                        return;
                    }
                    match ask {
                        Ask::NewBranch => {
                            self.op("creating", move |r| ops::create_branch(r, &name))
                        }
                        Ask::NewWorktree => self.new_worktree(name),
                    }
                }
                KeyCode::Backspace => {
                    buf.pop();
                    self.overlay = Some(Overlay::Prompt(ask, buf));
                }
                KeyCode::Char(c) if !c.is_whitespace() => {
                    buf.push(c);
                    self.overlay = Some(Overlay::Prompt(ask, buf));
                }
                _ => self.overlay = Some(Overlay::Prompt(ask, buf)),
            },
            Overlay::Confirm(d) => {
                if !matches!(k.code, KeyCode::Char('y')) {
                    return;
                }
                match d {
                    Danger::Push { .. } => self.op("pushing", ops::push),
                    Danger::Fetch => self.op("fetching", ops::fetch),
                    Danger::Pull(_) => self.op("pulling main", ops::pull_main),
                    Danger::Untracked(c) => {
                        self.op("deleting", move |r| ops::delete_untracked(r, &c))
                    }
                    Danger::Remove {
                        branch,
                        worktree,
                        pr_merged,
                        ..
                    } => self.op("deleting", move |r| {
                        ops::remove(r, branch.as_deref(), worktree.as_deref(), pr_merged)
                    }),
                }
            }
            Overlay::Oplog { mut sel, entries } => match k.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    sel = sel.saturating_sub(1);
                    self.overlay = Some(Overlay::Oplog { sel, entries });
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    sel = (sel + 1).min(entries.len().saturating_sub(1));
                    self.overlay = Some(Overlay::Oplog { sel, entries });
                }
                KeyCode::Enter => self.op("undoing", move |r| ops::undo_to(r, sel)),
                KeyCode::Esc | KeyCode::Char('q') => {}
                _ => self.overlay = Some(Overlay::Oplog { sel, entries }),
            },
        }
    }
}
