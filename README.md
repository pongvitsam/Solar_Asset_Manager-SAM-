# Solar Asset Manager (SAM) — Rust + SQLite

PEA NEXUS O&M server rewritten from Go to Rust (axum + rusqlite). Uses the same UI and the same `data.sqlite`.

* Install on Windows Server: unzip a release, run `install.bat` (Windows Service, auto-start at boot, firewall rule).
* Auto-update: checks GitHub Releases every 6 h (`AUTO_UPDATE`, `UPDATE_TOKEN` for private repo in `server.env`); `sam-server.exe update` to force.
* Publish a version: `git tag v1.0.12 && git push origin v1.0.6` (GitHub Actions builds + publishes).
* Dev: `cargo run` (set `WEB_DIR=web` for UI hot reload). See `docs/PORTING.md`.
