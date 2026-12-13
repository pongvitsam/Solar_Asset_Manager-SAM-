# Porting guide (Go -> Rust)

Go source (reference, read-only): `C:\Users\User\Desktop\PEA NEXUS VERSION\PEA-NEXTUS-Portable1.8 NEW\*.go` (parent of this repo folder).

## Build env (Windows, bash tool)
```
export PATH="$HOME/.cargo/bin:$LOCALAPPDATA/Microsoft/WinGet/Packages/BrechtSanders.WinLibs.POSIX.UCRT_Microsoft.Winget.Source_8wekyb3d8bbwe/mingw64/bin:$PATH"
cargo check
```
Toolchain is stable-x86_64-pc-windows-gnu. `rusqlite` is `bundled`. Add crates with `cargo add` ONLY if truly needed (SMTP etc.).

## Conventions
* Handlers are **synchronous**; they run inside `spawn_blocking`. Use `rusqlite` directly. `ctx.db()?` returns a pooled `Connection`; take ONE per handler and pass `&Connection` to helpers (nested queries OK; for transactions use `conn.unchecked_transaction()?`).
* JSON stays dynamic (`serde_json::Value` / `JMap`) so the UI's JS is unchanged. **Response shapes, key names, Thai messages and SQL must match the Go code exactly** (the existing `data.sqlite` must keep working untouched).
* Business denials = `Ok(json!({"status":"error","message":"..."}))` (not `Err`). `Err(AppError)` only for unexpected failures (same as Go `return nil, err`).
* Each module exposes `pub fn dispatch(ctx:&Ctx, method:&str, args:&[Value]) -> Option<Res>` and matches the same method names as Go `dispatchRPC` (main.go ~490-968; read it for arg decoding). Args are positional (`arg_str(args,0)`, `arg_map(args,1)`...).
* Shared helpers already written: `util.rs` (to_string/to_int/to_bool/new_id/json_string/...), `auth.rs` (sessions, require_valid_session / require_admin_user / require_mutating_user, vault_*, log_action, log_audit_record, get_user_record, hash/verify password).
* Helpers you need from a module you do NOT own: call them as `crate::<owner>::<go_name_in_snake_case>(conn, ...)` — signature = Go args, with `&Connection` replacing `ctx/a.db`. To make your worktree compile, add a temporary stub with that exact name in the owner's stub file. **Stubs you add outside your own files are discarded at integration**; only your owned files are collected.
* Go's `a.db.QueryRowContext` NULL handling: use `Option<T>`/`COALESCE`. Timestamps: Go `time.Now().Format(time.RFC3339)` == `chrono::Local::now().to_rfc3339()` style (seconds precision, local offset) — match the Go format by using `chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%:z")`.
* Write unit tests in the module (`#[cfg(test)]`) for pure logic; port relevant cases from `smoke_test.go` if they touch your area.
* Do NOT touch: main.rs, web.rs, rpc.rs, state.rs, auth.rs, util.rs, config.rs, db.rs, error.rs, updater.rs, service.rs (owned by the lead). If you need a change there, say so in your final report.

## Module ownership (Go source -> Rust file)
| Rust file | Go source |
|---|---|
| schema.rs (+ `schema::init`) | main.go 981-1363 initSchema/migrateSchema, 1429-1510 migrateUserPasswords/seedDefaults, repairMaintenanceKeys (find it), applySettingsDefaults |
| users.rs | main.go 2030-2345 (admin users, updateSystemSettings, audit logs), `cli_reset_password` (tools/resetadmin) |
| features.rs, perf.rs, sysstatus.rs | features.go (non-handler parts), perf.go, main.go 5943-end getSystemStatus |
| projects.rs | main.go 1666-2029 (getAllData & list*), 2350-3197 (projects, bulk, maintenance visit, cycle overrides, phase) incl. saveProject/deleteProject |
| departments.rs, incidents.rs, delete_requests.rs | departments.go, incidents.go, project_delete_requests.go |
| files.rs, backup.rs | files.go, backup.go |
| notifications.rs, importer.rs | notifications.go, main.go 3198-3997 export/import |
| vault.rs, workflow.rs, license.rs | main.go 4206-4649, 4650-5056, 5057-5942 |
