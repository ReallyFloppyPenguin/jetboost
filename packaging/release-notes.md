Download the file for your computer.

| Your computer | File |
|---|---|
| Windows 10 / 11 (64-bit) | `Jetboost-…-windows-x64-setup.exe`: run it (installs for you only, no admin needed) |
| macOS 11+ (Apple silicon and Intel) | `Jetboost-…-macos-universal.dmg`: open it, drag **Jetboost** to Applications, then right-click → Open the first time |
| Debian, Ubuntu, Mint | `jetboost_…_amd64.deb`: `sudo apt install ./jetboost_…_amd64.deb` |
| Any Linux (x64) | `Jetboost-…-linux-x64.AppImage`: `chmod +x` it, then run it |

The `.zip` and `.tar.gz` files hold the same app, unpacked, if you'd rather not install it. `SHA256SUMS.txt` lists every file's checksum.

**New in 0.1.8**
- Claude Code agents that share a worktree each reopen their own chat. Before, they could all come back as copies of the newest one. No chats were lost: type `/resume` in an agent to get a missing one back.
- The first time you open a project after updating, agents that were already paused and share a worktree may ask which chat to open.
- Several Codex agents in one worktree now ask which chat to open, instead of all opening the newest.

**Updating from 0.1.6 or older** stops running terminals one last time, because the old version carries out that update. If you use the `.zip` or `.tar.gz`, download this version by hand to get the browser.

**First-run notes**
- The builds aren't signed yet. Windows SmartScreen may say "unrecognized app": click *More info → Run anyway*. On macOS, right-click → Open, or run `xattr -dr com.apple.quarantine /Applications/Jetboost.app`.
- Jetboost needs `git`. Install the coding agents you want to use (Claude Code, Codex, Gemini CLI, OpenCode, Aider) so they're on your PATH; the head agent runs on whichever one it finds.
- On Linux, the built-in browser needs WebKitGTK: `sudo apt install libwebkit2gtk-4.1-0`, or your distribution's `webkit2gtk-4.1` package. Everything else works without it.
- Cloning from GitHub uses the [GitHub CLI](https://cli.github.com): run `gh auth login` once.
- The same binary is the command-line tool: `jetboost .` opens the current repository, and `jetboost ctl help` lists the commands the head agent uses.

See the [README](https://github.com/ReallyFloppyPenguin/jetboost#readme) for everything else.
