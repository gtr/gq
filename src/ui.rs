mod dialogs;
mod lists;
use crate::app::list::{List, scrolled};
use std::env;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, TimeZone};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::app::{App, Detail, LRow, Overlay, SRow, TABS, Tab};
use crate::git::{Change, Mode, Reach, Section, Target};

type Row = (Vec<Span<'static>>, Vec<Span<'static>>);

const DIM: Color = Color::DarkGray;
const KEY: Color = Color::Cyan;
const LOUD: Color = Color::Magenta;
const ADD: Color = Color::Green;
const DEL: Color = Color::Red;
const CHANGED: Color = Color::Yellow;

const GUTTER: u16 = 2;
const GAP: u16 = 1;
const LIST_MIN_ROWS: u16 = 4;

fn faint() -> Style {
    static DARK: OnceLock<bool> = OnceLock::new();
    let dark = *DARK.get_or_init(|| {
        env::var("COLORFGBG")
            .ok()
            .and_then(|s| s.rsplit(';').next()?.parse::<u8>().ok())
            .is_none_or(|bg| !matches!(bg, 7 | 15))
    });
    Style::default().fg(Color::Indexed(if dark { 239 } else { 251 }))
}

fn dim() -> Style {
    Style::default().fg(DIM)
}

fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let [head, rule, body, foot, tabs] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());

    header(f, inset(head), app);
    f.render_widget(
        Paragraph::new(Span::styled("─".repeat(rule.width as usize), faint())),
        rule,
    );
    let body = Rect {
        y: body.y + 1,
        height: body.height.saturating_sub(2),
        ..inset(body)
    };
    if app.detail.is_some() {
        detail(f, body, app);
    } else {
        match app.tab {
            Tab::Status => status(f, body, app),
            Tab::Log => log(f, body, app),
            Tab::Worktrees => lists::worktrees(f, body, app),
            Tab::Branches => lists::branches(f, body, app),
            Tab::Prs => lists::prs(f, body, app),
        }
    }
    footer(f, inset(foot), app);
    tab_bar(f, inset(tabs), app);
    match &app.overlay {
        Some(Overlay::Help) => dialogs::help(f, app),
        Some(Overlay::Oplog { sel, entries }) => dialogs::oplog(f, *sel, entries),
        Some(Overlay::Confirm(c)) => dialogs::confirm(f, c),
        Some(Overlay::Prompt(ask, buf)) => dialogs::prompt(f, *ask, buf),
        None => {}
    }
}

fn inset(r: Rect) -> Rect {
    Rect {
        x: r.x + GUTTER,
        width: r.width.saturating_sub(GUTTER * 2),
        ..r
    }
}

fn split(area: Rect, rows: usize) -> (Rect, Rect) {
    let cap = (area.height * 2 / 5).max(LIST_MIN_ROWS);
    let list_h = u16::try_from(rows)
        .unwrap_or(u16::MAX)
        .clamp(LIST_MIN_ROWS, cap)
        .min(area.height.saturating_sub(GAP + 3));
    let preview = Rect {
        height: area.height.saturating_sub(list_h + GAP),
        ..area
    };
    let list = Rect {
        y: area.y + area.height - list_h,
        height: list_h,
        ..area
    };
    (list, preview)
}

fn header(f: &mut Frame, area: Rect, app: &App) {
    let (left, right): (Vec<Span<'static>>, Line) = if let Some(d) = &app.detail {
        (
            vec![Span::styled(d.commit.subject.clone(), bold())],
            Line::styled(d.commit.short.clone(), dim()),
        )
    } else {
        let title = vec![
            Span::styled(app.info.branch.clone(), bold()),
            Span::styled(format!("  {}", app.repo.name()), dim()),
        ];
        let right = if app.picking {
            Line::styled("amend into which commit?", Style::default().fg(KEY))
        } else {
            match app.tab {
                Tab::Status => Line::styled(status_counts(app), dim()),
                Tab::Log => Line::styled(
                    app.info
                        .base
                        .as_ref()
                        .map(|b| format!("{} ahead · {} behind {}", b.ahead, b.behind, b.name))
                        .unwrap_or_default(),
                    dim(),
                ),
                Tab::Worktrees => list_count(&app.worktrees, "worktrees", ""),
                Tab::Branches => list_count(&app.branches, "branches", ""),
                Tab::Prs => list_count(&app.pr_list, "open", "asking github…"),
            }
        };
        (title, right)
    };
    let room = (area.width as usize).saturating_sub(right.width() + 2);
    f.render_widget(Paragraph::new(Line::from(clip(left, room))), area);
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), area);
}

