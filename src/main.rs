mod ansi;
mod app;
mod branches;
mod config;
mod git;
mod md;
mod ops;
mod preview;
mod prs;
mod sessions;
mod ui;
mod worktrees;

#[cfg(test)]
mod tests;

use std::env;
use std::fs;
use std::io::{self, Stdout, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::App;
use crate::git::Repo;

type Term = Terminal<CrosstermBackend<Stdout>>;

fn main() -> Result<()> {
    let dir = env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let repo = Repo::discover(&dir)?;
    let start = repo.root.clone();
    let mut term = enter()?;
    let result = run(&mut term, App::new(repo));
    leave()?;
    let end = result?;
    if end != start
        && let Some(file) = env::var_os("GQ_CD_FILE")
    {
        fs::write(file, end.to_string_lossy().as_bytes())?;
    }
    Ok(())
}

fn enter() -> Result<Term> {
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen)?;
    Ok(Terminal::new(CrosstermBackend::new(io::stdout()))?)
}

fn leave() -> Result<()> {
    disable_raw_mode()?;
    execute!(io::stdout(), LeaveAlternateScreen)?;
    Ok(())
}

fn copy(text: &str) -> Result<()> {
    if env::var_os("TMUX").is_some() {
        let mut child = Command::new("tmux")
            .args(["load-buffer", "-w", "-"])
            .stdin(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        child.wait()?;
        return Ok(());
    }
    let mut out = io::stdout();
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))?;
    out.flush()?;
    Ok(())
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn run(term: &mut Term, mut app: App) -> Result<PathBuf> {
    loop {
        app.tick();
        term.draw(|f| ui::draw(f, &mut app))?;
        if let Some(url) = app.clipboard.take() {
            copy(&url)?;
        }
        if event::poll(Duration::from_millis(40))? {
            match event::read()? {
                Event::Key(k) if k.kind == KeyEventKind::Press => app.handle(k),
                _ => {}
            }
        }
        if let Some(fg) = app.fg.take() {
            leave()?;
            app.run_fg(fg);
            enable_raw_mode()?;
            execute!(io::stdout(), EnterAlternateScreen)?;
            term.clear()?;
        }
        if app.quit {
            return Ok(app.repo.root);
        }
    }
}

#[cfg(test)]
mod b64 {
    #[test]
    fn matches_rfc4648() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foo"), "Zm9v");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
    }
}
