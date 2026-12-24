use crate::config;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Once;

use tempfile::TempDir;

use crate::git::{self, Repo, Section};
use crate::ops::{self, Edit};

static ENV: Once = Once::new();

fn sh(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo(commits: &[(&str, &str)]) -> (TempDir, Repo) {
    ENV.call_once(|| unsafe {
        env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    });
    let dir = TempDir::new().unwrap();
    let p = dir.path();
    sh(p, &["init", "-q", "-b", "main"]);
    sh(p, &["config", "user.name", "t"]);
    sh(p, &["config", "user.email", "t@t"]);
    for (file, body) in commits {
        fs::write(p.join(file), body).unwrap();
        sh(p, &["add", file]);
        sh(
            p,
            &[
                "commit",
                "-q",
                "-m",
                &format!("edit {file}: {}", body.trim()),
            ],
        );
    }
    let r = Repo::discover(p).unwrap();
    (dir, r)
}

fn subjects(r: &Repo) -> Vec<String> {
    git::log(r)
        .unwrap()
        .into_iter()
        .map(|c| c.subject)
        .collect()
}

fn sha_of(r: &Repo, subject: &str) -> String {
    git::log(r)
        .unwrap()
        .into_iter()
        .find(|c| c.subject == subject)
        .unwrap()
        .sha
}

fn read(r: &Repo, file: &str) -> String {
    fs::read_to_string(r.root.join(file)).unwrap()
}

#[test]
fn stage_unstage_and_undo() {
    let (_d, r) = repo(&[("a", "1\n")]);
    fs::write(r.root.join("a"), "2\n").unwrap();
    fs::write(r.root.join("new"), "n\n").unwrap();
    let changes = git::status(&r).unwrap();
    let a = changes.iter().find(|c| c.path == "a").unwrap().clone();
    assert_eq!(
        (a.section, a.add, a.del),
        (Section::Changed, Some(1), Some(1))
    );
    let new = changes.iter().find(|c| c.path == "new").unwrap().clone();

    ops::toggle_stage(&r, &a).unwrap();
    ops::toggle_stage(&r, &new).unwrap();
    let staged: Vec<_> = git::status(&r)
        .unwrap()
        .into_iter()
        .filter(|c| c.section == Section::Staged)
        .collect();
    assert_eq!(staged.len(), 2);

    ops::undo_last(&r).unwrap();
    ops::undo_last(&r).unwrap();
    let after = git::status(&r).unwrap();
    assert!(
        after.iter().all(|c| c.section != Section::Staged),
        "{after:?}"
    );
    assert_eq!(read(&r, "a"), "2\n");
}

#[test]
fn discard_and_undo() {
    let (_d, r) = repo(&[("a", "1\n")]);
    fs::write(r.root.join("a"), "2\n").unwrap();
    let a = git::status(&r).unwrap().remove(0);
    ops::discard(&r, &a).unwrap();
    assert_eq!(read(&r, "a"), "1\n");
    ops::undo_last(&r).unwrap();
    assert_eq!(read(&r, "a"), "2\n");
}

#[test]
fn amend_into_older_commit_and_undo() {
    let (_d, r) = repo(&[("a", "1\n"), ("b", "1\n"), ("c", "1\n")]);
    let head = r.head().unwrap();
    let target = sha_of(&r, "edit a: 1");
    fs::write(r.root.join("a"), "2\n").unwrap();
    fs::write(r.root.join("b"), "dirty\n").unwrap();
    sh(&r.root, &["add", "a"]);

    ops::amend_into(&r, &target).unwrap();
    assert_eq!(subjects(&r), ["edit c: 1", "edit b: 1", "edit a: 1"]);
    let first = sha_of(&r, "edit a: 1");
    assert_eq!(sh(&r.root, &["show", &format!("{first}:a")]), "2");
    assert_eq!(read(&r, "b"), "dirty\n", "unstaged work survives");

    ops::undo_last(&r).unwrap();
    assert_eq!(r.head().unwrap(), head);
    assert_eq!(sh(&r.root, &["diff", "--cached", "--name-only"]), "a");
    assert_eq!(read(&r, "a"), "2\n");
}

#[test]
fn amend_into_needs_something_staged() {
    let (_d, r) = repo(&[("a", "1\n"), ("b", "1\n")]);
    let err = ops::amend_into(&r, &sha_of(&r, "edit a: 1")).unwrap_err();
    assert_eq!(err.to_string(), "nothing staged");
}

#[test]
fn move_squash_drop_reword_each_undo() {
    let (_d, r) = repo(&[("a", "1\n"), ("b", "1\n"), ("c", "1\n")]);
    let head = r.head().unwrap();
    let b = || sha_of(&r, "edit b: 1");

    ops::rewrite(&r, &b(), Edit::Older).unwrap();
    assert_eq!(subjects(&r), ["edit c: 1", "edit a: 1", "edit b: 1"]);
    ops::undo_last(&r).unwrap();
    assert_eq!(r.head().unwrap(), head);

    ops::rewrite(&r, &b(), Edit::Newer).unwrap();
    assert_eq!(subjects(&r), ["edit b: 1", "edit c: 1", "edit a: 1"]);
    ops::undo_last(&r).unwrap();

    ops::rewrite(&r, &b(), Edit::Squash).unwrap();
    assert_eq!(subjects(&r), ["edit c: 1", "edit a: 1"]);
    assert_eq!(read(&r, "b"), "1\n");
    ops::undo_last(&r).unwrap();

    ops::rewrite(&r, &b(), Edit::Drop).unwrap();
    assert_eq!(subjects(&r), ["edit c: 1", "edit a: 1"]);
    assert!(!r.root.join("b").exists());
    ops::undo_last(&r).unwrap();
    assert_eq!(read(&r, "b"), "1\n");

    let msg = r.state_dir().join("MESSAGE");
    fs::write(&msg, "better words\n\nbody\n").unwrap();
    ops::rewrite(&r, &b(), Edit::Reword(msg)).unwrap();
    assert_eq!(subjects(&r), ["edit c: 1", "better words", "edit a: 1"]);
    ops::undo_last(&r).unwrap();
    assert_eq!(r.head().unwrap(), head);
}

#[test]
fn rewrites_reach_the_root_commit() {
    let (_d, r) = repo(&[("a", "1\n"), ("b", "1\n")]);
    let msg = r.state_dir().join("MESSAGE");
    fs::create_dir_all(r.state_dir()).unwrap();
    fs::write(&msg, "root\n").unwrap();
    ops::rewrite(&r, &sha_of(&r, "edit a: 1"), Edit::Reword(msg)).unwrap();
    assert_eq!(subjects(&r), ["edit b: 1", "root"]);
    ops::rewrite(&r, &sha_of(&r, "edit b: 1"), Edit::Drop).unwrap();
    assert_eq!(subjects(&r), ["root"]);
}

#[test]
fn conflicting_move_changes_nothing() {
    let (_d, r) = repo(&[("a", "1\n"), ("a", "2\n"), ("a", "3\n")]);
    let head = r.head().unwrap();
    let err = ops::rewrite(&r, &sha_of(&r, "edit a: 3"), Edit::Older).unwrap_err();
    assert!(format!("{err:#}").contains("conflict"), "{err:#}");
    assert_eq!(r.head().unwrap(), head);
    assert!(!r.rebase_in_progress());
    assert!(ops::entries(&r).is_empty());
}

#[test]
fn undo_history_rolls_back_several() {
    let (_d, r) = repo(&[("a", "1\n"), ("b", "1\n"), ("c", "1\n")]);
    let head = r.head().unwrap();
    ops::rewrite(&r, &sha_of(&r, "edit c: 1"), Edit::Drop).unwrap();
    ops::rewrite(&r, &sha_of(&r, "edit b: 1"), Edit::Drop).unwrap();
    assert_eq!(ops::entries(&r).len(), 2);
    ops::undo_to(&r, 0).unwrap();
    assert_eq!(r.head().unwrap(), head);
    assert!(ops::entries(&r).is_empty());
}

#[test]
fn branch_switch_create_delete_undo() {
    let (_d, r) = repo(&[("a", "1\n")]);
    ops::create_branch(&r, "topic/x").unwrap();
    assert_eq!(sh(&r.root, &["branch", "--show-current"]), "topic/x");
    ops::switch_branch(&r, "main").unwrap();
    assert_eq!(sh(&r.root, &["branch", "--show-current"]), "main");
    ops::delete_branch(&r, "topic/x").unwrap();
    assert!(!r.ok(&["show-ref", "--verify", "--quiet", "refs/heads/topic/x"]));
    ops::undo_last(&r).unwrap();
    assert!(r.ok(&["show-ref", "--verify", "--quiet", "refs/heads/topic/x"]));
    ops::undo_last(&r).unwrap();
    assert_eq!(sh(&r.root, &["branch", "--show-current"]), "topic/x");
    ops::undo_last(&r).unwrap();
    assert_eq!(sh(&r.root, &["branch", "--show-current"]), "main");
    assert!(!r.ok(&["show-ref", "--verify", "--quiet", "refs/heads/topic/x"]));
}

#[test]
fn unmerged_branch_is_kept() {
    let (_d, r) = repo(&[("a", "1\n")]);
    ops::create_branch(&r, "topic/x").unwrap();
    fs::write(r.root.join("b"), "x\n").unwrap();
    sh(&r.root, &["add", "b"]);
    sh(&r.root, &["commit", "-q", "-m", "work"]);
    ops::switch_branch(&r, "main").unwrap();
    let err = ops::delete_branch(&r, "topic/x").unwrap_err();
    assert!(err.to_string().contains("not deleting"), "{err}");
}

#[test]
fn parallel_difft_matches_sequential() {
    if !config::on_path("difft") {
        return;
    }
    let (dir, r) = repo(&[
        ("a.rs", "fn a() {}\n"),
        ("b.rs", "fn b() {}\n"),
        ("old.rs", "fn keep() { 1 }\n"),
    ]);
    let p = dir.path();
    fs::write(p.join("a.rs"), "fn a() { 2 }\n").unwrap();
    fs::write(p.join("b.rs"), "fn b() { 3 }\n").unwrap();
    fs::write(p.join("c.rs"), "fn c() {}\n").unwrap();
    sh(p, &["mv", "old.rs", "new.rs"]);
    sh(p, &["add", "-A"]);
    sh(p, &["commit", "-q", "-m", "many"]);
    let sha = sh(p, &["rev-parse", "HEAD"]);
    let got = git::diff(
        &r,
        &git::Target::Commit(sha.clone()),
        git::Mode::Difft,
        80,
        &|| false,
    )
    .unwrap();
    let want = Command::new("git")
        .args([
            "-C",
            p.to_str().unwrap(),
            "-c",
            "diff.external=difft",
            "show",
            "--format=",
            "--ext-diff",
            "-M",
            &sha,
        ])
        .env("DFT_COLOR", "always")
        .env("DFT_WIDTH", "80")
        .output()
        .unwrap()
        .stdout;
    assert!(!want.is_empty());
    assert_eq!(
        String::from_utf8_lossy(&got),
        String::from_utf8_lossy(&want)
    );
}

#[test]
fn log_marks_reach_and_counts() {
    let (dir, r) = repo(&[("a", "1\n"), ("b", "1\n2\n"), ("c", "1\n")]);
    let p = dir.path();
    let shas: Vec<String> = sh(p, &["rev-list", "HEAD"])
        .lines()
        .map(str::to_string)
        .collect();
    sh(p, &["update-ref", "refs/remotes/origin/main", &shas[2]]);
    sh(p, &["checkout", "-q", "-b", "topic"]);
    sh(p, &["branch", "-f", "main", &shas[1]]);
    let log = git::log(&r).unwrap();
    let reach: Vec<git::Reach> = log.iter().map(|c| c.reach).collect();
    assert_eq!(
        reach,
        [git::Reach::Branch, git::Reach::Local, git::Reach::Remote]
    );
}

fn clone_of(origin: &Path) -> (TempDir, Repo) {
    let dir = TempDir::new().unwrap();
    let p = dir.path().join("c");
    let out = Command::new("git")
        .args(["clone", "-q"])
        .arg(origin)
        .arg(&p)
        .output()
        .unwrap();
    assert!(out.status.success());
    sh(&p, &["config", "user.name", "t"]);
    sh(&p, &["config", "user.email", "t@t"]);
    let r = Repo::discover(&p).unwrap();
    (dir, r)
}

fn advance(origin: &Path, n: usize) {
    for i in 0..n {
        fs::write(origin.join("up"), i.to_string()).unwrap();
        sh(origin, &["add", "up"]);
        sh(origin, &["commit", "-q", "-m", &format!("up {i}")]);
    }
}

#[test]
fn pull_main_when_on_main_and_undo() {
    let (o, _) = repo(&[("a", "1")]);
    let (_c, r) = clone_of(o.path());
    let before = r.head().unwrap();
    advance(o.path(), 2);
    assert_eq!(ops::pull_main(&r).unwrap(), "main +2 commits");
    assert_eq!(
        sh(&r.root, &["rev-parse", "HEAD"]),
        sh(o.path(), &["rev-parse", "HEAD"])
    );
    assert_eq!(ops::pull_main(&r).unwrap(), "main already up to date");
    ops::undo_last(&r).unwrap();
    assert_eq!(r.head().unwrap(), before);
}

#[test]
fn pull_main_from_a_branch_moves_main_only() {
    let (o, _) = repo(&[("a", "1")]);
    let (_c, r) = clone_of(o.path());
    sh(&r.root, &["switch", "-q", "-c", "topic"]);
    let topic = r.head().unwrap();
    advance(o.path(), 1);
    assert_eq!(ops::pull_main(&r).unwrap(), "main +1 commit");
    assert_eq!(r.head().unwrap(), topic);
    assert_eq!(
        sh(&r.root, &["rev-parse", "main"]),
        sh(o.path(), &["rev-parse", "HEAD"])
    );
}

#[test]
fn pull_main_fast_forwards_the_worktree_holding_main() {
    let (o, _) = repo(&[("a", "1")]);
    let (c, main_wt) = clone_of(o.path());
    let wt = c.path().join("topic");
    sh(
        &main_wt.root,
        &["worktree", "add", "-q", "-b", "topic", wt.to_str().unwrap()],
    );
    let r = Repo::discover(&wt).unwrap();
    advance(o.path(), 3);
    assert_eq!(ops::pull_main(&r).unwrap(), "main +3 commits");
    assert_eq!(
        sh(&main_wt.root, &["rev-parse", "HEAD"]),
        sh(o.path(), &["rev-parse", "HEAD"])
    );
    assert_eq!(sh(&main_wt.root, &["status", "--porcelain"]), "");
}

#[test]
fn pull_main_refuses_a_diverged_main() {
    let (o, _) = repo(&[("a", "1")]);
    let (_c, r) = clone_of(o.path());
    fs::write(r.root.join("mine"), "x").unwrap();
    sh(&r.root, &["add", "mine"]);
    sh(&r.root, &["commit", "-q", "-m", "local"]);
    sh(&r.root, &["switch", "-q", "-c", "topic"]);
    advance(o.path(), 1);
    assert!(ops::pull_main(&r).is_err());
}

fn add_topic(dir: &TempDir, repo: &Repo, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    sh(
        &repo.root,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &format!("topic/{name}"),
            path.to_str().unwrap(),
        ],
    );
    path
}

