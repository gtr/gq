use ratatui::text::Line;
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use super::{App, LRow, Msg, Tab};
use crate::git::{self, Mode, Section, Target};
use crate::{ansi, preview, prs};

const STALE_GRACE: Duration = Duration::from_millis(150);
const DEBOUNCE: Duration = Duration::from_millis(80);
const CACHE_MAX: usize = 64;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct DiffKey {
    epoch: u64,
    target: Target,
    mode: Mode,
    width: u16,
}

type Lines = Rc<[Line<'static>]>;

enum Entry {
    Pending(u64),
    Ready(Lines),
}

pub(super) struct Previews {
    entries: HashMap<DiffKey, Entry>,
    order: VecDeque<DiffKey>,
    next_id: u64,
    generation: Arc<AtomicU64>,
    shown: Option<Target>,
    shown_at: Instant,
    last: Option<(Target, Lines)>,
}

impl Previews {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            next_id: 0,
            generation: Arc::default(),
            shown: None,
            shown_at: Instant::now(),
            last: None,
        }
    }

    fn select(&mut self, target: Option<&Target>) -> bool {
        if self.shown.as_ref() == target {
            return false;
        }
        self.shown = target.cloned();
        self.shown_at = Instant::now();
        self.generation.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn start(&mut self, key: &DiffKey) -> Option<u64> {
        match self.entries.get(key) {
            Some(Entry::Ready(lines)) => {
                self.last = Some((key.target.clone(), lines.clone()));
                None
            }
            Some(Entry::Pending(_)) => None,
            None if self.shown_at.elapsed() < DEBOUNCE => None,
            None => {
                self.next_id += 1;
                self.entries
                    .insert(key.clone(), Entry::Pending(self.next_id));
                Some(self.next_id)
            }
        }
    }

    pub(super) fn finish(&mut self, key: DiffKey, id: u64, lines: Option<Vec<Line<'static>>>) {
        // The same key may have been invalidated and requested again.
        if !matches!(self.entries.get(&key),Some(Entry::Pending(current)) if *current == id) {
            return;
        }
        let Some(lines) = lines else {
            self.entries.remove(&key);
            return;
        };
        self.entries.insert(key.clone(), Entry::Ready(lines.into()));
        self.order.push_back(key);
        if self.order.len() > CACHE_MAX
            && let Some(old) = self.order.pop_front()
        {
            self.entries.remove(&old);
        }
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&Target) -> bool) {
        self.entries.retain(|k, _| keep(&k.target));
        self.order.retain(|k| self.entries.contains_key(k));
        if self.last.as_ref().is_some_and(|(target, _)| !keep(target)) {
            self.last = None;
        }
    }

    fn lines(&self, key: &DiffKey) -> Option<&[Line<'static>]> {
        if let Some(Entry::Ready(lines)) = self.entries.get(key) {
            return Some(lines);
        }
        let (target, lines) = self.last.as_ref()?;
        (*target == key.target || self.shown_at.elapsed() < STALE_GRACE).then_some(lines.as_ref())
    }
}

impl App {
    pub fn preview_target(&self) -> Option<Target> {
        if let Some(d) = &self.detail {
            let (path, _, _) = d.files.as_ref()?.get(d.sel)?;
            return Some(Target::CommitFile(d.commit.sha.clone(), path.clone()));
        }
        match self.tab {
            Tab::Status => {
                let c = self.selected_change()?;
                Some(match c.section {
                    Section::Staged => Target::Index(c.path.clone()),
                    Section::Changed | Section::Conflict => Target::Unstaged(c.path.clone()),
                    Section::Untracked => Target::Untracked(c.path.clone()),
                })
            }
            Tab::Log => match self.log_rows().get(self.log_sel)? {
                LRow::Working => (!self.changes.is_empty()).then_some(Target::AllWorking),
                LRow::Commit(i) if self.show_message && !self.picking => {
                    Some(Target::Message(self.commits[*i].sha.clone()))
                }
                LRow::Commit(i) => Some(Target::Commit(self.commits[*i].sha.clone())),
                LRow::Base => None,
            },
            Tab::Worktrees => {
                let w = self.worktrees.selected()?;
                Some(Target::Tree(w.path.to_string_lossy().into_owned()))
            }
            Tab::Branches => Some(Target::Branch(self.branches.selected()?.name.clone())),
            Tab::Prs => Some(Target::Pr(
                self.pr_list.selected()?.number,
                !self.show_message,
            )),
        }
    }

    fn key(&self, target: Target) -> Option<DiffKey> {
        (self.preview_w > 0).then_some(DiffKey {
            epoch: self.epoch,
            target,
            mode: self.mode,
            width: self.preview_w,
        })
    }

    pub(super) fn ensure_preview(&mut self) {
        let target = self.preview_target();
        if self.previews.select(target.as_ref()) {
            self.scroll = 0;
        }
        let Some(key) = target.and_then(|t| self.key(t)) else {
            return;
        };
        let Some(id) = self.previews.start(&key) else {
            return;
        };
        let gen_live = self.previews.generation.clone();
        let gen_now = gen_live.load(Ordering::Relaxed);
        let repo = self.repo.clone();
        let session = match &key.target {
            Target::Tree(p) => self.sessions.get(Path::new(p)).cloned(),
            _ => None,
        };
        self.spawn(move || {
            let stale = || gen_live.load(Ordering::Relaxed) != gen_now;
            if stale() {
                return Msg::Diff(key, id, None);
            }
            let lines = match &key.target {
                Target::Message(sha) => preview::message(&repo, sha, key.width),
                Target::Tree(p) => preview::worktree(Path::new(p), session.as_ref()),
                Target::Branch(name) => preview::branch(&repo, name),
                Target::Pr(n, diff) => prs::view(&repo, *n, key.width, *diff),
                t => match git::diff(&repo, t, key.mode, key.width, &stale) {
                    Ok(bytes) => ansi::parse(&bytes),
                    Err(e) => vec![Line::raw(format!("{e:#}"))],
                },
            };
            let partial =
                stale() && matches!((&key.target, key.mode), (Target::Commit(_), Mode::Difft));
            Msg::Diff(key, id, (!partial).then_some(lines))
        });
    }

    pub fn preview(&self) -> Option<&[Line<'static>]> {
        self.previews.lines(&self.key(self.preview_target()?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_completion_cannot_replace_a_new_request() {
        let key = DiffKey {
            epoch: 0,
            target: Target::AllWorking,
            mode: Mode::Unified,
            width: 80,
        };
        let mut previews = Previews::new();
        previews.shown_at -= DEBOUNCE;
        let first = previews.start(&key).unwrap();
        assert!(previews.start(&key).is_none());
        previews.retain(|_| false);
        let second = previews.start(&key).unwrap();
        previews.finish(key.clone(), first, Some(vec![Line::raw("old")]));
        assert!(previews.lines(&key).is_none());
        previews.finish(key.clone(), second, Some(vec![Line::raw("new")]));
        assert_eq!(previews.lines(&key).unwrap(), [Line::raw("new")]);
    }
}
