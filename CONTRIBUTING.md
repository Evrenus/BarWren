# Contributing

Bug reports and small, focused pull requests are welcome. For a larger change, please open an issue first.

## Set up

You need Windows 11, [rustup](https://rustup.rs), Node.js 24 and the Visual Studio Build Tools with "Desktop development with C++". rustup installs the toolchain of `rust-toolchain.toml` by itself.

```powershell
.\scripts\build-ui.ps1
.\scripts\stage.ps1 -Placeholder
cargo test --workspace --locked
```

The first two commands are needed once before cargo can compile the app: the app embeds `app/ui/dist`, and its build script expects the file `app/staging/barwren.exe`. The placeholder is empty. `scripts/package.ps1` replaces it with the real command.

If PowerShell refuses to run the scripts, use `powershell -ExecutionPolicy Bypass -File scripts\build-ui.ps1`.

## Layout

| Folder | Content |
| --- | --- |
| `protocol` | Messages, limits, validation and the named pipe. Shared by the other two crates |
| `cli` | The command `barwren`: `run`, manual cards, the MCP server and `setup` |
| `app` | The desktop app (Tauri 2) |
| `app/ui` | The cards (React, TypeScript) |
| `app/installer` | Additions to the installer template of Tauri |
| `scripts` | Build and packaging |

## Checks

CI runs these for every pull request:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

And in `app/ui`:

```powershell
npm run lint
npm run format:check
npm run typecheck
npm test
npm run build
```

## Rules

- A job must never fail, wait or change its output because of BarWren.
- Nothing about a job leaves the PC, and the command line, arguments, environment and output of a job never reach the app.
- Treat everything that arrives over the pipe as untrusted.
- Add a test for changed behavior, and an entry in `CHANGELOG.md` when users notice the change.

## Release

1. Set the version in `Cargo.toml` and run `cargo check`, which updates `Cargo.lock`.
2. In `CHANGELOG.md`, replace "Unreleased" at the version with the date. Merge both to `main`.
3. Push the tag `v<version>` on that commit. The release workflow runs the checks and creates a draft release.
4. Test the installer of the draft, then publish it.
