use std::mem::take;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::preview::wrap;

pub fn is_trailer(line: &str) -> bool {
    line.split_once(": ").is_some_and(|(k, _)| {
        k.starts_with(|c: char| c.is_ascii_uppercase())
            && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn dim() -> Style {
    Style::default().fg(Color::DarkGray)
}

fn code() -> Style {
    Style::default().fg(Color::Yellow)
}

pub fn render(text: &str, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut fenced = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
            out.push(Line::styled(raw.to_string(), dim()));
            continue;
        }
        if fenced {
            out.push(Line::styled(raw.to_string(), code()));
            continue;
        }
        if trimmed.is_empty() {
            out.push(Line::raw(""));
            continue;
        }
        if let Some((key, value)) = raw.split_once(": ").filter(|_| is_trailer(raw)) {
            out.push(Line::from(vec![
                Span::styled(format!("{key}:"), Style::default().fg(Color::Yellow)),
                Span::raw(format!(" {value}")),
            ]));
            continue;
        }
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|c| *c == '#').count();
            if trimmed[level..].starts_with(' ') {
                for l in wrap(raw, width) {
                    out.push(Line::styled(
                        l,
                        Style::default().add_modifier(Modifier::BOLD),
                    ));
                }
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_prefix('>') {
            let quote = Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC);
            for l in wrap(rest.trim_start(), width.saturating_sub(2)) {
                out.push(Line::from(vec![
                    Span::styled("> ", dim()),
                    Span::styled(l, quote),
                ]));
            }
            continue;
        }
        for (i, l) in wrap(raw, width).into_iter().enumerate() {
            out.push(Line::from(inline(&l, i == 0)));
        }
    }
    out
}

fn bullet_len(line: &str) -> usize {
    let indent = line.len() - line.trim_start().len();
    let t = &line[indent..];
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return indent + 2;
    }
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") ")) {
        return indent + digits + 2;
    }
    0
}

fn inline(line: &str, first: bool) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;
    if first {
        let n = bullet_len(line);
        if n > 0 {
            spans.push(Span::styled(
                line[..n].to_string(),
                Style::default().fg(Color::Cyan),
            ));
            rest = &line[n..];
        }
    }
    let mut plain = String::new();
    let mut bold = false;
    let flush = |plain: &mut String, spans: &mut Vec<Span<'static>>, bold: bool| {
        if !plain.is_empty() {
            let style = if bold {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            spans.push(Span::styled(take(plain), style));
        }
    };
    while let Some(c) = rest.chars().next() {
        if c == '`' {
            flush(&mut plain, &mut spans, bold);
            let body = &rest[1..];
            let end = body.find('`').unwrap_or(body.len());
            spans.push(Span::styled(body[..end].to_string(), code()));
            rest = body.get(end + 1..).unwrap_or("");
            continue;
        }
        if rest.starts_with("**") {
            flush(&mut plain, &mut spans, bold);
            bold = !bold;
            rest = &rest[2..];
            continue;
        }
        if c == '['
            && let Some(close) = rest.find("](")
            && let Some(paren) = rest[close..].find(')')
        {
            flush(&mut plain, &mut spans, bold);
            spans.push(Span::styled(
                rest[1..close].to_string(),
                Style::default().add_modifier(Modifier::UNDERLINED),
            ));
            rest = &rest[close + paren + 1..];
            continue;
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    flush(&mut plain, &mut spans, bold);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn code_bold_links_bullets() {
        let lines = render("- use `foo()` and **bar** see [docs](http://x)", 80);
        assert_eq!(text(&lines[0]), "- use foo() and bar see docs");
        let s = &lines[0].spans;
        assert_eq!(s[0].content, "- ");
        assert!(
            s.iter()
                .any(|s| s.content == "foo()" && s.style.fg == Some(Color::Yellow))
        );
        assert!(
            s.iter()
                .any(|s| s.content == "bar" && s.style.add_modifier.contains(Modifier::BOLD))
        );
        assert!(s.iter().any(|s| s.content == "docs" && s.style.add_modifier.contains(Modifier::UNDERLINED)));
    }

    #[test]
    fn fences_are_kept_verbatim() {
        let lines = render("```rust\nlet a = **b**;\n```\nafter", 80);
        assert_eq!(text(&lines[1]), "let a = **b**;");
        assert_eq!(lines[1].style.fg, Some(Color::Yellow));
        assert_eq!(text(&lines[3]), "after");
    }

    #[test]
    fn blank_lines_separate_paragraphs() {
        let lines = render("saw this:\n\n> a quote\n\nafter", 80);
        let got: Vec<String> = lines.iter().map(text).collect();
        assert_eq!(got, ["saw this:", "", "> a quote", "", "after"]);
    }

    #[test]
    fn trailers() {
        assert!(is_trailer("Co-Authored-By: A <a@example.org>"));
        assert!(!is_trailer("note: this is prose with a colon"));
    }
}