#[test]
fn remove_branch_with_worktree_and_undo() {
    let (o, _) = repo(&[("a", "1")]);
    let (c, r) = clone_of(o.path());
    let wt = add_topic(&c, &r, "x");
    fs::write(wt.join("scratch"), "wip").unwrap();
    let msg = ops::remove(&r, Some("topic/x"), Some(&wt), false).unwrap();
    assert!(msg.contains("deleted topic/x"), "{msg}");
    assert!(!wt.exists());
    assert!(!r.ok(&["rev-parse", "-q", "--verify", "refs/heads/topic/x"]));
    ops::undo_last(&r).unwrap();
    assert!(wt.join("a").exists());
    assert_eq!(sh(&wt, &["branch", "--show-current"]), "topic/x");
}

#[test]
fn remove_refuses_unmerged_unless_pr_merged() {
    let (o, _) = repo(&[("a", "1")]);
    let (c, r) = clone_of(o.path());
    let wt = add_topic(&c, &r, "y");
    fs::write(wt.join("new"), "x").unwrap();
    sh(&wt, &["add", "new"]);
    sh(&wt, &["commit", "-q", "-m", "local only"]);
    assert!(ops::remove(&r, Some("topic/y"), Some(&wt), false).is_err());
    assert!(wt.exists());
    ops::remove(&r, Some("topic/y"), Some(&wt), true).unwrap();
    assert!(!wt.exists());
}

