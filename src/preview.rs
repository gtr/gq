use std::mem::take;
use std::path::Path;
use std::process::Command;

use chrono::{Local, TimeZone};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::ansi;
use crate::git::Repo;
use crate::md;
use crate::sessions::Session;
use crate::worktrees;

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}

fn credit(label: &str, value: String) -> Line<'static> {
    Line::from(vec![
        Span::styled(label.to_string(), bold()),
        Span::styled(
            format!(" {} ", "_".repeat(10usize.saturating_sub(label.len()))),
            dim(),
        ),
        Span::raw(value),
    ])
}

pub fn date(t: i64) -> String {
    Local
        .timestamp_opt(t, 0)
        .single()
        .map(|t| t.format("%a %-d %b %Y %H:%M").to_string())
        .unwrap_or_default()
}

pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(10);
    let mut out = Vec::new();
    for para in text.lines() {
        if para.width() <= width {
            out.push(para.to_string());
            continue;
        }
        let indent: String = para.chars().take_while(|c| c.is_whitespace()).collect();
        let mut line = String::new();
        for word in para.split_whitespace() {
            if !line.is_empty() && line.width() + 1 + word.width() > width {
                out.push(take(&mut line));
            }
            if line.is_empty() {
                line.push_str(&indent);
            } else {
                line.push(' ');
            }
            line.push_str(word);
        }
        out.push(line);
    }
    out
}

pub fn message(repo: &Repo, sha: &str, width: u16) -> Vec<Line<'static>> {
    let raw = match repo.run(&["log", "-1", "--format=%an <%ae>%x1f%ct%x1f%H%x1f%B", sha]) {
        Ok(r) => r,
        Err(e) => return vec![Line::raw(format!("{e:#}"))],
    };
    let mut f = raw.splitn(4, '\x1f');
    let author = f.next().unwrap_or_default().to_string();
    let time = f.next().and_then(|t| t.parse().ok()).unwrap_or(0);
    let full = f.next().unwrap_or_default().to_string();
    let body = f.next().unwrap_or_default().trim_end().to_string();
    let w = width as usize;

    let mut lines = Vec::new();
    let mut parts = body.splitn(2, '\n');
    for l in wrap(parts.next().unwrap_or_default(), w) {
        lines.push(Line::styled(l, Style::default().fg(Color::Magenta)));
    }
    let rest = parts.next().unwrap_or_default().trim_matches('\n');
    if !rest.is_empty() {
        lines.push(Line::raw(""));
        lines.extend(md::render(rest, w));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("─".repeat(w.min(60)), dim()));
    lines.push(credit("AUTHOR", author));
    lines.push(credit("DATE", date(time)));
    lines.push(credit("COMMIT", full));
    lines.push(Line::raw(""));
    let stat_w = format!("--stat={}", w.max(40));
    if let Ok(stat) = repo.run_bytes(&["show", "--format=", &stat_w, "--color=always", sha]) {
        lines.extend(ansi::parse(&stat));
    }
    lines
}

pub fn pr(raw: &str, width: u16) -> Vec<Line<'static>> {
    let f: Vec<&str> = raw.splitn(10, '\x1f').collect();
    let get = |i: usize| f.get(i).copied().unwrap_or_default().to_string();
    let w = width as usize;
    let mut lines: Vec<Line<'static>> = wrap(&get(0), w)
        .into_iter()
        .map(|l| Line::styled(l, bold()))
        .collect();
    lines.push(Line::raw(""));
    lines.push(credit("AUTHOR", get(1)));
    lines.push(credit("BRANCH", format!("{} → {}", get(2), get(3))));
    let review = get(4).to_lowercase().replace('_', " ");
    lines.push(credit(
        "REVIEW",
        if review.is_empty() {
            "none".into()
        } else {
            review
        },
    ));
    lines.push(Line::from(vec![
        Span::styled("CHANGES", bold()),
        Span::styled(" ___ ", dim()),
        Span::styled(format!("+{}", get(5)), Style::default().fg(Color::Green)),
        Span::raw(" "),
        Span::styled(format!("−{}", get(6)), Style::default().fg(Color::Red)),
        Span::styled(format!("  in {} files", get(7)), dim()),
    ]));
    lines.push(Line::styled(get(8), dim()));
    lines.push(Line::styled("─".repeat(w.min(60)), dim()));
    lines.push(Line::raw(""));
    lines.extend(md::render(get(9).trim(), w));
    lines
}

pub fn branch(repo: &Repo, name: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let upstream = repo
        .run(&["rev-parse", "--abbrev-ref", &format!("{name}@{{upstream}}")])
        .map(|u| u.trim().to_string())
        .unwrap_or_default();
    lines.push(credit("BRANCH", name.to_string()));
    lines.push(credit(
        "TRACKS",
        if upstream.is_empty() {
            "nothing".into()
        } else {
            upstream
        },
    ));
    lines.push(Line::raw(""));
    let log = repo.run_bytes(&[
        "log",
        "-40",
        "--color=always",
        "--format=%C(yellow)%h%C(reset)  %s  %C(8)%cr%C(reset)",
        name,
    ]);
    lines.extend(ansi::parse(&log.unwrap_or_default()));
    lines
}

pub fn worktree(path: &Path, session: Option<&Session>) -> Vec<Line<'static>> {
    let mut lines = vec![Line::styled(worktrees::tilde(path), dim()), Line::raw("")];
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C")
            .arg(path)
            .args(args)
            .env("GIT_OPTIONAL_LOCKS", "0");
        c.output().map(|o| o.stdout).unwrap_or_default()
    };
    lines.extend(ansi::parse(&git(&[
        "log",
        "--oneline",
        "-8",
        "--color=always",
    ])));
    lines.push(Line::raw(""));
    lines.extend(ansi::parse(&git(&[
        "status",
        "-sb",
        "--untracked-files=no",
        "--color=always",
    ])));
    let Some(s) = session else { return lines };
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(s.agent.program().to_uppercase(), bold()),
        Span::styled(" ____ ", dim()),
        Span::raw(s.title.clone().unwrap_or_else(|| "untitled".into())),
    ]));
    lines.push(credit("ACTIVE", date(s.time)));
    lines.push(credit("SESSION", s.id.clone()));
    if s.origin != path {
        lines.push(credit("STARTED IN", worktrees::tilde(&s.origin)));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_words_and_keeps_indent() {
        assert_eq!(wrap("aaa bbb ccc", 7), ["aaa bbb", "ccc"]);
        assert_eq!(
            wrap("  - one two three four", 12),
            ["  - one two", "  three four"]
        );
        assert_eq!(wrap("short\n\nnext", 20), ["short", "", "next"]);
    }
}
