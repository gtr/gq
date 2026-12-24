use super::{
    ADD, CHANGED, DEL, KEY, Row, ago, bold, dim, faint, leader, now, render_preview,
    rows_with_stars, select, split, stars, with_total,
};
use crate::app::{App, list::List};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

fn pr_style(state: &str) -> Style {
    match state {
        "open" => Style::default().fg(ADD),
        _ => dim(),
    }
}

fn empty_list<T>(f: &mut Frame, area: Rect, list: &List<T>, empty: &str, loading: &str) -> bool {
    if !list.items().is_empty() {
        return false;
    }
    stars(f, area, if list.loaded() { empty } else { loading });
    true
}

fn list_lines<T>(list: &mut List<T>, rows: Rect, render: impl Fn(&T) -> Row) -> Vec<Line<'static>> {
    list.visible(rows.height as usize)
        .map(|(selected, item)| {
            let (left, right) = render(item);
            select(
                leader(left, right, rows.width as usize),
                selected,
                rows.width,
            )
        })
        .collect()
}

pub(super) fn branches(f: &mut Frame, area: Rect, app: &mut App) {
    if empty_list(f, area, &app.branches, "no branches", "reading…") {
        app.preview_w = 0;
        return;
    }
    let (list, preview) = split(area, app.branches.items().len());
    let with_wt = app
        .branches
        .items()
        .iter()
        .filter(|b| !b.worktree.is_empty())
        .count();
    let total = (
        vec![Span::styled(
            format!("{} branches", app.branches.items().len()),
            bold(),
        )],
        vec![Span::styled(format!("{with_wt} in worktrees"), dim())],
    );
    let rows = with_total(f, list, total);
    let t = now();
    let lines = list_lines(&mut app.branches, rows, |b| {
        let mut right = Vec::new();
        if !b.track.is_empty() {
            let style = if b.track.contains('↑') {
                Style::default().fg(CHANGED)
            } else {
                dim()
            };
            right.push(Span::styled(b.track.clone(), style));
        }
        if let Some((state, n)) = app.prs.get(&b.name) {
            if !right.is_empty() {
                right.push(Span::raw("  "));
            }
            right.push(Span::styled(format!("#{n} {state}"), pr_style(state)));
        }
        let marker = if b.current {
            Span::styled("● ", Style::default().fg(CHANGED))
        } else if !b.worktree.is_empty() {
            Span::styled("◇ ", dim())
        } else {
            Span::styled("○ ", faint())
        };
        let left = vec![
            Span::styled(format!("{:>4} ", ago(t - b.time)), dim()),
            marker,
            Span::raw(b.name.clone()),
        ];
        (left, right)
    });
    rows_with_stars(f, rows, lines);
    render_preview(f, preview, app);
}

pub(super) fn prs(f: &mut Frame, area: Rect, app: &mut App) {
    if empty_list(
        f,
        area,
        &app.pr_list,
        "no open pull requests",
        "asking github…",
    ) {
        app.preview_w = 0;
        return;
    }
    let (list, preview) = split(area, app.pr_list.items().len() + 3);
    let mine = app.pr_list.items().iter().filter(|p| p.mine).count();
    let total = (
        vec![Span::styled(format!("{mine} mine"), bold())],
        vec![Span::styled(
            format!("{} to review", app.pr_list.items().len() - mine),
            dim(),
        )],
    );
    let rows = with_total(f, list, total);
    let lines = list_lines(&mut app.pr_list, rows, |p| {
        let mut right = Vec::new();
        let (mark, style) = match p.checks.as_str() {
            "pass" => ("✓", Style::default().fg(ADD)),
            "fail" => ("✗", Style::default().fg(DEL)),
            "pending" => ("•", Style::default().fg(CHANGED)),
            _ => (" ", dim()),
        };
        match p.review.as_str() {
            "approved" => right.push(Span::styled("approved", Style::default().fg(ADD))),
            "changes requested" => right.push(Span::styled("changes", Style::default().fg(DEL))),
            _ if p.draft => right.push(Span::styled("draft", faint())),
            _ => right.push(Span::styled("waiting", faint())),
        }
        right.push(Span::raw(" "));
        right.push(Span::styled(mark, style));
        let mut left = vec![Span::styled(
            format!("{:>6} ", format!("#{}", p.number)),
            dim(),
        )];
        if !p.mine {
            left.push(Span::styled(
                format!("{} · ", p.author),
                Style::default().fg(KEY),
            ));
        }
        left.push(Span::styled(
            p.title.clone(),
            if p.draft { dim() } else { Style::default() },
        ));
        (left, right)
    });
    rows_with_stars(f, rows, lines);
    render_preview(f, preview, app);
}

pub(super) fn worktrees(f: &mut Frame, area: Rect, app: &mut App) {
    if empty_list(f, area, &app.worktrees, "no worktrees", "reading…") {
        app.preview_w = 0;
        return;
    }
    let (list, preview) = split(area, app.worktrees.items().len());
    let t = now();
    let open = app
        .worktrees
        .items()
        .iter()
        .filter(|w| app.prs.get(&w.branch).is_some_and(|(s, _)| s == "open"))
        .count();
    let today = app
        .worktrees
        .items()
        .iter()
        .filter(|w| {
            app.sessions
                .get(&w.path)
                .is_some_and(|s| t - s.time < 86_400)
        })
        .count();
    let total = (
        vec![Span::styled(
            format!("{} worktrees", app.worktrees.items().len()),
            bold(),
        )],
        vec![Span::styled(
            if app.sessions.is_empty() {
                format!("{open} open PRs")
            } else {
                format!("{open} open PRs · {today} sessions today")
            },
            dim(),
        )],
    );
    let rows = with_total(f, list, total);
    let lines = list_lines(&mut app.worktrees, rows, |w| {
        let here = w.path == app.repo.root;
        let mut right = Vec::new();
        if let Some((state, n)) = app.prs.get(&w.branch) {
            right.push(Span::styled(format!("#{n} {state}"), pr_style(state)));
        }
        if let Some(s) = app.sessions.get(&w.path) {
            if !right.is_empty() {
                right.push(Span::raw("  "));
            }

            let style = if t - s.time < 3600 {
                Style::default().fg(KEY)
            } else {
                dim()
            };
            let name = s.agent.program();
            right.push(Span::styled(format!("{name} {}", ago(t - s.time)), style));
        }
        let when = if w.time > 0 {
            ago(t - w.time)
        } else {
            String::new()
        };
        let left = vec![
            Span::styled(format!("{when:>4} "), dim()),
            if here {
                Span::styled("● ", Style::default().fg(CHANGED))
            } else {
                Span::styled("○ ", faint())
            },
            Span::raw(w.branch.clone()),
        ];
        (left, right)
    });
    rows_with_stars(f, rows, lines);
    render_preview(f, preview, app);
}
