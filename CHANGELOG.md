# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - Unreleased

### Added

- Desktop panel with a card for each job: progress, elapsed time, estimated time left, step and result.
- Tray icon with compact mode, always on top and start with Windows.
- Windows notification when a job fails.
- `barwren run` shows any command as a card and keeps its output and exit code. It finds the progress in the output, or with `--pattern`.
- `barwren start`, `update`, `done`, `fail` and `list` for scripts.
- MCP server (`barwren mcp`) with the tools `start_task`, `update_task` and `finish_task`.
- `barwren setup claude` and `barwren setup codex`, with backups and `--remove`.
- `barwren demo` with example cards.
- Installer for the current user, and a portable ZIP.

[0.1.0]: https://github.com/Evrenus/BarWren/releases/tag/v0.1.0
