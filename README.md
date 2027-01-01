<img src="packaging/icon-256.png" width="72" alt="Jetboost logo">

# Jetboost: lightweight Agent Development Environment (ADE) in Rust

[![ci](https://github.com/ReallyFloppyPenguin/jetboost/actions/workflows/ci.yml/badge.svg)](https://github.com/ReallyFloppyPenguin/jetboost/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-informational)

**Jetboost** is a free, open-source, native **Agent Development Environment** for Linux, Windows and macOS.
It runs many AI coding agents side by side: **Claude Code, OpenAI Codex CLI, Gemini CLI, OpenCode, Aider**, or any CLI agent.
Each one works in its own **git worktree**, so parallel agents never overwrite each other's files.

It has no Electron and no Node runtime. It's a **7 MB binary** that sits at under 2% CPU when idle, a lightweight alternative to Electron-based ADEs.

**[Website](https://reallyfloppypenguin.github.io/jetboost/) · [Download](https://github.com/ReallyFloppyPenguin/jetboost/releases)**

![Jetboost agent development environment: repositories and git worktrees in the sidebar, agent terminals, git changes panel](docs/screenshot.png)

## Install

Download the file for your computer from the [latest release](https://github.com/ReallyFloppyPenguin/jetboost/releases/latest):

| Your computer | File |
|---|---|
| Windows 10 / 11 (64-bit) | `Jetboost-…-windows-x64-setup.exe` (installs for you only, no admin needed) |
| macOS 11+ (Apple silicon and Intel) | `Jetboost-…-macos-universal.dmg` |
| Debian, Ubuntu, Mint | `jetboost_…_amd64.deb`: `sudo apt install ./jetboost_…_amd64.deb` |
| Any Linux (x64) | `Jetboost-…-linux-x64.AppImage`: `chmod +x` it, then run it |

Or build it yourself: `cargo install --git https://github.com/ReallyFloppyPenguin/jetboost`.

The builds aren't signed yet. On Windows, SmartScreen may need *More info → Run anyway*. On macOS, right-click the app and choose Open the first time.

## Features

- **Projects → worktrees sidebar.** Every project's git worktrees, each with a live status: a solid dot while an agent works, a ring when one finished or needs you, a pause sign when it's paused. Drag projects to put them in the order you want.
- **Guided tour.** A short walk through the main parts on first launch; take it again from Settings.
- **Agents named after their chat.** A Claude Code, Codex or OpenCode tab takes the name its chat has, so you can tell three Claudes apart.
- **One-click worktrees.** Pick a branch, an agent and an optional task. Jetboost runs `git worktree add` and starts the agent on the task.
- **Notifications.** A native desktop notification when an agent finishes or asks a question (it recognises permission prompts, and agents that send OSC 9/777 notifications or a bell), plus `N working, M waiting` in the window title.
- **Board.** Pin agents from any project and see them side by side (Ctrl/Cmd+Shift+B).
- **Browser for research.** Open web pages, highlight passages and write notes as you read. They're saved per page, and highlights are there when you come back. When you're done, pick an agent and send it your notes (Ctrl/Cmd+Shift+O). It's a separate small program around your system's own web engine, which only runs while its window is open.
- **Pause and resume.** An agent idle for 15 minutes (configurable) has its terminal closed to free memory, unless it's running background jobs such as a dev server or test watcher. Open its project again and it comes back with its conversation. Claude Code agents that share a worktree each reopen their own chat; when Jetboost can't tell which chat was whose, as with several Codex agents in one worktree, the CLI asks you to pick. Agents you had open come back after a restart too.
- **Head agent.** An agent that manages Jetboost, running on whichever harness you have installed (Claude Code, Codex, Gemini CLI or OpenCode). Ask it to "make sure my agents keep working", "create a new project", or "clone my repo and start an agent on it". It drives Jetboost through `jetboost ctl`.
- **Projects folder, like Orca.** Open any repository, create a new one, or clone from your GitHub account (through the `gh` CLI) into your projects folder.
- **Built-in terminals.** Real PTYs on every OS (ConPTY on Windows), truecolor, scrollback, selection and copy, bracketed paste, and replies to terminal queries, so TUI agents work properly.
- **Changes panel.** Live `git status` and the diff for the selected worktree.
- **Updates.** When a new release is out, Jetboost asks "Would you like to update?" and, on yes, downloads it, checks it against the release's SHA256SUMS, swaps it in and restarts. On Linux and macOS everything in your terminals keeps running through the restart; on Windows, where that isn't possible, an update waits until you close Jetboost if anything is open. A `.deb` install hands the new package to your software installer, then offers to restart. Turn it off in Settings.
- **Settings page** for folders, agent presets (command, task template, resume command), pause timeout, notifications, shell, font and editor.

## `jetboost ctl`

The running app can be driven from any terminal. This is what the head agent uses, and it works in your scripts too.

```sh
jetboost ctl status                      # every agent: id, state, idle time, project, branch
jetboost ctl start acme-api Claude --branch fix/login --task "fix the login redirect"
jetboost ctl wait 600                    # block until an agent finishes or needs input
jetboost ctl read 3 40                   # last 40 lines of agent 3's screen
jetboost ctl send 3 "yes, run the tests"
jetboost ctl clone ReallyFloppyPenguin/jetboost
jetboost ctl help                        # everything else
```

It talks to the app over a localhost socket. A random token in a file only you can read authorises each request.

## Shortcuts

| | Linux / Windows | macOS |
|---|---|---|
| New shell tab | Ctrl+Shift+T | Cmd+Shift+T |
| Close tab | Ctrl+Shift+W | Cmd+Shift+W |
| New worktree | Ctrl+Shift+N | Cmd+Shift+N |
| Board | Ctrl+Shift+B | Cmd+Shift+B |
| Browser | Ctrl+Shift+O | Cmd+Shift+O |
| Toggle changes panel | Ctrl+Shift+D | Cmd+Shift+D |
| Copy selection / interrupt | Ctrl+C (copies when text is selected, otherwise sends ^C) | Cmd+C |
| Paste | Ctrl+V / Ctrl+Shift+V | Cmd+V |

## Build

```sh
# once: install Rust (https://rustup.rs)
cargo build --release
./target/release/jetboost ~/code/my-project   # optional path opens that project
```

Jetboost needs `git` on your PATH, and `gh` to clone from GitHub. On Linux it runs on X11 or Wayland.
The browser is a second program, `jetboost-browser`: build it with `cargo build --release --workspace` (on Linux that needs `libwebkit2gtk-4.1-dev`; running it needs `libwebkit2gtk-4.1-0`).
Releases are built by `.github/workflows/release.yml`: push a `v*` tag matching the version in `Cargo.toml`, and it builds, packages (`packaging/package.sh`), smoke-tests and publishes every installer.

## Where things live

- Config, session and the head agent's folder: `~/.config/jetboost/` (Linux), `%APPDATA%\jetboost\` (Windows), `~/Library/Application Support/jetboost/` (macOS)
- Projects you create or clone: `~/jetboost-projects/` · new worktrees: `~/jetboost-workspaces/<project>/<branch>` (both can be changed in Settings)
- Browser notes: the `browser/notes/` folder next to the config, one file per page. Notes you send go to `.jetboost/` in the agent's worktree, which git ignores.
- Every terminal gets `JETBOOST_WORKTREE=<path>` and can run `jetboost ctl`.

## Design notes

- **Dependencies:** `eframe` (accesskit and persistence off), `portable-pty`, `vt100`, `serde`/`serde_json`, `dirs`, and `libc` on Unix. The browser adds `wry` and `tao`, in its own program. Git and GitHub go through the `git` and `gh` CLIs; notifications through the OS's own notifier.
- **Threads:** one reader thread per terminal parses into a `vt100` screen. The UI thread only paints, and repaints on output or every 10 seconds when idle.
- **Restarting:** on Unix the new version replaces the old one inside the same process (`exec`), so terminals and their programs carry on (`src/handover.rs`).
- **Release profile:** fat LTO, one codegen unit, `panic=abort`, stripped.

## Why git worktrees for AI agents?

Running several agents in one checkout means they edit the same files and break each other's builds. A git worktree is a separate working directory on its own branch that shares one `.git`. Jetboost gives every agent its own worktree, shows you which agents are working or waiting, and lets you review each branch's diff before you merge.

## License

MIT
