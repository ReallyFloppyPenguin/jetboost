# Jetboost: lightweight Agent Development Environment (ADE) in Rust

[![build](https://github.com/ReallyFloppyPenguin/jetboost/actions/workflows/release.yml/badge.svg)](https://github.com/ReallyFloppyPenguin/jetboost/actions/workflows/release.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS-informational)

**Jetboost** is a free, open-source, native **Agent Development Environment** for Linux, Windows and macOS.
It runs many AI coding agents side by side: **Claude Code, OpenAI Codex CLI, Gemini CLI, OpenCode, Aider**, or any CLI agent.
Each one works in its own **git worktree**, so parallel agents never overwrite each other's files.

It has no Electron, no webview and no Node runtime. It's a single **6 MB binary** that sits at under 2% CPU when idle, a lightweight alternative to Electron-based ADEs.

**[Website](https://reallyfloppypenguin.github.io/jetboost/) · [Download](https://github.com/ReallyFloppyPenguin/jetboost/releases)**

![Jetboost agent development environment: repositories and git worktrees in the sidebar, agent terminals, git changes panel](docs/screenshot.png)

## Features

- **Repos → worktrees sidebar.** Add any git repo and every worktree shows up with a live status dot:
  🟢 working · 🟡 finished, needs you · 🔵 idle · ⚪ exited.
- **One-click worktrees.** Pick a branch and an optional base, choose an agent and an optional task prompt. Jetboost runs `git worktree add` and starts the agent with the task.
- **Built-in terminals.** Real PTYs on every OS (ConPTY on Windows), 256-colour and truecolor, scrollback, mouse selection and copy, bracketed paste. They answer cursor and device queries, so TUI agents start up properly.
- **Multiple agents per worktree** as tabs.
- **Changes panel.** Live `git status` plus a coloured diff for the selected worktree.
- **Attention tracking.** When an agent goes quiet in the background, its worktree turns amber, the window title shows `N working, M waiting`, and the OS taskbar/dock flashes.
- **Configurable agent presets** (command, plus a template used when a task is given). You can also set the shell, font size, worktree folder and editor.
- Open a worktree in your editor (`code` by default) or the file manager. Remove worktrees, optionally deleting the branch too.

## Shortcuts

| | Linux / Windows | macOS |
|---|---|---|
| New shell tab | Ctrl+Shift+T | Cmd+Shift+T |
| Close tab | Ctrl+Shift+W | Cmd+Shift+W |
| New worktree | Ctrl+Shift+N | Cmd+Shift+N |
| Toggle changes panel | Ctrl+Shift+D | Cmd+Shift+D |
| Copy selection / interrupt | Ctrl+C (copies when text is selected, otherwise sends ^C) | Cmd+C |
| Paste | Ctrl+V / Ctrl+Shift+V | Cmd+V |
| Newline in agent prompt | Shift+Enter | Shift+Enter |

## Build

```sh
# once: install Rust (https://rustup.rs)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

cargo build --release
./target/release/jetboost ~/code/my-project   # optional path opens that repo
```

Requirements: `git` on your PATH. On Linux you need an X11 or Wayland session; the build needs no system `-dev` packages, because winit loads the display libraries at runtime.
`.github/workflows/release.yml` builds release binaries for Linux x86_64, Windows x86_64 and macOS (arm64 and x86_64). Push a `v*` tag to publish them.

## Where things live

- Config: `~/.config/jetboost/config.json` (Linux), `%APPDATA%\jetboost\config.json` (Windows), `~/Library/Application Support/jetboost/config.json` (macOS)
- New worktrees: `~/jetboost-workspaces/<repo>/<branch>` (you can change this in Settings)
- Every terminal gets `JETBOOST_WORKTREE=<path>` in its environment.

## Design notes

- **Dependencies:** `eframe` (with accesskit and persistence turned off), `portable-pty`, `vt100`, `serde`/`serde_json` and `dirs`. Git goes through the `git` CLI, not libgit2.
- **Threads:** each terminal has one reader thread that parses into a `vt100` screen. The UI thread only paints, and repaints only on output or about once a second when idle.
- **Release profile:** fat LTO, one codegen unit, `panic=abort`, stripped.

## Why git worktrees for AI agents?

Running several agents in one checkout means they edit the same files and break each other's builds. A git worktree is a separate working directory on its own branch that shares one `.git`. Jetboost gives every agent its own worktree, shows you which agents are working or waiting, and lets you review each branch's diff before you merge.

## License

MIT