#[test]
fn uncommit_keeps_changes_unstaged_and_undo_restores() {
    let (dir, r) = repo(&[("a", "1\n"), ("b", "2\n")]);
    let p = dir.path();
    let head = sh(p, &["rev-parse", "HEAD"]);
    ops::uncommit(&r, &head).unwrap();
    assert_eq!(sh(p, &["log", "-1", "--format=%s"]), "edit a: 1");
    assert_eq!(sh(p, &["status", "--porcelain"]), "A b");
    let changes = git::status(&r).unwrap();
    assert_eq!(changes.len(), 1);
    assert_eq!(
        (changes[0].section, changes[0].code),
        (Section::Changed, 'A')
    );
    assert_eq!(ops::reuse_message(&r).as_deref(), Some(head.as_str()));
    ops::undo_last(&r).unwrap();
    assert_eq!(sh(p, &["rev-parse", "HEAD"]), head);
    assert_eq!(sh(p, &["status", "--porcelain"]), "");
    assert_eq!(ops::reuse_message(&r), None);
}

#[test]
fn uncommit_refuses_older_and_pushed_commits() {
    let (dir, r) = repo(&[("a", "1\n"), ("b", "2\n")]);
    let p = dir.path();
    let older = sh(p, &["rev-parse", "HEAD^"]);
    assert!(ops::uncommit(&r, &older).is_err());
    let remote = TempDir::new().unwrap();
    sh(remote.path(), &["init", "-q", "--bare"]);
    sh(
        p,
        &["remote", "add", "origin", remote.path().to_str().unwrap()],
    );
    ops::push(&r).unwrap();
    assert_eq!(
        sh(remote.path(), &["rev-parse", "main"]),
        sh(p, &["rev-parse", "HEAD"])
    );
    let head = sh(p, &["rev-parse", "HEAD"]);
    assert!(ops::uncommit(&r, &head).is_err());
}

