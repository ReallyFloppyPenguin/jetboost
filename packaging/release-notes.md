Download the file for your computer.

| Your computer | File |
|---|---|
| Windows 10 / 11 (64-bit) | `Jetboost-…-windows-x64-setup.exe`: run it (installs for you only, no admin needed) |
| macOS 11+ (Apple silicon and Intel) | `Jetboost-…-macos-universal.dmg`: open it, drag **Jetboost** to Applications, then right-click → Open the first time |
| Debian, Ubuntu, Mint | `jetboost_…_amd64.deb`: `sudo apt install ./jetboost_…_amd64.deb` |
| Any Linux (x64) | `Jetboost-…-linux-x64.AppImage`: `chmod +x` it, then run it |

The `.zip` and `.tar.gz` files hold the same app, unpacked, if you'd rather not install it. `SHA256SUMS.txt` lists every file's checksum.

**First-run notes**
- The builds aren't signed yet. Windows SmartScreen may say "unrecognized app": click *More info → Run anyway*. On macOS, right-click → Open, or run `xattr -dr com.apple.quarantine /Applications/Jetboost.app`.
- Jetboost needs `git`. Install the coding agents you want to use (Claude Code, Codex, Gemini CLI, OpenCode, Aider) so they're on your PATH; the head agent runs on whichever one it finds.
- Cloning from GitHub uses the [GitHub CLI](https://cli.github.com): run `gh auth login` once.
- The same binary is the command-line tool: `jetboost .` opens the current repository, and `jetboost ctl help` lists the commands the head agent uses.

See the [README](https://github.com/ReallyFloppyPenguin/jetboost#readme) for everything else.
