`gq` is an opinionated terminal interface for reviewing Git diffs, editing history and managing worktrees. Agents write a lot of code. Sometimes it's pretty good, but you still want to understand what exactly is changing. Sometimes it's kinda shit and you need to change something by hand (or prompt your agent to do so). This tool has worked best for me so far, but things can change really quickly. Also note that this is personal software; if something here works for you, feel free to fork it and run with it.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="screenshots/gq-dark.png">
  <img src="screenshots/gq-light.png" alt="gq showing a side-by-side Rust diff above the list of changed files">
</picture>

*Color scheme not included. That's [rza](https://github.com/gtr/rza).*

To install:

```sh
cargo install --path .
gq                      # current repo
gq ~/gtr/example        # another one
```

Requires Git. Difftastic (`difft`) and GitHub CLI (`gh`) are optional.

### keys

|           |                                                        |
| --------- | ------------------------------------------------------ |
| `Tab`     | cycle tabs (or use 1–5)                                |
| `j` `k`   | move                                                   |
| `^d` `^u` | scroll the diff                                        |
| `v`       | alternate git diff client                              |
| `u` / `U` | undo the last action / undo history                    |
| `r`       | fetch (asks first)                                     |
| `P`       | push the current branch (asks first, never forces)     |
| `p`       | pull main, fast-forwarding it wherever it lives (asks) |
| `?`       | all keys                                               |

**Status**: `space` stages or unstages a file. `c` commits, `a` amends HEAD and `A` lets you pick an older commit to amend.

**Log**: `↵` opens a commit. `^o` opens its PR. Use `e` to reword, `J`/`K` to move commits around and `s` to squash into the commit below. `x` undoes the last commit and keeps the changes around.

**Worktrees**: `a` creates one, `↵` switches to it. `R` rebases the other clean worktrees onto main and skips conflicts.

### diffs

I am a huge fan of [Difftastic](https://difftastic.wilfred.me.uk/) and I've been using it for many years already. If you already have `diff.external` set to `difft`, you're good. Otherwise gq uses Git's built-in diff. To use Difftastic just in gq, run:

```sh
git config --global gq.diff difft
```

You can also set `gq.diff` to `git` or `external` (whatever you've set `diff.external` to). Hit `v` to switch.

For PRs, gq uses `gh`. If it picks the wrong repo, try `GH_REPO=owner/repo gq`.

### worktrees

I keep worktrees next to the main checkout. So if I'm in `app` and create a worktree for `topic/docs`, I get `../app_topic-docs`. If that's not your thing, you can change it:

```sh
git config --global gq.worktreePath 'trees/{repo}/{branchPath}'
```

That gives you `../trees/app/topic/docs`. Use `{branch}` instead of `{branchPath}` to turn slashes into hyphens.

If you use Fish, `source shell/gq.fish` to have your shell follow you into the selected worktree when you quit.

### agent sessions

If you started a Claude Code, Codex, Pi or OpenCode session in a worktree, hit `^o` there to resume the latest one. `y` copies the command if you'd rather run it in another terminal. OpenCode needs `sqlite3`.

To turn this off, run `git config --global gq.sessions false`.

### license

3-clause BSD. See `LICENSE`.
