# Contributing

Bug reports and small, focused pull requests are welcome. For a larger change, please open an issue first.

## Set up

You need Windows 11, [rustup](https://rustup.rs), Node.js 24 and the Visual Studio Build Tools with "Desktop development with C++". rustup installs the toolchain of `rust-toolchain.toml` by itself.

```powershell
cargo test --workspace --locked
```

Node.js is needed only for `scripts/package.ps1`, which builds the installer, and for the icons. If PowerShell refuses to run the script, use `powershell -ExecutionPolicy Bypass -File scripts\package.ps1`.

A debug build shows other looks without a change of the Windows settings. Set `BARWREN_TEST_LOOK` to `light`, `dark`, `contrast`, `still` (no motion), `compact` or a text size such as `2.0`. Separate several with commas. With `BARWREN_TEST_PIPE`, a debug build of the app and of the command use their own pipe, next to an installed BarWren.

## Layout

| Folder | Content |
| --- | --- |
| `protocol` | Messages, limits, validation and the named pipe. Shared by the other two crates |
| `cli` | The command `barwren`: `run`, manual cards, the MCP server and `setup` |
| `app` | The desktop app. `app/src/gui` draws the cards with Windows Composition and DirectWrite. The rest has no window and has unit tests |
| `app/installer` | Additions to the installer template of the Tauri bundler |
| `tools` | The Tauri bundler and the icon generator, from npm |
| `scripts` | Build and packaging |

## Checks

CI runs these for every pull request:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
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