#[test]
fn rebase_worktrees_rebases_clean_skips_dirty_and_conflicts() {
    let (dir, r) = repo(&[("a", "1\n")]);
    let p = dir.path();
    let add_tree = |name: &str| {
        let path = p.parent().unwrap().join(format!(
            "{}-{name}",
            p.file_name().unwrap().to_str().unwrap()
        ));
        sh(
            p,
            &["worktree", "add", "-q", "-b", name, path.to_str().unwrap()],
        );
        path
    };
    let commit = |dir: &Path, file: &str, body: &str| {
        fs::write(dir.join(file), body).unwrap();
        sh(dir, &["add", file]);
        sh(dir, &["commit", "-q", "-m", file]);
    };
    let clean = add_tree("clean");
    commit(&clean, "c", "c\n");
    let dirty = add_tree("dirty");
    commit(&dirty, "d", "d\n");
    fs::write(dirty.join("d"), "changed\n").unwrap();
    let clash = add_tree("clash");
    commit(&clash, "a", "theirs\n");
    let clash_before = sh(&clash, &["rev-parse", "HEAD"]);
    commit(p, "a", "ours\n");
    let main = sh(p, &["rev-parse", "HEAD"]);

    let msg = ops::rebase_worktrees(&r).unwrap();
    assert!(msg.contains("rebased clean"), "{msg}");
    assert!(msg.contains("dirty (uncommitted changes)"), "{msg}");
    assert!(msg.contains("clash (conflict)"), "{msg}");
    assert_eq!(sh(&clean, &["rev-parse", "HEAD^"]), main);
    assert_eq!(sh(&clash, &["rev-parse", "HEAD"]), clash_before);
    assert_eq!(sh(&clash, &["status", "--porcelain"]), "");
    let again = ops::rebase_worktrees(&r).unwrap();
    assert!(again.contains("1 already on main"), "{again}");
    for t in [clean, dirty, clash] {
        let _ = fs::remove_dir_all(t);
    }
}

