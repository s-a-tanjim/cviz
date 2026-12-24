# Development

```bash
cargo build --release          # binary at target/release/cviz
cargo run -- --demo
cargo test
cargo fmt --all
cargo clippy --all-targets -- -D warnings
```

Release packaging and the installer can be checked locally the same way CI does:

```bash
cargo build --release --target x86_64-unknown-linux-gnu
bash scripts/package-release.sh x86_64-unknown-linux-gnu   # writes dist/, smoke-tests the unpacked archive
```

## CI

One workflow, `.github/workflows/ci.yml`, runs on every push, pull request and `v*` tag:

1. **checks:** `Cargo.toml`/`Cargo.lock`/tag version agreement, `cargo fmt`, `cargo clippy -D warnings`, `shellcheck` on the shell scripts, and a syntax check of the PowerShell scripts.
2. **build:** on native runners for each release target (Linux x86_64/aarch64 musl, macOS Apple Silicon/Intel, Windows x64): tests, release build, `scripts/package-release.sh` (packages and smoke-tests the archive: `.tar.gz`, or `.zip` on Windows), and an installer test that upgrades an older install from the fresh package, then checks a repeat run is a no-op: `scripts/test-install.sh` for `install.sh`, `scripts/test-install.ps1` for `install.ps1` (which also checks the user `PATH` entry is added and removed).
3. **release:** tags only, and only after every check and build passes. Re-verifies each checksum, writes `SHA256SUMS` and publishes the GitHub release with the archives, `install.sh` and `install.ps1`. Versions with a suffix such as `0.2.0-rc1` are published as prereleases, which the installer's "latest" skips.

## Releasing

1. Bump `version` in `Cargo.toml`, run `cargo build` so `Cargo.lock` updates, and commit both.
2. Push a matching tag:

   ```bash
   git tag v0.2.0 && git push origin v0.2.0
   ```

Users update by re-running the install command.
