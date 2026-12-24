mod discovery;
pub use discovery::load;

use crate::worktrees;
use std::path::PathBuf;
use std::process::Command;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Pi,
    OpenCode,
}

impl Agent {
    pub fn program(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
            Self::OpenCode => "opencode",
        }
    }

    fn resume_arg(self) -> &'static str {
        match self {
            Self::Claude => "--resume",
            Self::Codex => "resume",
            Self::Pi | Self::OpenCode => "--session",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub agent: Agent,
    pub time: i64,
    pub id: String,
    pub origin: PathBuf,
    pub title: Option<String>,
}

impl Session {
    fn new(agent: Agent, id: &str, cwd: &str, time: i64, title: Option<String>) -> Option<Self> {
        let origin = PathBuf::from(cwd);
        if !origin.is_absolute()
            || id.starts_with('-')
            || id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        {
            return None;
        }
        Some(Self {
            agent,
            time,
            id: id.into(),
            origin,
            title,
        })
    }

    pub fn command(&self) -> Command {
        let mut command = Command::new(self.agent.program());
        command
            .current_dir(&self.origin)
            .args([self.agent.resume_arg(), &self.id]);
        command
    }

    pub fn resume_command(&self) -> String {
        let dir = &self.origin;
        let short = worktrees::tilde(dir);
        // A quoted tilde would lose home-directory expansion.
        let path = if short.starts_with("~/") && is_plain(&short[2..]) {
            short
        } else {
            shell_word(&dir.to_string_lossy())
        };
        format!(
            "cd {path} && {} {} {}",
            self.agent.program(),
            self.agent.resume_arg(),
            self.id
        )
    }
}

fn is_plain(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+".contains(c))
}

fn shell_word(value: &str) -> String {
    if is_plain(value) {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_arguments() {
        for (input, expected) in [
            ("a/b-c_d", "a/b-c_d"),
            ("", "''"),
            ("a b", "'a b'"),
            ("a'b", r"'a'\''b'"),
            ("$x", "'$x'"),
            ("a;b", "'a;b'"),
        ] {
            assert_eq!(shell_word(input), expected);
        }
    }
}