#[test]
fn untracked_dirs_list_each_file_and_preview_as_added() {
    let (dir, r) = repo(&[("a", "1\n")]);
    let p = dir.path();
    fs::create_dir_all(p.join("tests/run")).unwrap();
    fs::write(p.join("tests/one.rs"), "fn one() {}\n").unwrap();
    fs::write(p.join("tests/run/two.out"), "two\n").unwrap();
    let paths: Vec<String> = git::status(&r)
        .unwrap()
        .into_iter()
        .map(|c| c.path)
        .collect();
    assert_eq!(paths, ["tests/one.rs", "tests/run/two.out"]);
    let target = git::Target::Untracked("tests/one.rs".into());
    let out = git::diff(&r, &target, git::Mode::Unified, 80, &|| false).unwrap();
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("new file mode") && text.contains("fn one() {}"),
        "{text}"
    );
}

#[test]
fn creates_sibling_worktrees_from_linked_checkout() {
    let (_dir, r) = repo(&[("file", "one")]);
    let sibling = |suffix: &str| {
        r.root.with_file_name(format!(
            "{}_{suffix}",
            r.root.file_name().unwrap().to_string_lossy()
        ))
    };
    assert!(ops::new_worktree(&r, "-bad").is_err());
    ops::new_worktree(&r, "topic/new").unwrap();
    let linked = Repo::discover(&sibling("topic-new")).unwrap();
    assert_eq!(linked.head(), r.head());
    assert!(ops::new_worktree(&r, "topic-new").is_err());
    sh(&r.root, &["branch", "existing"]);
    ops::new_worktree(&linked, "existing").unwrap();
    assert_eq!(
        sh(&sibling("existing"), &["branch", "--show-current"]),
        "existing"
    );
    sh(
        &r.root,
        &["remote", "add", "origin", r.root.to_str().unwrap()],
    );
    sh(
        &r.root,
        &["update-ref", "refs/remotes/origin/tracked", "HEAD"],
    );
    ops::new_worktree(&r, "tracked").unwrap();
    assert_eq!(
        sh(
            &sibling("tracked"),
            &["rev-parse", "--abbrev-ref", "@{upstream}"]
        ),
        "origin/tracked"
    );
    for name in ["existing", "tracked", "topic-new"] {
        sh(
            &r.root,
            &["worktree", "remove", sibling(name).to_str().unwrap()],
        );
    }
}

