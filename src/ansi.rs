use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use std::iter::repeat_n;
use std::mem::take;

use unicode_width::UnicodeWidthChar;

const TAB: usize = 4;

pub fn parse(bytes: &[u8]) -> Vec<Line<'static>> {
    let text = String::from_utf8_lossy(bytes);
    let mut style = Style::default();
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let mut spans = Vec::new();
        let mut buf = String::new();
        let mut col = 0;
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\x1b' => match chars.next() {
                    Some('[') => {
                        let mut params = String::new();
                        let mut fin = None;
                        for d in chars.by_ref() {
                            if ('@'..='~').contains(&d) {
                                fin = Some(d);
                                break;
                            }
                            params.push(d);
                        }
                        if fin == Some('m') {
                            if !buf.is_empty() {
                                spans.push(Span::styled(take(&mut buf), style));
                            }
                            style = sgr(style, &params);
                        }
                    }
                    Some(']') => {
                        while let Some(d) = chars.next() {
                            if d == '\x07' || (d == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                                break;
                            }
                        }
                    }
                    _ => {}
                },
                '\r' => {}
                '\t' => {
                    let n = TAB - col % TAB;
                    buf.extend(repeat_n(' ', n));
                    col += n;
                }
                c if c.is_control() => {}
                c => {
                    buf.push(c);
                    col += c.width().unwrap_or(0);
                }
            }
        }
        if !buf.is_empty() {
            spans.push(Span::styled(buf, style));
        }
        lines.push(Line::from(spans));
    }
    if lines.last().is_some_and(|l| l.spans.is_empty()) {
        lines.pop();
    }
    lines
}

const BASE: [Color; 8] = [
    Color::Black,
    Color::Red,
    Color::Green,
    Color::Yellow,
    Color::Blue,
    Color::Magenta,
    Color::Cyan,
    Color::Gray,
];
const BRIGHT: [Color; 8] = [
    Color::DarkGray,
    Color::LightRed,
    Color::LightGreen,
    Color::LightYellow,
    Color::LightBlue,
    Color::LightMagenta,
    Color::LightCyan,
    Color::White,
];

fn sgr(mut style: Style, params: &str) -> Style {
    let nums: Vec<u16> = params.split(';').map(|p| p.parse().unwrap_or(0)).collect();
    let mut i = 0;
    while i < nums.len() {
        match nums[i] {
            0 => style = Style::default(),
            1 => style = style.add_modifier(Modifier::BOLD),
            2 => style = style.add_modifier(Modifier::DIM),
            3 => style = style.add_modifier(Modifier::ITALIC),
            4 => style = style.add_modifier(Modifier::UNDERLINED),
            7 => style = style.add_modifier(Modifier::REVERSED),
            9 => style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => style = style.remove_modifier(Modifier::ITALIC),
            24 => style = style.remove_modifier(Modifier::UNDERLINED),
            27 => style = style.remove_modifier(Modifier::REVERSED),
            29 => style = style.remove_modifier(Modifier::CROSSED_OUT),
            n @ 30..=37 => style = style.fg(BASE[usize::from(n - 30)]),
            n @ 90..=97 => style = style.fg(BRIGHT[usize::from(n - 90)]),
            n @ 40..=47 => style = style.bg(BASE[usize::from(n - 40)]),
            n @ 100..=107 => style = style.bg(BRIGHT[usize::from(n - 100)]),
            39 => style.fg = None,
            49 => style.bg = None,
            n @ (38 | 48) => {
                let color = match nums.get(i + 1) {
                    Some(5) => {
                        let c = nums.get(i + 2).map(|v| Color::Indexed(*v as u8));
                        i += 2;
                        c
                    }
                    Some(2) => {
                        let rgb = (nums.get(i + 2), nums.get(i + 3), nums.get(i + 4));
                        i += 4;
                        match rgb {
                            (Some(r), Some(g), Some(b)) => {
                                Some(Color::Rgb(*r as u8, *g as u8, *b as u8))
                            }
                            _ => None,
                        }
                    }
                    _ => None,
                };
                if let Some(c) = color {
                    style = if n == 38 { style.fg(c) } else { style.bg(c) };
                }
            }
            _ => {}
        }
        i += 1;
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours_and_resets() {
        let lines = parse(b"\x1b[1;31m-old\x1b[0m plain\n\x1b[38;5;2m+new\x1b[m\n");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].spans[0].content, "-old");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Red));
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(lines[0].spans[1].style, Style::default());
        assert_eq!(lines[1].spans[0].style.fg, Some(Color::Indexed(2)));
    }

    #[test]
    fn tabs_expand_and_links_vanish() {
        let lines = parse(b"a\tb\x1b]8;;http://x\x1b\\link\x1b]8;;\x07");
        assert_eq!(lines[0].spans[0].content, "a   blink");
    }
}