fn list_count<T>(list: &List<T>, label: &str, loading: &'static str) -> Line<'static> {
    if list.loaded() {
        Line::styled(format!("{} {label}", list.items().len()), dim())
    } else {
        Line::styled(loading, dim())
    }
}

fn status_counts(app: &App) -> String {
    let n = |s: Section| app.changes.iter().filter(|c| c.section == s).count();
    let parts: Vec<String> = [
        (Section::Conflict, "conflicts"),
        (Section::Staged, "staged"),
        (Section::Changed, "changed"),
        (Section::Untracked, "untracked"),
    ]
    .iter()
    .filter(|(s, _)| n(*s) > 0)
    .map(|(s, name)| format!("{} {name}", n(*s)))
    .collect();
    if parts.is_empty() && app.loaded {
        "clean".into()
    } else {
        parts.join(" · ")
    }
}

fn status(f: &mut Frame, area: Rect, app: &mut App) {
    if app.changes.is_empty() {
        app.preview_w = 0;
        let msg = if app.loaded { "clean" } else { "reading…" };
        stars(f, area, msg);
        return;
    }
    let rows = app.status_rows();
    let (list, preview) = split(area, rows.len() + 3);
    let rows_area = with_total(f, list, status_total(app));
    app.status_off = scrolled(app.status_sel, app.status_off, rows_area.height as usize);
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(app.status_off)
        .take(rows_area.height as usize)
        .map(|(i, r)| match r {
            SRow::Header(s) => section_header(*s),
            SRow::File(c) => select(
                change_row(&app.changes[*c], list.width as usize),
                i == app.status_sel,
                list.width,
            ),
        })
        .collect();
    rows_with_stars(f, rows_area, lines);
    render_preview(f, preview, app);
}

fn status_total(app: &App) -> Row {
    let (a, d) = app.changes.iter().fold((0, 0), |(x, y), c| {
        (x + c.add.unwrap_or(0), y + c.del.unwrap_or(0))
    });
    (
        vec![Span::styled(files(app.changes.len() as u32), bold())],
        counts(Some(a), Some(d), true),
    )
}

fn with_total(f: &mut Frame, area: Rect, total: Row) -> Rect {
    if area.height < 4 {
        return area;
    }
    let width = area.width as usize;
    let foot = Rect {
        y: area.y + area.height - 2,
        height: 2,
        ..area
    };
    f.render_widget(
        Paragraph::new(vec![
            Line::styled("─".repeat(width), faint()),
            leader(total.0, total.1, width),
        ]),
        foot,
    );
    Rect {
        height: area.height - 3,
        ..area
    }
}

fn rows_with_stars(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    let used = lines.len() as u16;
    f.render_widget(Paragraph::new(lines), area);
    if used + 2 < area.height {
        let rest = Rect {
            y: area.y + used + 1,
            height: area.height - used - 1,
            ..area
        };
        starfield(f, rest, 3, faint());
    }
}

fn section_header(s: Section) -> Line<'static> {
    let name = match s {
        Section::Conflict => "conflicts",
        Section::Staged => "staged",
        Section::Changed => "changed",
        Section::Untracked => "untracked",
    };
    let label = if s == Section::Conflict {
        Style::default().fg(LOUD)
    } else {
        dim()
    };
    Line::from(vec![
        Span::styled("── ", faint()),
        Span::styled(name, label),
        Span::styled(" ──", faint()),
    ])
}

fn subject(s: &str) -> Vec<Span<'static>> {
    let prefix = s.split_once(": ").filter(|(p, _)| {
        let kind = p.split('(').next().unwrap_or(p).trim_end_matches('!');
        !kind.is_empty() && kind.chars().all(|c| c.is_ascii_lowercase()) && !p.contains(' ')
    });
    match prefix {
        Some((p, rest)) => vec![
            Span::styled(format!("{p}: "), dim()),
            Span::raw(rest.to_string()),
        ],
        None => vec![Span::raw(s.to_string())],
    }
}

