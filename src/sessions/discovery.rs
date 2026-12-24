use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use serde_json::Value;

use super::{Agent, Session};
use crate::config::on_path;

pub fn load(roots: &[PathBuf]) -> HashMap<PathBuf, Session> {
    let mut found = HashMap::new();
    let Some(home) = env::var_os("HOME").map(PathBuf::from) else {
        return found;
    };
    let base = |key: &str, default: &str| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| home.join(default))
    };
    let codex = base("CODEX_HOME", ".codex");
    for (agent, dir, depth) in [
        (
            Agent::Claude,
            base("CLAUDE_CONFIG_DIR", ".claude").join("projects"),
            1,
        ),
        (Agent::Codex, codex.join("sessions"), 3),
        (
            Agent::Pi,
            base("PI_CODING_AGENT_DIR", ".pi/agent").join("sessions"),
            1,
        ),
    ] {
        if on_path(agent.program()) {
            visit(&dir, depth, &mut |file| {
                if let Some(s) = from_file(agent, file) {
                    associate(roots, &mut found, s);
                }
            });
        }
    }
    if on_path("opencode") {
        let db = base("XDG_DATA_HOME", ".local/share").join("opencode/opencode.db");
        for session in opencode(&db) {
            associate(roots, &mut found, session);
        }
    }
    if found.values().any(|s| s.agent == Agent::Codex)
        && let Ok(index) = File::open(codex.join("session_index.jsonl"))
    {
        let mut names = HashMap::new();
        for line in BufReader::new(index).lines().map_while(Result::ok) {
            if let Ok(row) = serde_json::from_str::<Value>(&line)
                && let (Some(id), Some(name)) = (row["id"].as_str(), row["thread_name"].as_str())
            {
                names.insert(id.to_owned(), name.to_owned());
            }
        }
        for s in found.values_mut().filter(|s| s.agent == Agent::Codex) {
            s.title = names.remove(&s.id);
        }
    }
    found
}

fn associate(roots: &[PathBuf], found: &mut HashMap<PathBuf, Session>, s: Session) {
    let Some(root) = roots
        .iter()
        .filter(|p| s.origin.starts_with(p))
        .max_by_key(|p| p.components().count())
    else {
        return;
    };
    if found.get(root).is_none_or(|old| old.time < s.time) {
        found.insert(root.clone(), s);
    }
}

fn visit(dir: &Path, depth: usize, handle: &mut impl FnMut(&Path)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() && depth > 0 {
            visit(&path, depth - 1, handle);
        } else if kind.is_file() && path.extension().is_some_and(|e| e == "jsonl") {
            handle(&path);
        }
    }
}

fn header(agent: Agent, row: &Value) -> Option<(&str, &str)> {
    let (meta, key) = match agent {
        Agent::Claude if row["isSidechain"] != true => (row, "sessionId"),
        Agent::Codex
            if row["type"] == "session_meta" && row["payload"]["source"]["subagent"].is_null() =>
        {
            (&row["payload"], "id")
        }
        Agent::Pi if row["type"] == "session" => (row, "id"),
        _ => return None,
    };
    Some((meta[key].as_str()?, meta["cwd"].as_str()?))
}

fn from_file(agent: Agent, path: &Path) -> Option<Session> {
    let mut file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let time = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs() as i64;
    // Bound reads even when a transcript contains large tool outputs.
    let mut reader = BufReader::new((&mut file).take(256 * 1024));
    let mut line = String::new();
    while reader.read_line(&mut line).ok()? > 0 {
        if let Ok(row) = serde_json::from_str::<Value>(&line)
            && let Some((id, cwd)) = header(agent, &row)
        {
            let title = if matches!(agent, Agent::Claude | Agent::Pi) {
                file.seek(SeekFrom::Start(meta.len().saturating_sub(16384)))
                    .ok()?;
                BufReader::new(file.take(16384))
                    .lines()
                    .map_while(Result::ok)
                    .filter_map(|line| {
                        if !line.contains("Title") && !line.contains("session_info") {
                            return None;
                        }
                        let row = serde_json::from_str::<Value>(&line).ok()?;
                        let value = if row["type"] == "session_info" {
                            &row["name"]
                        } else {
                            row.get("customTitle").unwrap_or(&row["aiTitle"])
                        };
                        value.as_str().map(str::to_owned)
                    })
                    .last()
            } else {
                None
            };
            return Session::new(agent, id, cwd, time, title);
        }
        line.clear();
    }
    None
}

fn opencode(db: &Path) -> Vec<Session> {
    if !db.is_file() {
        return Vec::new();
    }
    let query = "SELECT json_array(id,directory,time_updated,title) FROM session WHERE parent_id IS NULL AND time_archived IS NULL";
    let Ok(out) = Command::new("sqlite3")
        .args(["-batch", "-init", "/dev/null", "-readonly"])
        .arg(db)
        .arg(query)
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (id, dir, ms, title): (String, String, i64, Option<String>) =
                serde_json::from_str(line).ok()?;
            Session::new(Agent::OpenCode, &id, &dir, ms / 1000, title)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn session_headers_and_resume_commands() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        for (agent, header, expected) in [
            (
                Agent::Claude,
                r#"{"sessionId":"1","cwd":"/a b"}"#,
                "claude --resume 1",
            ),
            (
                Agent::Codex,
                r#"{"type":"session_meta","payload":{"id":"1","cwd":"/a b"}}"#,
                "codex resume 1",
            ),
            (
                Agent::Pi,
                r#"{"type":"session","id":"1","cwd":"/a b"}"#,
                "pi --session 1",
            ),
        ] {
            fs::write(&path, format!("{{}}\n{header}\n")).unwrap();
            let s = from_file(agent, &path).unwrap();
            assert_eq!(s.resume_command(), format!("cd '/a b' && {expected}"));
            let cmd = s.command();
            assert_eq!(cmd.get_current_dir(), Some(Path::new("/a b")));
            assert_eq!(
                cmd.get_args().collect::<Vec<_>>(),
                expected.split_whitespace().skip(1).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn latest_session_belongs_only_to_closest_root() {
        let roots = [PathBuf::from("/a"), PathBuf::from("/a/b")];
        let mut found = HashMap::new();
        for (dir, time) in [("/a/b/c", 3), ("/a/b", 1), ("/abc", 4)] {
            associate(
                &roots,
                &mut found,
                Session::new(Agent::OpenCode, "ses_1", dir, time, None).unwrap(),
            );
        }
        assert_eq!(found.len(), 1);
        let latest = &found[&roots[1]];
        assert_eq!(latest.time, 3);
        assert_eq!(
            latest.resume_command(),
            "cd /a/b/c && opencode --session ses_1"
        );
    }
}
