use super::{KEY, LOUD, ago, bold, dim, keys, leader, now, select};
use crate::app::{App, Ask, Danger};
use crate::ops::Entry;
use crate::worktrees::tilde;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

fn modal(f: &mut Frame, title: &str, lines: Vec<Line<'static>>, hint: &str) {
    let area = f.area();
    let w = lines
        .iter()
        .map(Line::width)
        .max()
        .unwrap_or(0)
        .max(hint.width())
        .max(title.width() + 2) as u16
        + 6;
    let h = lines.len() as u16 + 6;
    let r = Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height.saturating_sub(h) / 2,
        width: w.min(area.width),
        height: h.min(area.height),
    };
    f.render_widget(Clear, r);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Plain)
        .title(format!(" {title} "))
        .title_style(Style::default().fg(KEY).add_modifier(Modifier::BOLD));
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = Rect {
        x: inner.x + 2,
        width: inner.width.saturating_sub(4),
        y: inner.y + 1,
        ..inner
    };
    let mut all = lines;
    all.push(Line::raw(""));
    all.push(Line::styled(hint.to_string(), dim()));
    f.render_widget(Paragraph::new(all), inner);
}

pub(super) fn help(f: &mut Frame, app: &App) {
    let mut pairs = keys(app);
    pairs.extend([
        ("tab", "switch tab"),
        ("1-5", "jump to a tab"),
        ("^d/^u", "scroll diff"),
        ("U", "undo history"),
        ("r", "fetch"),
        ("p", "pull main"),
        ("P", "push"),
    ]);
    let lines = pairs
        .into_iter()
        .map(|(k, l)| {
            Line::from(vec![
                Span::styled(format!("{k:>6}  "), Style::default().fg(KEY)),
                Span::raw(l),
            ])
        })
        .collect();
    modal(f, "keys", lines, "any key closes");
}

pub(super) fn oplog(f: &mut Frame, sel: usize, entries: &[Entry]) {
    let t = now();
    let width = entries
        .iter()
        .map(|e| e.label.width())
        .max()
        .unwrap_or(0)
        .max(30)
        + 10;
    let lines = entries
        .iter()
        .enumerate()
        .rev()
        .take(20)
        .map(|(i, e)| {
            let line = leader(
                vec![Span::raw(e.label.clone())],
                vec![Span::styled(ago(t - e.time as i64), dim())],
                width,
            );
            select(line, i == sel, width as u16)
        })
        .collect();
    modal(f, "undo history", lines, "↵ undo back to here   esc close");
}

pub(super) fn prompt(f: &mut Frame, ask: Ask, buf: &str) {
    let (title, label, hint) = match ask {
        Ask::NewBranch => ("new branch", "branch off here", "↵ create   esc cancel"),
        Ask::NewWorktree => (
            "new worktree",
            "branch name (creates a sibling directory)",
            "↵ create   esc cancel",
        ),
    };
    let lines = vec![
        Line::styled(label, dim()),
        Line::raw(""),
        Line::from(vec![
            Span::styled(buf.to_string(), bold()),
            Span::styled("▏", Style::default().fg(KEY)),
            Span::raw(" ".repeat(36usize.saturating_sub(buf.width()))),
        ]),
    ];
    modal(f, title, lines, hint);
}

pub(super) fn confirm(f: &mut Frame, d: &Danger) {
    let loud = Style::default().fg(LOUD);
    let (title, lines) = match d {
        Danger::Push {
            branch,
            target,
            commits,
        } => {
            let mut lines = vec![Line::from(vec![
                Span::styled("PUSH", bold()),
                Span::styled(" __ ", dim()),
                Span::raw(format!("{branch} → {target}")),
            ])];
            if let Some(n) = commits {
                lines.push(Line::from(vec![
                    Span::styled("COMMITS", bold()),
                    Span::styled(" _ ", dim()),
                    Span::raw(n.to_string()),
                ]));
            }
            lines.push(Line::raw(""));
            lines.push(Line::styled("a push can't be undone", loud));
            ("push?", lines)
        }
        Danger::Fetch => ("fetch?", vec![Line::raw("fetch all remotes and prune")]),
        Danger::Pull(main) => (
            "pull?",
            vec![Line::raw(format!("fetch {main} and fast-forward it"))],
        ),
        Danger::Untracked(c) => (
            "delete untracked?",
            vec![
                Line::raw(c.path.clone()),
                Line::raw(""),
                Line::styled("this can't be undone", loud),
            ],
        ),
        Danger::Remove {
            branch,
            worktree,
            dirty,
            pr_merged,
        } => {
            let mut lines = Vec::new();
            if let Some(b) = branch {
                lines.push(Line::from(vec![
                    Span::styled("BRANCH", bold()),
                    Span::styled(" ____ ", dim()),
                    Span::raw(b.clone()),
                    Span::styled(if *pr_merged { "  PR merged" } else { "" }, dim()),
                ]));
            }
            if let Some(w) = worktree {
                lines.push(Line::from(vec![
                    Span::styled("WORKTREE", bold()),
                    Span::styled(" __ ", dim()),
                    Span::raw(tilde(w)),
                ]));
            }
            lines.push(Line::raw(""));
            if *dirty > 0 {
                lines.push(Line::styled(
                    format!("{dirty} uncommitted files in the worktree will be lost"),
                    loud,
                ));
            }
            if branch.is_some() {
                lines.push(Line::styled("u restores the branch and worktree", dim()));
            } else {
                lines.push(Line::styled("this can't be undone", loud));
            }
            let title = match (branch, worktree) {
                (Some(_), Some(_)) => "delete branch and worktree?",
                (Some(_), None) => "delete branch?",
                _ => "remove worktree?",
            };
            (title, lines)
        }
    };
    let verb = match d {
        Danger::Push { .. } => "y push   any other key cancels",
        Danger::Fetch => "y fetch   any other key cancels",
        Danger::Pull(_) => "y pull   any other key cancels",
        _ => "y delete   any other key cancels",
    };
    modal(f, title, lines, verb);
}
