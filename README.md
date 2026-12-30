# BarWren

BarWren is a small Windows 11 app that shows a card on your desktop for each long-running job of Claude Code, Codex or your own terminal.

![demo](docs/demo.gif)

## Install

1. Download `BarWren_<version>_x64-setup.exe` from the [releases page](https://github.com/Evrenus/BarWren/releases).
2. Check the file. See [The Windows warning](#the-windows-warning).
3. Run it. It installs for your user only and does not need administrator rights.
4. Start BarWren from the Start menu. Its icon appears in the notification area of the taskbar.

The installer puts the app in `%LOCALAPPDATA%\BarWren` and adds the subfolder `bin`, which holds only the command `barwren`, to your user PATH. Terminals that are already open do not see the new PATH, so open a new one.

### The Windows warning

BarWren is not code-signed. When you start the installer, Windows can show a blue window with the text "Windows protected your PC". It means that Windows does not know the publisher and has not seen this file often enough to trust it. It does not mean that Windows found malware, and it does not mean that the file is safe.

Compare the SHA-256 hash of your download with the line for the same file in `SHA256SUMS.txt` on the releases page:

```powershell
Get-FileHash .\BarWren_0.1.0_x64-setup.exe
```

If the hashes differ, delete the file. If they are equal, you have the file that the release page offers. The hash says nothing about whether you should trust the project. The source code is here, and you can [build it yourself](#build-from-source).

If you decide to run it, select "More info" and then "Run anyway". Keep SmartScreen switched on.

### Portable ZIP

`BarWren_<version>_x64-portable.zip` holds the same two programs without an installer. Extract it, start `barwren-app.exe`, and use `bin\barwren.exe` in a terminal. To use the command `barwren` everywhere, run `.\bin\barwren.exe setup path`. Before you delete the folder, undo that with `.\bin\barwren.exe setup path --remove`.

Portable means that there is no installer. The app still keeps its settings in your user profile. See [Privacy](#privacy).

## Start in 30 seconds

Start the app, open a new terminal, and run:

```powershell
barwren demo
```

Example cards appear for about 25 seconds. One of them fails on purpose. Then try a real job:

```powershell
barwren run --title "Build app" -- npm run build
```

The output and the exit code of the command stay the same.

## Set up Claude Code

```powershell
barwren setup claude
```

Then restart your Claude Code sessions. The command changes two things:

- `~/.claude.json`: adds the MCP server `barwren`
- `~/.claude/skills/barwren-long-task-progress/SKILL.md`: tells Claude Code when to show a card

If you use `CLAUDE_CONFIG_DIR`, both are in that folder.

## Set up Codex

```powershell
barwren setup codex
```

Then restart your Codex sessions. The command changes two things:

- `~/.codex/config.toml`: adds the MCP server `barwren`. If you use `CODEX_HOME`, the file is in that folder.
- `~/.agents/skills/barwren-long-task-progress/SKILL.md`: tells Codex when to show a card

Codex runs commands in a sandbox, and the sandbox usually blocks the connection to the app. That is why Codex uses the MCP server of BarWren, which runs outside the sandbox. Do not weaken the sandbox for BarWren.

### Backups and removal

Before `setup` changes an existing file, it saves a copy next to it, for example `.claude.json.barwren-backup-20261230T101500123Z`. It keeps the five newest copies. All other content of the file stays as it is. These copies can contain the same secrets as the original.

To undo the setup:

```powershell
barwren setup claude --remove
barwren setup codex --remove
```

## Command line

Run a command and show it as a card:

```powershell
barwren run --title "Run tests" -- cargo test
```

BarWren looks for progress in the output, for example `42%` or `3/15`. If your program writes it in an unusual form, describe it with a regular expression. One group is a percentage, two groups are the current and the total number:

```powershell
barwren run --title "Render" --pattern "frame (\d+) of (\d+)" -- my-renderer scene.json
```

Control a card from a script:

```powershell
$id = barwren start --title "Migrate data" --total 3
barwren update $id --current 1 --step "Orders"
barwren update $id --current 2 --step "Invoices"
barwren done $id
```

| Command | What it does |
| --- | --- |
| `barwren run [--title T] [--pattern REGEX] -- COMMAND` | Runs a command and shows it as a card |
| `barwren start --title T [--total N] [--step S]` | Starts a card and prints its id |
| `barwren update ID [--current N] [--total N] [--step S]` | Updates a card. `--percent P` replaces `--current` and `--total` |
| `barwren done ID` | Marks the card as done |
| `barwren fail ID [--message M]` | Marks the card as failed |
| `barwren list` | Lists the cards |
| `barwren mcp` | The MCP server. Coding agents start it, not you |
| `barwren setup claude\|codex [--remove]` | Sets up a coding agent, or undoes that |
| `barwren demo` | Shows example cards |

`run` and `start` detect whether Claude Code or Codex called them. To set it yourself, use `--source claude-code`, `--source codex` or `--source other`. `barwren help <command>` shows every option.

## What a card shows

| Part | Meaning |
| --- | --- |
| Title | The text that you or the agent gave. For `run` without a title, the name of the program |
| Source and project | Claude Code, Codex or Other, and the name of the repository or folder |
| Large value | The percentage, the steps such as `3/15`, or the elapsed time when the progress is unknown |
| Bar | The progress. It keeps moving when the progress is unknown |
| Step | What happens now, if the job reports it |
| Time left | An estimate from the recent speed. Before there is enough progress, the elapsed time is here |
| "No update for 10m" | The job has reported nothing for that long. It can still be running |
| Done or Failed | The result. Done stays for 2 seconds. Failed stays for 10 seconds and also sends a Windows notification |

"Hide" removes a card from the panel. Click the tray icon to hide the panel or to show all cards again. Right-click it for compact mode, always on top and start with Windows.

## Privacy

- BarWren has no telemetry, no account and no update check. The app and the command do not use the network and open no HTTP port.
- The command talks to the app through a Windows named pipe that belongs to your user.
- `barwren run` sends the app only the title, the source, the name of the project folder, the progress numbers, the elapsed time and, after a failure, `Exit code N`. It never sends the command line, the arguments, the environment or the output. It reads the output on the spot to find the progress.
- With `start`, `update`, `fail` and the MCP tools, the app gets the texts that you or the agent pass. Do not put secrets in a title, step or message.
- Cards exist only in memory. The text of a failure is also in its Windows notification, which goes away when you quit BarWren and after 12 hours at the latest.
- The settings file `%APPDATA%\io.github.evrenus.barwren\settings.json` holds the window position, compact mode and always on top. `%LOCALAPPDATA%\io.github.evrenus.barwren` holds the notification icon.

## FAQ

**What happens when the app is closed?**
Your job runs as usual, without a card. `barwren run` tries again every 5 seconds, so a card appears when you start the app later. `start`, `update`, `done` and `fail` print a warning and still succeed, so scripts do not break.

**Does it slow down my job?**
Hardly. `barwren run` copies the output through a pipe and never waits for the app while the job runs. At the end it takes at most 0.3 seconds to report the result. If a background process still holds the output open, it waits for that output a little longer.

**How much memory and CPU does it use?**
On the PC of the author, the app needs about 15 MB of memory and 1 % of one CPU core while a bar moves. Windows needs about 3 % of a core more to put the picture on the screen. Without cards, the app uses no CPU time.

**Why is there no percentage?**
Many programs do not print their progress. BarWren shows a percentage only when it finds a real one, and the elapsed time otherwise. Use `--pattern` when the output has progress that BarWren does not recognize.

**Why did the colors or the progress bar of my program disappear?**
`barwren run` reads the output through a pipe. Some programs check for a terminal and then switch off colors or progress bars. Many have an option to force them, for example `--color=always`.

**Does Hide stop the job?**
No. It only hides the card. To stop a job, press Ctrl+C in its terminal.

**Why does `barwren run -- dir` not work?**
`dir`, `echo` and `copy` are part of the shell and not programs. Use `barwren run -- cmd /c dir`.

**How do I run a PowerShell script?**
`barwren run --title "Deploy" -- powershell -File .\deploy.ps1`, or `pwsh` for PowerShell 7.

**Does it keep a history?**
No. A card is gone shortly after its job ends.

**Why did a card disappear while the work goes on?**
A card from `start` or from the MCP server goes away after 60 minutes without an update. A card from an MCP server also goes away when the agent session ends. Cards from `run` stay until the job ends.

**Does it run on Windows 10, macOS or Linux?**
It is made for Windows 11 on x64. Windows 10 is not supported, although it may work. There is no version for macOS or Linux, because the app and the connection use Windows features.

**How do I update?**
Run the new installer. Jobs that run through `barwren` go on. If you let the installer remove the old version first, "Start with Windows" is switched off, so switch it on again in the tray menu.

**How do I uninstall?**
1. Run `barwren setup claude --remove` and `barwren setup codex --remove`, if you used them. The uninstaller does not touch the files of Claude Code and Codex.
2. Uninstall BarWren in the Windows settings under "Installed apps". Select "Delete the application data" to remove the settings too.

The uninstaller removes the PATH entry and the autostart entry. If a `barwren.exe` is still running, it is moved to your temporary folder, so that its job can finish.

## Build from source

You need Windows 11, [rustup](https://rustup.rs), Node.js 24 and the Visual Studio Build Tools with "Desktop development with C++".

```powershell
git clone https://github.com/Evrenus/BarWren.git
cd BarWren
powershell -ExecutionPolicy Bypass -File scripts\package.ps1
```

The installer, the portable ZIP and `SHA256SUMS.txt` are then in `dist`. [CONTRIBUTING.md](CONTRIBUTING.md) describes the development setup.

## Security

Please report security problems in private. See [SECURITY.md](SECURITY.md).

## License

[MIT](LICENSE)