#[test]
fn local_diff_client_and_worktree_preferences() {
    use crate::config::DiffSettings;
    use crate::git::{Mode, Target};
    let (_dir, r) = repo(&[("file", "one")]);
    sh(&r.root, &["config", "diff.external", "echo example-helper"]);
    sh(&r.root, &["config", "gq.diff", "external"]);
    let settings = DiffSettings::load(&r);
    assert_eq!(settings.initial, Mode::External);
    fs::write(r.root.join("file"), "two").unwrap();
    let preview =
        |mode| git::diff(&r, &Target::Unstaged("file".into()), mode, 80, &|| false).unwrap();
    assert!(preview(settings.initial).starts_with(b"example-helper"));
    sh(&r.root, &["config", "gq.diff", "git"]);
    let settings = DiffSettings::load(&r);
    assert_eq!(settings.initial, Mode::Unified);
    assert!(String::from_utf8_lossy(&preview(settings.initial)).contains("diff --git"));
    assert_eq!(settings.alternate, Mode::External);
    let trees = TempDir::new().unwrap();
    let template = trees.path().join("my trees/{branchPath}");
    sh(
        &r.root,
        &["config", "gq.worktreePath", template.to_str().unwrap()],
    );
    ops::new_worktree(&r, "topic/docs").unwrap();
    assert!(trees.path().join("my trees/topic/docs/file").exists());
}