fn change_row(c: &Change, width: usize) -> Line<'static> {
    let code_style = match (c.section, c.code) {
        (Section::Conflict, _) => Style::default().fg(LOUD).add_modifier(Modifier::BOLD),
        (_, 'D') => Style::default().fg(DEL),
        (_, 'A' | '?') => Style::default().fg(ADD),
        (_, 'M' | 'R' | 'C') => Style::default().fg(CHANGED),
        _ => dim(),
    };
    let (dir, base) = match c.path.trim_end_matches('/').rfind('/') {
        Some(i) => (&c.path[..=i], &c.path[i + 1..]),
        None => ("", c.path.as_str()),
    };
    let left = vec![
        Span::styled(format!("{} ", c.code), code_style),
        Span::styled(dir.to_string(), dim()),
        Span::raw(base.to_string()),
    ];
    leader(
        left,
        counts(c.add, c.del, c.section != Section::Untracked),
        width,
    )
}

fn counts(add: Option<u32>, del: Option<u32>, known: bool) -> Vec<Span<'static>> {
    match (add, del) {
        (Some(a), Some(d)) => {
            let tint = |n: u32, c: Color| {
                if n == 0 {
                    faint()
                } else {
                    Style::default().fg(c)
                }
            };
            vec![
                Span::styled(format!("+{a}"), tint(a, ADD)),
                Span::raw(" "),
                Span::styled(format!("−{d}"), tint(d, DEL)),
            ]
        }
        _ if known => vec![Span::styled("bin", dim())],
        _ => Vec::new(),
    }
}

fn leader(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let rw: usize = right.iter().map(Span::width).sum();
    let room = width.saturating_sub(if rw > 0 { rw + 4 } else { 0 });
    let mut spans = clip(left, room);
    let lw: usize = spans.iter().map(Span::width).sum();
    if rw > 0 {
        let dots = width.saturating_sub(lw + rw + 2);
        spans.push(Span::raw(" "));
        spans.push(Span::styled(".".repeat(dots), faint()));
        spans.push(Span::raw(" "));
        spans.extend(right);
    }
    Line::from(spans)
}

