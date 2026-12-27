# Solar Asset Manager (SAM) — Rust + SQLite

PEA NEXUS O&M server rewritten from Go to Rust (axum + rusqlite). Uses the same UI and the same `data.sqlite`.

* Install on Windows Server: unzip a release, run `install.bat` (Windows Service, auto-start at boot, firewall rule).
* Auto-update: checks GitHub Releases every 6 h (`AUTO_UPDATE`, `UPDATE_TOKEN` for private repo in `server.env`); `sam-server.exe update` to force.
* Publish a version: `git tag v1.0.12 && git push origin v1.0.6` (GitHub Actions builds + publishes).
* Dev: `cargo run` (set `WEB_DIR=web` for UI hot reload). See `docs/PORTING.md`.
* Test before every release: `cargo test` (needs Node.js for the JavaScript check). CI runs the same command and a release is not published when it fails.
  * `tests/regression.rs` starts the real server on a temporary database and uses every main feature over HTTP.
  * `tests/upgrade.rs` opens a database created by v1.0.0 and checks that no existing row is lost.
  * `tests/ui.rs` checks the page, its JavaScript syntax, its buttons, and that every RPC the UI calls exists.
  * New feature = add a test for it. A failing old test means existing behaviour changed: fix the code, not the test, unless the change is intended.
