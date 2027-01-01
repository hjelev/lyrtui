# Development

## Build from source

```sh
git clone https://github.com/hjelev/lyrtui
cd lyrtui
cargo build --release
# binary at: target/release/lyrtui
```

### Nix

The repository is also a flake (Linux, and macOS on Apple Silicon):

```sh
nix build      # build and run the tests; binary at: result/bin/lyrtui
nix develop    # shell with the Rust toolchain and OpenSSL
```

The package version comes from `Cargo.toml`, so a release needs no change to `flake.nix`. `nix flake update` moves to a newer nixpkgs.

### Debian packages

`packaging/build-deb.sh` repackages a released Linux tarball as a `.deb`. The release workflow runs it through `.github/workflows/build-deb.yml`, which is listed in `dist-workspace.toml`; run `dist generate` after changing that file.

### Releases

Pushing a version tag such as `0.3.3` starts the release workflow, which builds the packages, creates the GitHub Release, and publishes to Homebrew and crates.io. The crates.io step (`.github/workflows/publish-crates.yml`) uses [trusted publishing](https://crates.io/docs/trusted-publishing), so no token is stored in the repository.

## Common commands

```sh
cargo run           # run with debug build
cargo test          # run tests
cargo clippy -- -D warnings   # lint (warnings are errors)
```

CI (`.github/workflows/ci.yml`) runs clippy, the test suite, a release build and `cargo audit` on every push to `main` and on pull requests.

## Architecture

| File | Role |
|------|------|
| `main.rs` | Terminal setup, event loop |
| `app.rs` | All mutable state; `AppMsg` channel types |
| `ui.rs` | Pure ratatui rendering (no async, no side effects) |
| `handlers.rs` | Keyboard and mouse handling |
| `events.rs` | Crossterm key events → `Action` enum |
| `filter.rs` | Local list filter (`/`) |
| `api.rs` | JSON-RPC client for the server |
| `background.rs` | Background polling and fetches |
| `artwork.rs` | Image protocols, thumbnail encoding and cache |
| `discovery.rs` | UDP broadcast server discovery |
| `config.rs` | TOML config load/save |
| `cli.rs` | Command-line flags that run without the UI |
| `utils.rs` | Shared helpers |
| `test_util.rs` | Mock server for tests |

Network I/O runs in background `tokio` tasks that send results to the UI over `mpsc` channels, so the render loop never blocks on it.

### Performance

- Each frame builds only the visible rows, so long lists such as *All Tracks* stay fast.
- Thumbnails are resized and encoded for the terminal in a background task, so drawing never waits for an image.
- The thumbnail cache holds 300 entries and evicts the least recently shown first. Thumbnails that failed while the server was unreachable are retried after reconnecting.