fn clip(spans: Vec<Span<'static>>, room: usize) -> Vec<Span<'static>> {
    let total: usize = spans.iter().map(Span::width).sum();
    if total <= room {
        return spans;
    }
    let mut out = Vec::new();
    let mut used = 0;
    for s in spans {
        let mut text = String::new();
        for ch in s.content.chars() {
            let w = ch.width().unwrap_or(0);
            if used + w + 1 > room {
                text.push('…');
                out.push(Span::styled(text, s.style));
                return out;
            }
            used += w;
            text.push(ch);
        }
        out.push(Span::styled(text, s.style));
    }
    out
}

fn truncate(s: &str, room: usize) -> String {
    if s.width() <= room {
        return s.to_string();
    }
    clip(vec![Span::raw(s.to_string())], room)
        .into_iter()
        .map(|s| s.content.into_owned())
        .collect()
}

fn select(line: Line<'static>, on: bool, width: u16) -> Line<'static> {
    if !on {
        return line;
    }
    let w = line.width();
    let bar = Style::default().add_modifier(Modifier::REVERSED);
    let mut spans: Vec<Span> = line
        .spans
        .into_iter()
        .map(|s| {
            let keep = s.style.add_modifier & Modifier::BOLD;
            Span::styled(s.content, bar.add_modifier(keep))
        })
        .collect();
    spans.push(Span::styled(
        " ".repeat((width as usize).saturating_sub(w)),
        Style::default().add_modifier(Modifier::REVERSED),
    ));
    Line::from(spans)
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn ago(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..60 => "now".into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        86400..1_209_600 => format!("{}d", s / 86400),
        1_209_600..5_184_000 => format!("{}w", s / 604_800),
        5_184_000..31_536_000 => format!("{}mo", s / 2_592_000),
        _ => format!("{}y", s / 31_536_000),
    }
}

fn files(n: u32) -> String {
    if n == 1 {
        "1 file".into()
    } else {
        format!("{n} files")
    }
}

fn log(f: &mut Frame, area: Rect, app: &mut App) {
    let rows = app.log_rows();
    let (list, preview) = split(area, rows.len());
    app.log_off = scrolled(app.log_sel, app.log_off, list.height as usize);
    let t = now();
    let width = list.width as usize;
    let base_name = app
        .info
        .base
        .as_ref()
        .map(|b| b.name.clone())
        .unwrap_or_default();
    let lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(app.log_off)
        .take(list.height as usize)
        .map(|(i, r)| {
            let line = match r {
                LRow::Working => {
                    let n = app.changes.len() as u32;
                    let style = if app.picking { dim() } else { Style::default() };
                    let right = if n == 0 {
                        "clean".to_string()
                    } else {
                        files(n)
                    };
                    leader(
                        vec![
                            Span::styled(" now ", dim()),
                            Span::styled("◌ working tree", style),
                        ],
                        vec![Span::styled(right, dim())],
                        width,
                    )
                }
                LRow::Commit(c) => {
                    let commit = &app.commits[*c];
                    let dot = match commit.reach {
                        Reach::Remote => ADD,
                        Reach::Local => Color::LightGreen,
                        Reach::Branch => CHANGED,
                    };
                    let mut left = vec![
                        Span::styled(format!("{:>4} ", ago(t - commit.time)), dim()),
                        Span::styled("● ", Style::default().fg(dot)),
                        Span::styled(
                            format!("{} ", commit.short),
                            Style::default().fg(Color::Yellow),
                        ),
                    ];
                    left.extend(subject(&commit.subject));
                    leader(left, Vec::new(), width)
                }
                LRow::Base => Line::styled(format!("     ┄ {base_name}"), dim()),
            };
            select(line, i == app.log_sel, list.width)
        })
        .collect();
    f.render_widget(Paragraph::new(lines), list);
    if app.preview_target().is_none() && matches!(rows.get(app.log_sel), Some(LRow::Working)) {
        app.preview_w = 0;
        stars(f, preview, "clean");
    } else {
        render_preview(f, preview, app);
    }
}

fn detail_credits(f: &mut Frame, credits: Rect, d: &Detail) {
    let date = Local
        .timestamp_opt(d.commit.time, 0)
        .single()
        .map(|t| t.format("%a %-d %b %Y %H:%M").to_string())
        .unwrap_or_default();
    let parents: Vec<String> = d
        .commit
        .parents
        .iter()
        .map(|p| p[..p.len().min(7)].to_string())
        .collect();
    let nfiles = d
        .files
        .as_ref()
        .map(|v| v.len().to_string())
        .unwrap_or_else(|| "…".into());
    let half = credits.width / 2;
    let cells = [
        ("AUTHOR", d.commit.author.clone(), 0, 0),
        ("DATE", date, half, 0),
        (
            "PARENT",
            if parents.is_empty() {
                "none".into()
            } else {
                parents.join(" ")
            },
            0,
            1,
        ),
        ("FILES", nfiles, half, 1),
    ];
    for (label, value, x, y) in cells {
        let r = Rect {
            x: credits.x + x,
            y: credits.y + y,
            width: half,
            height: 1,
        };
        let line = Line::from(vec![
            Span::styled(label, bold()),
            Span::styled(format!(" {} ", "_".repeat(10 - label.len())), dim()),
            Span::raw(value),
        ]);
        f.render_widget(Paragraph::new(line), r);
    }
}

fn detail(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(d) = app.detail.as_mut() else { return };
    let [credits, _, rest] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Min(1),
    ])
    .areas(area);
    detail_credits(f, credits, d);
    let (list, preview) = split(rest, d.files.as_ref().map_or(1, Vec::len) + 2);
    let width = list.width as usize;
    let Some(files_v) = d.files.as_deref() else {
        f.render_widget(Paragraph::new(Span::styled("reading…", dim())), list);
        return;
    };
    let rows_h = (list.height as usize).saturating_sub(2);
    d.off = scrolled(d.sel, d.off, rows_h);
    let digits = files_v.len().to_string().len();
    let mut lines: Vec<Line> = files_v
        .iter()
        .enumerate()
        .skip(d.off)
        .take(rows_h)
        .map(|(i, (path, a, del))| {
            let left = vec![
                Span::styled(format!("{:>digits$} ", i + 1), dim()),
                Span::raw(path.clone()),
            ];
            select(
                leader(left, counts(*a, *del, true), width),
                i == d.sel,
                list.width,
            )
        })
        .collect();
    let (ta, td) = files_v.iter().fold((0, 0), |(x, y), (_, a, d)| {
        (x + a.unwrap_or(0), y + d.unwrap_or(0))
    });
    lines.resize(rows_h.min(files_v.len()), Line::raw(""));
    lines.push(Line::styled("─".repeat(width), faint()));
    lines.push(leader(
        vec![
            Span::raw(format!("{:>digits$} ", "")),
            Span::styled(files(files_v.len() as u32), bold()),
        ],
        counts(Some(ta), Some(td), true),
        width,
    ));
    f.render_widget(Paragraph::new(lines), list);
    render_preview(f, preview, app);
}

