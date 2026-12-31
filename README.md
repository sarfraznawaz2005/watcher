<div align="center">

<img src="assets/watch.png" width="72" alt="">

# Watch

**See what your AI agents change in your code, while they do it.**

A small, fast Windows app that shows every file edit live, whichever AI tool is making it.

[**Download for Windows**](https://github.com/sarfraznawaz2005/watcher/releases/latest) · [How to use it](#how-to-use-it) · [Questions](#questions)

[![Release](https://img.shields.io/github/v/release/sarfraznawaz2005/watcher)](https://github.com/sarfraznawaz2005/watcher/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Windows 10 and 11](https://img.shields.io/badge/Windows-10%20%7C%2011-0078d4)

</div>

![Watch showing the changes an agent made to a project, side by side](docs/changes.png)

AI agents edit many files quickly, and the terminal scrolls past most of it. Watch sits next to your agent and shows what is really happening to your project: which files changed, what changed in them, and what deserves a second look.

It watches the folder, not the tool. So it works with **Claude Code, Codex, Gemini CLI, OpenCode, Cursor, Aider**, any other agent, and your own editor.

## Why you'll like it

- **Follow the work live.** Watch opens each file as it is edited. When an agent saves several at once, you see them one after another.
- **Replay every edit.** The timeline keeps each step, even those that were overwritten or undone later, and it is still there after you close Watch.
- **Undo any step.** Put a file back to any point in its timeline. Watch asks first, and the replaced version stays in the timeline.
- **Catch risky changes.** An amber triangle marks removed or disabled tests, large deletions, password files and secret keys.
- **Give better feedback.** Select lines, write a note, and copy all your notes as one message for your agent, with files, line numbers and code.
- **Keep track of your review.** Tick off files as you check them. If the agent edits one again, the tick goes away.
- **Stay out of the way.** One program file of a few megabytes, no installer and no account. Large diffs open quickly.

| Replay each edit, and restore any of them | Write notes for your agent |
| --- | --- |
| ![The timeline with every edit](docs/timeline.png) | ![Writing a note about selected lines](docs/note.png) |

<details>
<summary><b>Dark theme</b></summary>

![Watch in the dark theme, with changes in one column](docs/dark.png)

</details>

## Install

1. Download the zip from the [latest release](https://github.com/sarfraznawaz2005/watcher/releases/latest) and unpack it where you want to keep it.
2. Start `Watch.exe`. It offers to add **Watch Changes** to the right-click menu of folders.

You need 64-bit Windows 10 or 11 and [Git for Windows](https://git-scm.com/download/win).

> [!NOTE]
> The program is not signed yet, so Windows may warn you the first time. Choose **More info**, then **Run anyway**. You can also [build it yourself](#build-it-yourself).

## How to use it

1. **Open.** Right-click your project folder and choose **Watch Changes**. It has to be a git project.
2. **Start clean.** Commit your own work, or choose **Set checkpoint now**, so you see only what the agent does.
3. **Follow.** Turn on **Follow** and give your agent its task.
4. **Review.** Press `N` for the next change, and `R` to mark a file as reviewed and go to the next.
5. **Ask for fixes.** Select lines and press `C` to write a note. Copy all notes from the top bar and paste them to your agent.
6. **Finish.** Commit when you are happy.

Press `F1` in Watch for help and the meaning of every colour and dot.

### Open Watch by itself with Claude Code

Watch can open on its own as soon as Claude Code changes code in a git project. It stays closed for questions, commits and changes to documents. This uses a [hook](https://code.claude.com/docs/en/hooks), a small script that Claude Code runs for you.

First turn on **Watch Changes** in the right-click menu (Watch asks on first start, or see Settings), because the script finds Watch through it. Then let Claude Code do the rest. Paste this:

```text
Set up a user-level hook that opens my Watch app when you change code.

1. Download https://raw.githubusercontent.com/sarfraznawaz2005/watcher/main/integrations/claude-code/open-watch.ps1
   to .claude/hooks/open-watch.ps1 in my home folder. Read it and tell me in short what it does.
2. In .claude/settings.json in my home folder, set "bashEditDiffEnabled" to true and add two hooks.
   Keep all my other settings and hooks:
   - PreToolUse, matcher "Edit|Write|NotebookEdit"
   - PostToolUse, matcher "Bash"
   Both are of type "command", with "async": true and "timeout": 10, and run:
   powershell -NoProfile -ExecutionPolicy Bypass -File "$HOME/.claude/hooks/open-watch.ps1"
3. Check that settings.json is still valid JSON, and tell me to restart Claude Code.
```

<details>
<summary><b>Or set it up by hand</b></summary>

1. Save [`open-watch.ps1`](integrations/claude-code/open-watch.ps1) as `%USERPROFILE%\.claude\hooks\open-watch.ps1`.
2. Add this to `%USERPROFILE%\.claude\settings.json`. If you already have `hooks`, add these entries to them.

   ```json
   {
     "bashEditDiffEnabled": true,
     "hooks": {
       "PreToolUse": [
         {
           "matcher": "Edit|Write|NotebookEdit",
           "hooks": [
             {
               "type": "command",
               "command": "powershell -NoProfile -ExecutionPolicy Bypass -File \"$HOME/.claude/hooks/open-watch.ps1\"",
               "timeout": 10,
               "async": true
             }
           ]
         }
       ],
       "PostToolUse": [
         {
           "matcher": "Bash",
           "hooks": [
             {
               "type": "command",
               "command": "powershell -NoProfile -ExecutionPolicy Bypass -File \"$HOME/.claude/hooks/open-watch.ps1\"",
               "timeout": 10,
               "async": true
             }
           ]
         }
       ]
     }
   }
   ```

3. Restart Claude Code.

</details>

Watch opens a moment after the first edit, and Claude does not wait for it. That edit is in **Changes**, but may not be a step of its own in the timeline. If you close Watch, it stays closed until your next request that changes code. To remove the hook, delete the two entries and the script.

### More it can do

- Compare with your last commit, with a checkpoint (even after the agent commits), or with the branch you started from.
- View changes side by side, in one column, or in the whole file, with the exact words highlighted.
- Copy all changes as a prompt, to get a second opinion from another AI. Files that may hold passwords are left out.
- Watch several projects at once, each in its own window that remembers its place.
- Keep it on top of your other windows, and see-through until you move the mouse over it (in Settings).
- Look inside recent commits, and read any file in the project.

<details>
<summary><b>Keyboard shortcuts</b></summary>

| Key | Does |
| --- | --- |
| `F` | Follow on or off |
| `↑` `↓` | Previous or next file, or edit |
| `N` `P` | Next or previous change in the file |
| `R` | Mark as reviewed, then next file |
| `C` | Note for the agent about the selected lines |
| `1` `2` `3` | Split, Unified, Full file |
| `W` | Ignore whitespace |
| `Ctrl+F` | Find in this file |
| `Ctrl` `+` `−` `0` | Code size |
| `Ctrl+O` | Open another project |
| `Ctrl+,` | Settings |
| `F5` | Refresh |
| `F1` | Help |

</details>

## Questions

**Does it send my code anywhere?**
No. Watch has no internet features, no account and no tracking. Text leaves it only when you copy it.

**Can it change my files?**
Only when you ask it to restore a version, and it asks you to confirm first. It reads git without taking locks, so it does not get in the way of your agent.

**What does it save, and where?**
Settings and timelines are in `%APPDATA%\Watch`, as ordinary files that are not encrypted. Timelines contain earlier versions of your code. They use 250 MB at most and are deleted after 30 days. You can change both, up to 1 GB, or turn it off in Settings. Contents of files whose names suggest passwords, such as `.env`, are not saved.

**Why does it say "Last edit 2m ago" while my agent is working?**
Watch sees saved files. It can't see an agent thinking, running tests or building.

**It says my project “belongs to another Windows account”. Why?**
Git does not open projects that were created by another account, for example before you changed PCs. If the project is yours, click **Trust this project** and it opens.

**How do I remove it?**
Turn off the right-click menu item in Settings, then delete `Watch.exe` and the folder `%APPDATA%\Watch`.

## Build it yourself

You need [Rust](https://rustup.rs) with the MSVC tools.

```
cargo build --release
cargo test --release
```

The program is then `target\release\watch.exe`. `build.bat` runs the tests and makes the same package as a release, in `dist`.

<details>
<summary><b>How the code fits together</b></summary>

| File | Role |
| --- | --- |
| `engine.rs` | Watches the folder, runs `git status`, records edits, keeps checkpoints, restores files |
| `history.rs`, `store.rs` | Timelines on disk and in memory, kept under their size limits |
| `git.rs` | Git calls that never take locks an agent might need |
| `pairs.rs` | Recognises files renamed without `git mv` |
| `risk.rs` | Decides which changes deserve a warning |
| `review.rs`, `notes.rs` | Notes, reviewed marks and prompts |
| `loader.rs`, `diff.rs`, `syntax.rs` | Loads and compares files in the background; syntax colours |
| `view.rs` | Draws the diff, and only the rows you can see |
| `session.rs`, `app.rs`, `widgets.rs`, `theme.rs`, `help.rs` | Project state and the interface |
| `placement.rs`, `windows.rs`, `fade.rs` | Window positions, one window per project, and the see-through window |
| `agents.rs`, `shell.rs` | Finds running agents; Explorer menu and editors |

</details>

<details>
<summary><b>Releasing a version</b> (for maintainers)</summary>

- `push.bat` commits and pushes. Claude Code writes the commit message when it is installed.
- `release.bat` asks for the version, tests, builds and packs it, writes the notes from the commits, and publishes the release on GitHub. It needs `gh auth login` once. Or give the number: `release.bat 1.0.0`.

</details>

Found a bug or have an idea? [Open an issue](https://github.com/sarfraznawaz2005/watcher/issues).

## License

[MIT](LICENSE)
