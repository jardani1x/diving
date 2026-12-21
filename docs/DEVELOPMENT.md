# Developing Diving

## Build

Diving builds with Rust 1.97 (pinned in `rust-toolchain.toml`; rustup
installs it on first use).

```
cargo build --release -p diving -p diving-app    # target\release\diving.exe, diving-app.exe
cargo run -p diving -- doctor                    # run a command from the source tree
cargo run -p diving -- mcp --fake                # a simulated desktop, on any OS
```

Everything but the Windows backends compiles and is tested on Linux and
macOS too; `--fake` serves `FakePlatform` there.

## Checks

CI runs these; run them before you push:

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

From Linux, also check that the Windows code compiles (needs
`rustup target add x86_64-pc-windows-gnu` and mingw-w64's gcc):

```
cargo clippy --workspace --all-targets --locked --target x86_64-pc-windows-gnu -- -D warnings
```

`print!` and `println!` are refused by Clippy outside
`crates/diving/src/control.rs`: `diving mcp` speaks MCP on stdout, and a
stray line there would break every client.

## Tests that need a desktop

These are marked `#[ignore]` and run on CI's Windows runner, which has a
real interactive desktop. On your PC they move the mouse and type, so
leave the PC alone while they run.

```
cargo test -p diving-windows --lib -- --ignored --test-threads=1        # hooks put back after Windows removes them
cargo test -p diving-windows --test e2e -- --ignored --test-threads=1      # backends, against diving-fixture.exe
cargo test -p diving --test desktop -- --ignored --test-threads=1          # diving mcp on the real desktop
cargo test -p diving-app --test app -- --ignored --test-threads=1          # the tray app
```

A test that starts `diving` on the real desktop with settings looser than
the defaults must record them as accepted first, or Diving holds them back
(see `settings()` in `crates/diving/tests/desktop.rs`).

What CI cannot do (real mouse and keyboard, touch, pen, scaling, several
monitors, assistive tools) is in [TESTING.md](TESTING.md), the list to run
by hand before a release.

## CI

`.github/workflows/ci.yml` has three jobs:

| Job | Runs on | What it does |
|---|---|---|
| Linux | ubuntu-latest | fmt, Clippy, tests, and Clippy for the Windows target |
| Windows | windows-latest | build, tests, the desktop tests above |
| Package | windows-latest | `packaging\build.ps1`, then `packaging\install-test.ps1`; uploads the MSI and ZIP as the `diving-windows-x64` artifact |

## Generated files

Two files are generated, and tests fail when they are out of date:

| File | Regenerate with | Checked by |
|---|---|---|
| `docs/TOOLS.md` | `cargo run -p diving -- tools --markdown > docs/TOOLS.md` | `tooldoc::tests::the_tools_reference_is_up_to_date` |
| `THIRD_PARTY_NOTICES.md` | `cargo about generate --locked -c packaging/about.toml packaging/about.hbs -o THIRD_PARTY_NOTICES.md` | `tests/notices.rs` |

`cargo about` is installed with `cargo install cargo-about --features cli`.
When a new dependency's licence is not in `accepted` in
`packaging/about.toml`, check that the licence lets Diving ship the crate
before adding it there.

`docs/CONFIGURATION.md` is written by hand, but a test
(`config::tests::the_reference_documents_every_setting`) fails when a
setting in the commented defaults is missing from it.

## Release

1. Set `version` under `[workspace.package]` in `Cargo.toml` (all four crates share it) and
   run `cargo check` to update `Cargo.lock`.
2. Regenerate the two files above.
3. Run [TESTING.md](TESTING.md) on a real PC.
4. Push; take the MSI and ZIP from the Package job's artifact.

To build the packages yourself: install the WiX Toolset 5
(`dotnet tool install --global wix --version 5.0.2`, needs the .NET SDK)
and run `pwsh packaging\build.ps1` from the repository root. It writes
`dist\diving-<version>-x64.msi` and `.zip`. `pwsh packaging\install-test.ps1`
installs the MSI for your account, checks it, and uninstalls it.

WiX 5 is used on purpose: its licence is MS-RL. Later WiX releases ship
their binaries under a maintenance-fee licence.

The MSI installs for the current user only (no administrator rights):
the programs go to `%LOCALAPPDATA%\Programs\Diving`, which is added to
the user's PATH; `diving-app` starts at sign-in (HKCU `Run`) and from the
Start menu. Its UpgradeCode in `packaging/diving.wxs` must never change,
or a new version will install beside the old one instead of replacing it.

## Where things are

See [ARCHITECTURE.md](ARCHITECTURE.md). In short: a new tool goes into
`crates/diving-core/src/tools.rs` (its schema and description) and
`engine/` (its policy and execution), with a `Platform` method if it
needs the OS, implemented in `FakePlatform` and `WindowsPlatform`.
Anything a tool may do that the user would not want must go through the
policy, and its test goes into the engine's tests with `FakePlatform`.