fn render_preview(f: &mut Frame, area: Rect, app: &mut App) {
    app.preview_w = area.width;
    app.preview_h = area.height;
    match app.preview() {
        Some([]) => stars(f, area, "no textual changes"),
        Some(lines) => {
            let visible: Vec<Line> = lines
                .iter()
                .skip(app.scroll)
                .take(area.height as usize)
                .cloned()
                .collect();
            let prose = matches!(
                app.preview_target(),
                Some(
                    Target::Tree(_) | Target::Branch(_) | Target::Message(_) | Target::Pr(_, false)
                )
            );
            if prose {
                rows_with_stars(f, area, visible);
            } else {
                f.render_widget(Paragraph::new(visible), area);
            }
        }
        None if app.preview_target().is_some() => stars(f, area, "…"),
        None => stars(f, area, ""),
    }
}

fn starfield(f: &mut Frame, area: Rect, density: u32, style: Style) {
    let lines: Vec<Line> = (0..area.height)
        .map(|y| {
            let gy = u32::from(area.y + y);
            let row: String = (0..area.width)
                .map(|x| {
                    let gx = u32::from(area.x + x);
                    let h = (gx.wrapping_mul(73_856_093) ^ gy.wrapping_mul(19_349_663))
                        .wrapping_mul(2_654_435_761)
                        >> 7;
                    let v = h % 1000;
                    if v < density * 2 / 25 {
                        '✦'
                    } else if v < density * 6 / 25 {
                        '⋆'
                    } else if v < density {
                        '·'
                    } else {
                        ' '
                    }
                })
                .collect();
            Line::styled(row, style)
        })
        .collect();
    f.render_widget(Paragraph::new(lines), area);
}

fn stars(f: &mut Frame, area: Rect, msg: &str) {
    starfield(f, area, 25, dim());
    if msg.is_empty() {
        return;
    }
    let w = msg.width() as u16 + 4;
    let r = Rect {
        x: area.x + area.width.saturating_sub(w) / 2,
        y: area.y + area.height / 2,
        width: w.min(area.width),
        height: 1.min(area.height),
    };
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(Span::styled(msg, dim())).alignment(Alignment::Center),
        r,
    );
}

fn keys(app: &App) -> Vec<(&'static str, &'static str)> {
    let diff = match (app.mode, app.alternate) {
        (Mode::Unified, Mode::External) => "external",
        (Mode::Unified, Mode::Difft) => "difft",
        (Mode::Unified, Mode::Unified) => "diff setup",
        _ => "git",
    };
    if app.detail.is_some() {
        return vec![
            ("j/k", "file"),
            ("^d/^u", "scroll"),
            ("e", "reword"),
            ("v", diff),
            ("esc", "back"),
        ];
    }
    if app.picking {
        return vec![("↵", "amend into"), ("j/k", "move"), ("esc", "cancel")];
    }
    match app.tab {
        Tab::Status => vec![
            ("space", "stage"),
            ("c", "commit"),
            ("p", "pull main"),
            ("a", "amend"),
            ("A", "amend into…"),
            ("x", "discard"),
            ("y", "copy path"),
            ("↵", "edit"),
            ("v", diff),
            ("u", "undo"),
            ("?", "keys"),
            ("q", "quit"),
        ],
        Tab::Log => vec![
            ("↵", "open"),
            ("m", if app.show_message { "diff" } else { "message" }),
            ("^o", "open PR"),
            ("e", "reword"),
            ("J/K", "move"),
            ("s", "squash"),
            ("D", "drop"),
            ("x", "uncommit"),
            ("v", diff),
            ("u", "undo"),
            ("?", "keys"),
            ("q", "quit"),
        ],
        Tab::Worktrees => vec![
            ("↵", "switch to"),
            ("^o", "resume agent"),
            ("y", "copy resume cmd"),
            ("a", "new worktree"),
            ("R", "rebase all onto main"),
            ("D", "delete"),
            ("?", "keys"),
            ("q", "quit"),
        ],
        Tab::Branches => vec![
            ("↵", "switch"),
            ("a", "new branch"),
            ("w", "worktree"),
            ("D", "delete"),
            ("?", "keys"),
            ("q", "quit"),
        ],
        Tab::Prs => vec![
            ("↵", "check out"),
            (
                "m",
                if app.show_message {
                    "diff"
                } else {
                    "description"
                },
            ),
            ("r", "refresh"),
            ("?", "keys"),
            ("q", "quit"),
        ],
    }
}

fn footer(f: &mut Frame, area: Rect, app: &App) {
    let pairs: Vec<(&str, &str)> = if app.overlay.is_some() {
        Vec::new()
    } else {
        let all = keys(app);
        let n = all.len();
        all.into_iter()
            .enumerate()
            .filter(|(i, (k, _))| *i < 4 || *k == "?" || (*i + 1 == n && n <= 6))
            .map(|(_, p)| p)
            .collect()
    };
    let mut spans = Vec::new();
    for (k, label) in &pairs {
        spans.push(Span::styled(*k, Style::default().fg(KEY)));
        spans.push(Span::styled(format!(" {label}   "), dim()));
    }
    let keys_w: usize = spans.iter().map(Span::width).sum();
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    let right = if let Some(b) = &app.busy {
        Span::styled(format!("{b}…"), Style::default().fg(KEY))
    } else if let Some((m, err)) = &app.msg {
        Span::styled(
            m.clone(),
            if *err {
                Style::default().fg(LOUD)
            } else {
                dim()
            },
        )
    } else {
        return;
    };
    let room = (area.width as usize).saturating_sub(keys_w + 2);
    if room >= 12 {
        let text = truncate(&right.content, room);
        f.render_widget(
            Paragraph::new(Span::styled(text, right.style)).alignment(Alignment::Right),
            area,
        );
    }
}

fn tab_bar(f: &mut Frame, area: Rect, app: &App) {
    let mut spans = Vec::new();
    for (tab, name) in TABS {
        let on = tab == app.tab;
        let count = match tab {
            Tab::Status => app.changes.len(),
            Tab::Log => app.info.base.as_ref().map_or(0, |b| b.ahead as usize),
            Tab::Branches => app.branches.items().len(),
            Tab::Worktrees => app.worktrees.items().len(),
            Tab::Prs => app.pr_list.items().len(),
        };
        let count = if count > 0 {
            format!(" {count}")
        } else {
            String::new()
        };
        if on {
            let bar = Style::default().add_modifier(Modifier::REVERSED);
            spans.push(Span::styled(
                format!(" {name}"),
                bar.add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(format!("{count} "), bar));
        } else {
            spans.push(Span::styled(format!(" {name}"), dim()));
            spans.push(Span::styled(format!("{count} "), faint()));
        }
        spans.push(Span::styled(" ", faint()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);

    let mut badge = Vec::new();
    if let Some((name, ahead, behind)) = &app.info.upstream {
        if *ahead > 0 && *behind > 0 {
            badge.push(Span::styled(
                format!("⚠ diverged from {name}"),
                Style::default().fg(LOUD),
            ));
        } else if *ahead > 0 {
            badge.push(Span::styled(format!("↑{ahead} unpushed"), dim()));
        } else if *behind > 0 {
            badge.push(Span::styled(format!("↓{behind} behind"), dim()));
        }
    }
    if let Some(t) = app.info.fetched {
        let secs = SystemTime::now()
            .duration_since(t)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        if !badge.is_empty() {
            badge.push(Span::styled(" · ", dim()));
        }
        let when = ago(secs);
        let when = if when == "now" {
            "just now".to_string()
        } else {
            format!("{when} ago")
        };
        badge.push(Span::styled(format!("✓ fetched {when}"), dim()));
    }
    f.render_widget(
        Paragraph::new(Line::from(badge)).alignment(Alignment::Right),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leader_fills_and_clips() {
        let l = leader(vec![Span::raw("abc")], vec![Span::raw("+1")], 12);
        assert_eq!(l.to_string(), "abc ..... +1");
        let l = leader(
            vec![Span::raw("a-very-long-name")],
            vec![Span::raw("+1")],
            12,
        );
        assert!(l.to_string().contains('…'));
    }

    #[test]
    fn ages() {
        assert_eq!(ago(5), "now");
        assert_eq!(ago(7200), "2h");
        assert_eq!(ago(3 * 86400), "3d");
    }
}
