//! Port of main.go initSchema / migrateSchema / seedDefaults / migrateUserPasswords,
//! departments.go migrateDepartmentsToFK (+ helpers), incidents.go schema + mock-seed reconcile,
//! project_delete_requests.go schema. `init` builds the complete database and is idempotent.
use crate::error::{Res, R};
use crate::state::Ctx;
use crate::util::*;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

// backup.go settings keys
pub const SETTING_AUTO_BACKUP_ENABLED: &str = "autoBackupEnabled";
pub const SETTING_AUTO_BACKUP_INTERVAL_HOURS: &str = "autoBackupIntervalHours";
pub const SETTING_AUTO_BACKUP_MODE: &str = "autoBackupMode";
pub const SETTING_AUTO_BACKUP_DEST_DIR: &str = "autoBackupDestDir";
pub const SETTING_AUTO_BACKUP_KEEP_COUNT: &str = "autoBackupKeepCount";
pub const SETTING_AUTO_BACKUP_LAST_RUN: &str = "autoBackupLastRun";

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> {
    None
}

/// Go: initSchema + migrateSchema + repairMaintenanceKeys + seedDefaults + migrateUserPasswords (in that order).
/// Called once at startup. Must be idempotent and must never lose existing data.
pub fn init(conn: &Connection) -> R<()> {
    init_schema(conn)?;
    migrate_schema(conn)?;
    if let Err(e) = crate::perf::repair_maintenance_keys(conn) {
        log::warn!("repair maintenance keys: {}", e);
    }
    seed_defaults(conn)?;
    migrate_user_passwords(conn)?;
    Ok(())
}

/// Execute an `ALTER TABLE ... ADD COLUMN`, ignoring "duplicate column" errors (Go pattern).
fn add_column(conn: &Connection, sql: &str) -> R<()> {
    match conn.execute_batch(sql) {
        Ok(()) => Ok(()),
        Err(e) if e.to_string().to_lowercase().contains("duplicate column") => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Go: applySettingsDefaults
pub fn apply_settings_defaults(out: &mut JMap) {
    for (k, v) in [("phaseLabel", "เฟส"), ("sessionTimeoutMinutes", "480"), ("BannerText", ""), ("BannerActive", "false"), ("BannerColor", "gold")] {
        if !out.contains_key(k) {
            out.insert(k.to_string(), Value::String(v.to_string()));
        }
    }
}

/// Go: listSettings
pub fn list_settings(conn: &Connection) -> R<JMap> {
    let mut stmt = conn.prepare("SELECT key,value FROM settings")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?;
    let mut out = JMap::new();
    for r in rows {
        let (k, v) = r?;
        out.insert(k, Value::String(v));
    }
    Ok(out)
}

// ---- incidents.go incidentSchemaStmts ----
pub const INCIDENT_SCHEMA_STMTS: [&str; 4] = [
    r#"CREATE TABLE IF NOT EXISTS project_incidents (
			id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			scope_type TEXT NOT NULL DEFAULT 'site',
			scope_key TEXT DEFAULT '',
			target_project_ids TEXT DEFAULT '',
			event_type TEXT NOT NULL DEFAULT 'other',
			event_date TEXT NOT NULL,
			letter_no TEXT DEFAULT '',
			letter_date TEXT DEFAULT '',
			case_title TEXT DEFAULT '',
			title TEXT NOT NULL,
			description TEXT DEFAULT '',
			status TEXT NOT NULL DEFAULT 'open',
			files TEXT DEFAULT '[]',
			created_by TEXT DEFAULT '',
			created_at TEXT DEFAULT '',
			updated_by TEXT DEFAULT '',
			updated_at TEXT DEFAULT ''
		);"#,
    "CREATE INDEX IF NOT EXISTS idx_project_incidents_project_date ON project_incidents(project_id, event_date DESC);",
    "CREATE INDEX IF NOT EXISTS idx_project_incidents_scope_date ON project_incidents(scope_key, event_date DESC);",
    "CREATE INDEX IF NOT EXISTS idx_project_incidents_letter_no ON project_incidents(letter_no);",
];

const DELETE_REQUESTS_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS project_delete_requests (
		id TEXT PRIMARY KEY,
		project_ids TEXT NOT NULL,
		title TEXT NOT NULL DEFAULT '',
		phase_name TEXT NOT NULL DEFAULT '',
		scope TEXT NOT NULL DEFAULT 'single',
		reason TEXT NOT NULL DEFAULT '',
		status TEXT NOT NULL DEFAULT 'pending',
		requested_by TEXT NOT NULL DEFAULT '',
		requested_at TEXT NOT NULL DEFAULT '',
		reviewed_by TEXT NOT NULL DEFAULT '',
		reviewed_at TEXT NOT NULL DEFAULT '',
		review_note TEXT NOT NULL DEFAULT ''
	)"#;

const BASE_SCHEMA_STMTS: [&str; 21] = [
    r#"CREATE TABLE IF NOT EXISTS projects (
			id TEXT PRIMARY KEY,
			company TEXT,
			project_name TEXT,
			project_type TEXT,
			main_project_name TEXT,
			short_name TEXT,
			phase TEXT,
			department TEXT,
			start_date TEXT,
			kwp TEXT,
			actual_kwp TEXT DEFAULT '',
			pea_region TEXT,
			duration_years TEXT,
			duration_cycles TEXT,
			maint_freq TEXT,
			lat TEXT,
			lng TEXT,
			meter_no TEXT,
			rule_type TEXT,
			rule_value TEXT,
			vendor_contract TEXT,
			vendor_files TEXT,
			owner_contract TEXT,
			owner_files TEXT,
			default_inspector TEXT,
			project_files TEXT,
			remarks TEXT DEFAULT '',
			trial_period INTEGER NOT NULL DEFAULT 0
		);"#,
    r#"CREATE TABLE IF NOT EXISTS departments (
			id TEXT PRIMARY KEY,
			code TEXT UNIQUE NOT NULL,
			name TEXT NOT NULL,
			short_name TEXT DEFAULT '',
			folder_link TEXT DEFAULT '',
			sort_order INTEGER NOT NULL DEFAULT 100,
			active INTEGER NOT NULL DEFAULT 1,
			notes TEXT DEFAULT '',
			contact_name TEXT DEFAULT '',
			contact_phone TEXT DEFAULT '',
			contact_email TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS maintenance (
			row_id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			visit_no TEXT,
			scheduled_date TEXT,
			actual_date TEXT,
			remarks TEXT,
			files TEXT,
			cycle_matched TEXT
		);"#,
    r#"CREATE TABLE IF NOT EXISTS statuses (
			period_key TEXT PRIMARY KEY,
			status TEXT,
			inspector TEXT,
			exec_checked INTEGER DEFAULT 0,
			last_updated TEXT,
			period_ym INTEGER NOT NULL DEFAULT 0
		);"#,
    r#"CREATE TABLE IF NOT EXISTS logs (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			timestamp TEXT,
			user_name TEXT,
			action TEXT,
			detail TEXT
		);"#,
    r#"CREATE TABLE IF NOT EXISTS users (
			username TEXT PRIMARY KEY,
			password TEXT NOT NULL,
			role TEXT NOT NULL DEFAULT 'editor',
			depts TEXT NOT NULL DEFAULT 'ALL',
			show_tracking TEXT NOT NULL DEFAULT 'true',
			password_view TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS settings (
			key TEXT PRIMARY KEY,
			value TEXT
		);"#,
    r#"CREATE TABLE IF NOT EXISTS cycle_overrides (
			project_id TEXT PRIMARY KEY,
			offset_val INTEGER NOT NULL DEFAULT 0,
			cycle_from INTEGER NOT NULL DEFAULT 0,
			cycle_to INTEGER NOT NULL DEFAULT 0,
			last_update TEXT,
			update_by TEXT
		);"#,
    r#"CREATE TABLE IF NOT EXISTS cycle_override_history (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			project_id TEXT NOT NULL,
			offset_val INTEGER NOT NULL DEFAULT 0,
			cycle_display INTEGER NOT NULL DEFAULT 0,
			cycle_from INTEGER NOT NULL DEFAULT 0,
			edited_at TEXT NOT NULL,
			edited_by TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS user_sessions (
			token TEXT PRIMARY KEY,
			username TEXT NOT NULL,
			expires_at INTEGER NOT NULL
		);"#,
    r#"CREATE TABLE IF NOT EXISTS dept_vault (
			id TEXT PRIMARY KEY,
			department TEXT NOT NULL,
			category TEXT NOT NULL DEFAULT 'note',
			title TEXT NOT NULL,
			content TEXT DEFAULT '',
			url TEXT DEFAULT '',
			username TEXT DEFAULT '',
			password_enc TEXT DEFAULT '',
			contact_name TEXT DEFAULT '',
			contact_phone TEXT DEFAULT '',
			contact_email TEXT DEFAULT '',
			contact_line TEXT DEFAULT '',
			tags TEXT DEFAULT '',
			scope TEXT NOT NULL DEFAULT 'dept',
			project_id TEXT DEFAULT '',
			main_project_name TEXT DEFAULT '',
			is_public INTEGER NOT NULL DEFAULT 0,
			created_by TEXT DEFAULT '',
			created_at TEXT DEFAULT '',
			updated_by TEXT DEFAULT '',
			updated_at TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS maint_workflow (
			workflow_id TEXT PRIMARY KEY,
			group_key TEXT NOT NULL,
			target_project_ids TEXT DEFAULT '',
			visit_no TEXT DEFAULT '',
			department TEXT DEFAULT '',
			status TEXT NOT NULL DEFAULT 'in_progress',
			current_step INTEGER NOT NULL DEFAULT 1,
			started_at TEXT DEFAULT '',
			completed_at TEXT DEFAULT '',
			started_by TEXT DEFAULT '',
			maint_row_id TEXT DEFAULT '',
			scheduled_date TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS maint_workflow_steps (
			workflow_id TEXT NOT NULL,
			step_no INTEGER NOT NULL,
			letter_no TEXT DEFAULT '',
			step_date TEXT DEFAULT '',
			note TEXT DEFAULT '',
			updated_by TEXT DEFAULT '',
			updated_at TEXT DEFAULT '',
			files TEXT DEFAULT '[]',
			step_date_start TEXT DEFAULT '',
			remark TEXT DEFAULT '',
			letters TEXT DEFAULT '',
			PRIMARY KEY (workflow_id, step_no)
		);"#,
    r#"CREATE TABLE IF NOT EXISTS license_types (
			id TEXT PRIMARY KEY,
			name TEXT NOT NULL,
			alert_days INTEGER NOT NULL DEFAULT 90,
			is_other INTEGER NOT NULL DEFAULT 0,
			sort_order INTEGER NOT NULL DEFAULT 100,
			active INTEGER NOT NULL DEFAULT 1
		);"#,
    r#"CREATE TABLE IF NOT EXISTS project_licenses (
			id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			license_type_id TEXT NOT NULL,
			custom_type_name TEXT DEFAULT '',
			license_no TEXT DEFAULT '',
			start_date TEXT NOT NULL,
			duration_years REAL NOT NULL,
			expiry_date TEXT NOT NULL,
			alert_days_override INTEGER,
			notes TEXT DEFAULT '',
			renewal_status TEXT DEFAULT '',
			updated_by TEXT DEFAULT '',
			updated_at TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS project_license_history (
			id TEXT PRIMARY KEY,
			license_id TEXT NOT NULL,
			project_id TEXT NOT NULL,
			license_type_id TEXT NOT NULL,
			license_no TEXT DEFAULT '',
			start_date TEXT NOT NULL,
			expiry_date TEXT NOT NULL,
			duration_years REAL NOT NULL,
			notes TEXT DEFAULT '',
			renewed_by TEXT DEFAULT '',
			renewed_at TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS project_custom_folders (
			id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			name TEXT NOT NULL,
			disk_rel_dir TEXT DEFAULT '',
			created_by TEXT DEFAULT '',
			created_at TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS project_file_meta (
			id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			category TEXT NOT NULL,
			context_id TEXT DEFAULT '',
			folder_id TEXT DEFAULT '',
			display_name TEXT NOT NULL,
			storage_name TEXT NOT NULL,
			disk_rel_dir TEXT DEFAULT '',
			mime_type TEXT DEFAULT 'application/octet-stream',
			size_bytes INTEGER NOT NULL DEFAULT 0,
			uploaded_by TEXT DEFAULT '',
			uploaded_at TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS audit_log (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			timestamp TEXT,
			user_name TEXT,
			entity_type TEXT,
			entity_id TEXT,
			action TEXT,
			detail TEXT
		);"#,
    r#"CREATE TABLE IF NOT EXISTS notification_alerts (
			alert_key TEXT PRIMARY KEY,
			alert_type TEXT NOT NULL,
			dept_id TEXT DEFAULT '',
			title TEXT DEFAULT '',
			summary TEXT DEFAULT '',
			payload_json TEXT DEFAULT '{}',
			status TEXT NOT NULL DEFAULT 'open',
			first_sent_at TEXT DEFAULT '',
			last_sent_at TEXT DEFAULT '',
			next_remind_at TEXT DEFAULT '',
			created_at TEXT DEFAULT '',
			resolved_at TEXT DEFAULT ''
		);"#,
    r#"CREATE TABLE IF NOT EXISTS notification_log (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			sent_at TEXT NOT NULL,
			channel TEXT NOT NULL,
			alert_key TEXT DEFAULT '',
			alert_type TEXT DEFAULT '',
			dept_id TEXT DEFAULT '',
			recipient TEXT DEFAULT '',
			event TEXT DEFAULT '',
			status TEXT NOT NULL DEFAULT 'ok',
			detail TEXT DEFAULT ''
		);"#,
];

pub fn init_schema(conn: &Connection) -> R<()> {
    for st in BASE_SCHEMA_STMTS.iter() {
        conn.execute_batch(st)?;
    }
    for st in INCIDENT_SCHEMA_STMTS.iter() {
        conn.execute_batch(st)?;
    }
    Ok(())
}

pub fn migrate_schema(conn: &Connection) -> R<()> {
    add_column(conn, "ALTER TABLE projects ADD COLUMN remarks TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE maintenance ADD COLUMN actual_date_start TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE maintenance ADD COLUMN recorder_name TEXT DEFAULT ''")?;
    // วันล้างแผงจริงรายสาขา (อยู่ในแถวรอบเดียวกับช่วงภาพรวม ไม่เพิ่มจำนวนรอบ)
    add_column(conn, "ALTER TABLE maintenance ADD COLUMN site_actual_date TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE maintenance ADD COLUMN site_remarks TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE maintenance ADD COLUMN site_recorder TEXT DEFAULT ''")?;
    // ล้างหลายวัน: วันเริ่ม (ว่าง = วันเดียว) ส่วน site_actual_date คือวันสิ้นสุด
    add_column(conn, "ALTER TABLE maintenance ADD COLUMN site_actual_date_start TEXT DEFAULT ''")?;
    // กลุ่มดูแลของสาขา (ว่าง = จัดตามเขตการไฟฟ้า) และชื่อผู้ดูแลต่อ เฟส + กลุ่ม
    add_column(conn, "ALTER TABLE projects ADD COLUMN care_group TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE projects ADD COLUMN account_no TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE projects ADD COLUMN address TEXT DEFAULT ''")?;
    conn.execute_batch("CREATE TABLE IF NOT EXISTS care_owners (phase TEXT NOT NULL, care_group TEXT NOT NULL, owner TEXT NOT NULL DEFAULT '', PRIMARY KEY (phase, care_group)); CREATE TABLE IF NOT EXISTS care_modes (phase TEXT PRIMARY KEY, mode TEXT NOT NULL)")?;
    let _ = conn.execute("UPDATE license_types SET active=0 WHERE id='LT-OTHER' OR is_other=1", []);
    for (t, c) in [("project_file_meta", "disk_rel_dir TEXT DEFAULT ''"), ("project_custom_folders", "disk_rel_dir TEXT DEFAULT ''")] {
        add_column(conn, &format!("ALTER TABLE {} ADD COLUMN {}", t, c))?;
    }
    for (k, v) in [("phaseLabel", "เฟส"), ("sessionTimeoutMinutes", "480")] {
        let _ = conn.execute("INSERT OR IGNORE INTO settings(key,value) VALUES(?,?)", params![k, v]);
    }
    add_column(conn, "ALTER TABLE users ADD COLUMN show_tracking TEXT NOT NULL DEFAULT 'true'")?;
    add_column(conn, "ALTER TABLE users ADD COLUMN password_view TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE project_licenses ADD COLUMN renewal_status TEXT DEFAULT ''")?;
    for (t, c) in [
        ("maint_workflow_steps", "files TEXT DEFAULT '[]'"),
        ("maint_workflow_steps", "step_date_start TEXT DEFAULT ''"),
        ("maint_workflow_steps", "remark TEXT DEFAULT ''"),
        ("maint_workflow_steps", "letters TEXT DEFAULT ''"),
        ("dept_vault", "contact_line TEXT DEFAULT ''"),
        ("dept_vault", "scope TEXT NOT NULL DEFAULT 'dept'"),
        ("dept_vault", "project_id TEXT DEFAULT ''"),
        ("dept_vault", "main_project_name TEXT DEFAULT ''"),
    ] {
        add_column(conn, &format!("ALTER TABLE {} ADD COLUMN {}", t, c))?;
    }
    add_column(conn, "ALTER TABLE projects ADD COLUMN trial_period INTEGER NOT NULL DEFAULT 0")?;
    add_column(conn, "ALTER TABLE projects ADD COLUMN actual_kwp TEXT DEFAULT ''")?;
    let _ = conn.execute("UPDATE dept_vault SET scope='dept' WHERE scope IS NULL OR TRIM(scope)=''", []);
    add_column(conn, "ALTER TABLE statuses ADD COLUMN period_ym INTEGER NOT NULL DEFAULT 0")?;
    crate::perf::backfill_status_period_ym(conn)?;
    migrate_departments_to_fk(conn)?;
    crate::perf::ensure_schema_indexes(conn)?;
    let _ = conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_cycle_override_history_project ON cycle_override_history(project_id, id DESC)");
    let _ = conn.execute("DELETE FROM cycle_overrides WHERE offset_val=0", []);
    let _ = conn.execute(
        "INSERT INTO cycle_override_history(project_id,offset_val,cycle_display,edited_at,edited_by)
		SELECT co.project_id, co.offset_val, 0, co.last_update, co.update_by FROM cycle_overrides co
		WHERE co.offset_val != 0 AND COALESCE(co.last_update,'') != ''
		AND NOT EXISTS (SELECT 1 FROM cycle_override_history h WHERE h.project_id=co.project_id LIMIT 1)",
        [],
    );
    for (t, c) in [
        ("departments", "notify_emails TEXT DEFAULT ''"),
        ("departments", "notify_webhook_url TEXT DEFAULT ''"),
        ("cycle_override_history", "cycle_from INTEGER NOT NULL DEFAULT 0"),
        ("cycle_overrides", "cycle_from INTEGER NOT NULL DEFAULT 0"),
        ("cycle_overrides", "cycle_to INTEGER NOT NULL DEFAULT 0"),
    ] {
        add_column(conn, &format!("ALTER TABLE {} ADD COLUMN {}", t, c))?;
    }
    let _ = conn.execute(
        "UPDATE cycle_overrides SET
		cycle_from=COALESCE((SELECT h.cycle_from FROM cycle_override_history h WHERE h.project_id=cycle_overrides.project_id ORDER BY h.id DESC LIMIT 1),0),
		cycle_to=COALESCE((SELECT h.cycle_display FROM cycle_override_history h WHERE h.project_id=cycle_overrides.project_id ORDER BY h.id DESC LIMIT 1),0)
		WHERE offset_val != 0 AND (COALESCE(cycle_from,0)=0 OR COALESCE(cycle_to,0)=0)",
        [],
    );
    for (k, v) in [
        ("notifyEnabled", "false"),
        ("notifyEmailEnabled", "true"),
        ("notifyWebhookEnabled", "true"),
        ("smtpPort", "587"),
        ("smtpTls", "true"),
        ("notifyWeeklyWeekday", "1"),
        ("notifyWeeklyHour", "8"),
        ("appBaseUrl", "http://localhost:8092"),
    ] {
        let _ = conn.execute("INSERT OR IGNORE INTO settings(key,value) VALUES(?,?)", params![k, v]);
    }
    for st in INCIDENT_SCHEMA_STMTS.iter() {
        conn.execute_batch(st)?;
    }
    add_column(conn, "ALTER TABLE project_incidents ADD COLUMN party_letters TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE project_incidents ADD COLUMN case_title TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE project_incidents ADD COLUMN recorder_name TEXT DEFAULT ''")?;
    add_column(conn, "ALTER TABLE project_incidents ADD COLUMN category TEXT DEFAULT 'problem'")?;
    add_column(conn, "ALTER TABLE project_incidents ADD COLUMN category_label TEXT DEFAULT ''")?;
    let _ = conn.execute("UPDATE project_incidents SET case_title=title WHERE COALESCE(TRIM(case_title),'')='' AND COALESCE(TRIM(title),'')!=''", []);
    let _ = conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_project_incidents_case ON project_incidents(project_id, case_title)");
    reconcile_incident_mock_seed(conn)?;
    ensure_project_delete_requests_schema(conn)
}

/// Go: ensureProjectDeleteRequestsSchema
pub fn ensure_project_delete_requests_schema(conn: &Connection) -> R<()> {
    conn.execute_batch(DELETE_REQUESTS_SCHEMA)?;
    Ok(())
}

pub fn migrate_user_passwords(conn: &Connection) -> R<()> {
    let pending: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT username, password FROM users")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut v = Vec::new();
        for r in rows {
            let (u, p) = r?;
            if !crate::auth::is_bcrypt_hash(&p) && !crate::auth::is_sha256_hash(&p) {
                v.push((u, p));
            }
        }
        v
    };
    for (u, p) in pending {
        let hp = crate::auth::hash_password(&p)?;
        let secret = crate::auth::vault_secret(conn)?;
        let pv = crate::auth::vault_encrypt(&p, &secret);
        conn.execute("UPDATE users SET password=?, password_view=? WHERE username=?", params![hp, pv, u])?;
    }
    Ok(())
}

pub fn seed_defaults(conn: &Connection) -> R<()> {
    let admin_hash = crate::auth::hash_password("admin")?;
    conn.execute(
        "INSERT OR IGNORE INTO users(username,password,role,depts,show_tracking) VALUES('admin',?,'admin','ALL','true')",
        params![admin_hash],
    )?;
    let secret = crate::auth::vault_secret(conn)?;
    let admin_view = crate::auth::vault_encrypt("admin", &secret);
    let _ = conn.execute("UPDATE users SET password_view=? WHERE username='admin' AND COALESCE(password_view,'')=''", params![admin_view]);
    for (k, v) in [("BannerText", ""), ("BannerActive", "false"), ("BannerColor", "gold"), ("phaseLabel", "เฟส"), ("sessionTimeoutMinutes", "480")] {
        conn.execute("INSERT OR IGNORE INTO settings(key,value) VALUES(?,?)", params![k, v])?;
    }
    for (k, v) in [
        (SETTING_AUTO_BACKUP_ENABLED, "false"),
        (SETTING_AUTO_BACKUP_INTERVAL_HOURS, "24"),
        (SETTING_AUTO_BACKUP_MODE, "data"),
        (SETTING_AUTO_BACKUP_DEST_DIR, ""),
        (SETTING_AUTO_BACKUP_KEEP_COUNT, "14"),
        (SETTING_AUTO_BACKUP_LAST_RUN, ""),
    ] {
        conn.execute("INSERT OR IGNORE INTO settings(key,value) VALUES(?,?)", params![k, v])?;
    }
    Ok(())
}

// ---------------- departments.go: migrateDepartmentsToFK and helpers ----------------

fn sanitize_dept_code(name: &str, seq: usize) -> String {
    let code: String = name.trim().chars().filter(|c| c.is_alphanumeric() || *c == '.' || *c == '-' || *c == '_').collect();
    let code = code.trim().to_string();
    if code.is_empty() {
        return format!("D{:03}", seq);
    }
    code.chars().take(20).collect()
}

fn unique_dept_code(base: &str, used: &mut HashSet<String>) -> String {
    if !used.contains(base) {
        used.insert(base.to_string());
        return base.to_string();
    }
    for i in 2..1000 {
        let mut cand = format!("{}{}", base, i);
        if cand.chars().count() > 24 {
            cand = format!("D{:03}", i);
        }
        if !used.contains(&cand) {
            used.insert(cand.clone());
            return cand;
        }
    }
    format!("D{:03}", used.len() + 1)
}

fn departments_has_text_id(conn: &Connection) -> R<bool> {
    let mut stmt = conn.prepare("PRAGMA table_info(departments)")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default())))?;
    let (mut has_code, mut id_type) = (false, String::new());
    for r in rows {
        let (name, ctype) = r?;
        if name.eq_ignore_ascii_case("id") {
            id_type = ctype.to_uppercase();
        }
        if name.eq_ignore_ascii_case("code") {
            has_code = true;
        }
    }
    Ok(has_code && id_type.contains("TEXT"))
}

fn ensure_department_fk_columns(conn: &Connection) -> R<()> {
    for (t, d) in [
        ("projects", "department_id TEXT DEFAULT ''"),
        ("users", "dept_ids TEXT DEFAULT ''"),
        ("dept_vault", "department_id TEXT DEFAULT ''"),
        ("maint_workflow", "department_id TEXT DEFAULT ''"),
    ] {
        add_column(conn, &format!("ALTER TABLE {} ADD COLUMN {}", t, d))?;
    }
    Ok(())
}

fn rebuild_departments_table(conn: &Connection) -> R<()> {
    let old: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT name, COALESCE(folder_link,'') FROM departments ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    conn.execute_batch("DROP TABLE IF EXISTS departments_new")?;
    conn.execute_batch(
        "CREATE TABLE departments_new (
		id TEXT PRIMARY KEY,
		code TEXT UNIQUE NOT NULL,
		name TEXT NOT NULL,
		short_name TEXT DEFAULT '',
		folder_link TEXT DEFAULT '',
		sort_order INTEGER NOT NULL DEFAULT 100,
		active INTEGER NOT NULL DEFAULT 1,
		notes TEXT DEFAULT '',
		contact_name TEXT DEFAULT '',
		contact_phone TEXT DEFAULT '',
		contact_email TEXT DEFAULT ''
	)",
    )?;
    let mut used = HashSet::new();
    for (i, (name, link)) in old.iter().enumerate() {
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        let id = format!("DEPT-{:03}", i + 1);
        let code = unique_dept_code(&sanitize_dept_code(name, i + 1), &mut used);
        let sort_order = (i + 1) * 10;
        conn.execute(
            "INSERT INTO departments_new(id,code,name,short_name,folder_link,sort_order,active) VALUES(?,?,?,?,?,?,1)",
            params![id, code, name, "", link, sort_order as i64],
        )?;
    }
    conn.execute_batch("DROP TABLE departments")?;
    conn.execute_batch("ALTER TABLE departments_new RENAME TO departments")?;
    Ok(())
}

fn ensure_department_extra_columns(conn: &Connection) -> R<()> {
    for d in [
        "code TEXT DEFAULT ''",
        "short_name TEXT DEFAULT ''",
        "sort_order INTEGER NOT NULL DEFAULT 100",
        "active INTEGER NOT NULL DEFAULT 1",
        "notes TEXT DEFAULT ''",
        "contact_name TEXT DEFAULT ''",
        "contact_phone TEXT DEFAULT ''",
        "contact_email TEXT DEFAULT ''",
    ] {
        add_column(conn, &format!("ALTER TABLE departments ADD COLUMN {}", d))?;
    }
    Ok(())
}

fn backfill_department_codes(conn: &Connection) -> R<()> {
    let rows: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, COALESCE(code,''), name FROM departments ORDER BY sort_order ASC, id ASC")?;
        let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        it.collect::<Result<_, _>>()?
    };
    let mut used = HashSet::new();
    let mut seq = 1usize;
    for (id, code, name) in rows {
        if !code.trim().is_empty() {
            used.insert(code);
            continue;
        }
        let code = unique_dept_code(&sanitize_dept_code(&name, seq), &mut used);
        seq += 1;
        conn.execute("UPDATE departments SET code=? WHERE id=?", params![code, id])?;
    }
    Ok(())
}

fn department_name_map(conn: &Connection) -> R<(HashMap<String, String>, HashMap<String, String>)> {
    let mut name_to_id = HashMap::new();
    let mut id_to_name = HashMap::new();
    let mut stmt = conn.prepare("SELECT id, lower(trim(name)), COALESCE(code,'') FROM departments")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?;
    for r in rows {
        let (id, lname, code) = r?;
        if !lname.is_empty() {
            name_to_id.insert(lname.clone(), id.clone());
        }
        if !code.is_empty() {
            name_to_id.insert(code.trim().to_lowercase(), id.clone());
        }
        id_to_name.insert(id, lname);
    }
    let mut stmt2 = conn.prepare("SELECT id, name FROM departments")?;
    let rows2 = stmt2.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for r in rows2 {
        let (id, name) = r?;
        id_to_name.insert(id, name);
    }
    Ok((name_to_id, id_to_name))
}

fn backfill_department_fks(conn: &Connection) -> R<()> {
    let (name_to_id, id_to_name) = department_name_map(conn)?;
    let resolve = |dept_id: &str, dept_name: &str| -> Option<(String, String)> {
        let mut did = dept_id.trim().to_string();
        let mut dname = dept_name.to_string();
        if did.is_empty() {
            if let Some(id) = name_to_id.get(&dept_name.trim().to_lowercase()) {
                did = id.clone();
            }
        }
        if did.is_empty() {
            return None;
        }
        if let Some(n) = id_to_name.get(&did) {
            if !n.is_empty() {
                dname = n.clone();
            }
        }
        Some((did, dname))
    };

    let projects: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, COALESCE(department_id,''), COALESCE(department,'') FROM projects")?;
        let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        it.collect::<Result<_, _>>()?
    };
    for (id, did, dname) in projects {
        if let Some((d, n)) = resolve(&did, &dname) {
            let _ = conn.execute("UPDATE projects SET department_id=?, department=? WHERE id=?", params![d, n, id]);
        }
    }
    for (table, id_col, name_col) in [("dept_vault", "id", "department"), ("maint_workflow", "workflow_id", "department")] {
        let batch: Vec<(String, String, String)> = {
            let mut stmt = conn.prepare(&format!("SELECT {}, COALESCE(department_id,''), COALESCE({},'') FROM {}", id_col, name_col, table))?;
            let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            it.collect::<Result<_, _>>()?
        };
        for (id, did, dname) in batch {
            if let Some((d, n)) = resolve(&did, &dname) {
                let _ = conn.execute(&format!("UPDATE {} SET department_id=?, {}=? WHERE {}=?", table, name_col, id_col), params![d, n, id]);
            }
        }
    }
    let users: Vec<(String, String, String)> = {
        let mut stmt = conn.prepare("SELECT username, COALESCE(dept_ids,''), COALESCE(depts,'') FROM users")?;
        let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        it.collect::<Result<_, _>>()?
    };
    for (uname, dept_ids, depts) in users {
        let raw_ids = dept_ids.trim().to_string();
        let raw_depts = depts.trim().to_string();
        let source = if raw_ids.is_empty() { raw_depts } else { raw_ids.clone() };
        if source.is_empty() || source.eq_ignore_ascii_case("ALL") {
            if raw_ids.is_empty() {
                let _ = conn.execute("UPDATE users SET dept_ids='ALL' WHERE username=?", params![uname]);
            }
            continue;
        }
        let mut ids: Vec<String> = Vec::new();
        for part in source.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if part.to_uppercase().starts_with("DEPT-") {
                ids.push(part.to_string());
                continue;
            }
            if let Some(id) = name_to_id.get(&part.to_lowercase()) {
                ids.push(id.clone());
            }
        }
        let resolved = ids.join(",");
        if resolved.is_empty() {
            continue;
        }
        if resolved != raw_ids {
            let _ = conn.execute("UPDATE users SET dept_ids=? WHERE username=?", params![resolved, uname]);
        }
    }
    Ok(())
}

pub fn migrate_departments_to_fk(conn: &Connection) -> R<()> {
    let flag: Option<String> = conn.query_row("SELECT COALESCE(value,'') FROM settings WHERE key='deptFkMigrated'", [], |r| r.get(0)).optional()?;
    if flag.unwrap_or_default() != "1" {
        ensure_department_fk_columns(conn)?;
        if !departments_has_text_id(conn)? {
            rebuild_departments_table(conn)?;
        } else {
            ensure_department_extra_columns(conn)?;
        }
        backfill_department_codes(conn)?;
        let _ = conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('deptFkMigrated','1')", []);
    }
    backfill_department_fks(conn)
}

// ---------------- incidents.go: reconcileIncidentMockSeed ----------------

fn reconcile_incident_mock_seed(conn: &Connection) -> R<()> {
    if std::env::var("PEA_SEED_INCIDENT_DEMO").map(|v| v == "1").unwrap_or(false) {
        seed_incident_mock_data(conn)
    } else {
        remove_incident_mock_seed(conn)
    }
}

fn remove_incident_mock_seed(conn: &Connection) -> R<()> {
    const MOCK_COMPANY: &str = "บริษัท ตัวอย่าง NEXUS จำกัด";
    for id in ["INC-DEMO-001", "INC-DEMO-002", "INC-DEMO-003", "INC-DEMO-004", "INC-DEMO-005"] {
        conn.execute("DELETE FROM project_incidents WHERE id=?", params![id])?;
    }
    for id in ["DEMO-INC-SITE-A", "DEMO-INC-SITE-B", "DEMO-INC-SITE-C"] {
        for stmt in [
            "DELETE FROM maintenance WHERE project_id=?",
            "DELETE FROM project_licenses WHERE project_id=?",
            "DELETE FROM project_license_history WHERE project_id=?",
            "DELETE FROM project_file_meta WHERE project_id=?",
            "DELETE FROM project_custom_folders WHERE project_id=?",
            "DELETE FROM project_incidents WHERE project_id=?",
        ] {
            conn.execute(stmt, params![id])?;
        }
        conn.execute("DELETE FROM projects WHERE id=? AND company=?", params![id, MOCK_COMPANY])?;
    }
    Ok(())
}

fn seed_incident_mock_data(conn: &Connection) -> R<()> {
    let (dept_id, dept_name, dept_code) = ("DEPT-001", "แผนกจัดการธุรกิจพลังงานทดแทน 2", "ผธท.2");
    let (main_name, phase) = ("โครงการตัวอย่างเหตุการณ์ NEXUS", "เฟส 1");
    let pids = ["DEMO-INC-SITE-A", "DEMO-INC-SITE-B", "DEMO-INC-SITE-C"];
    let _ = conn.execute(
        "INSERT OR IGNORE INTO departments(id,code,name,short_name,active) VALUES(?,?,?,?,1)",
        params![dept_id, dept_code, dept_name, dept_code],
    );
    let remark = "ข้อมูล mock สำหรับทดสอบโมดูลเหตุการณ์/หนังสือ (ผธท.2)";
    for (id, short, region, meter) in [
        (pids[0], "อาคาร A", "กฟน.1", "M-INC-A"),
        (pids[1], "อาคาร B", "กฟน.1", "M-INC-B"),
        (pids[2], "อาคาร C", "กฟน.2", "M-INC-C"),
    ] {
        conn.execute(
            "INSERT OR IGNORE INTO projects(
			id,company,project_name,project_type,main_project_name,short_name,phase,department,department_id,
			start_date,kwp,pea_region,duration_years,duration_cycles,maint_freq,lat,lng,meter_no,
			rule_type,rule_value,vendor_contract,vendor_files,owner_contract,owner_files,default_inspector,project_files,remarks,trial_period
		) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![
                id, "บริษัท ตัวอย่าง NEXUS จำกัด", short, "nationwide", main_name, short, phase, dept_name, dept_id,
                "2024-01-01", "250", region, "20", "240", "quarterly", "13.7563", "100.5018", meter,
                "first_day", "1", "", "[]", "", "[]", "", "[]", remark, 0
            ],
        )?;
        let _ = conn.execute("UPDATE projects SET department=?, department_id=?, remarks=? WHERE id=?", params![dept_name, dept_id, remark, id]);
    }
    let _ = conn.execute("DELETE FROM departments WHERE id='DEPT-INC-MOCK' AND NOT EXISTS (SELECT 1 FROM projects WHERE department_id='DEPT-INC-MOCK')", []);

    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let anchor = pids[0];
    let all_ids = pids.join(",");
    let phase_key = format!("NW::{}::{}", main_name, phase);
    let case_storm = "แผงเสียหายจากพายุ";
    let case_inverter = "ความผิดปกติของอินเวอร์เตอร์ อาคาร B";
    let indiv0 = format!("INDIV::{}", anchor);
    let indiv1 = format!("INDIV::{}", pids[1]);
    // id, project, scopeType, scopeKey, targets, eventType, eventDate, letterNo, letterDate, caseTitle, title, description, status
    let rows: Vec<[&str; 13]> = vec![
        ["INC-DEMO-001", anchor, "site", &indiv0, anchor, "vendor_report", "2024-03-15", "Vendor-001/2567", "2024-03-16", case_storm, "แจ้งเหตุแผงเสียหาย", "Vendor แจ้งว่าแผงโซลาร์บางส่วนเสียหายจากพายุฤดูร้อน ขอเข้าตรวจสอบ", "monitoring"],
        ["INC-DEMO-002", anchor, "phase", &phase_key, &all_ids, "pea_to_customer", "2024-03-22", "กฟภ. 456/2567", "2024-03-22", case_storm, "แจ้งลูกค้าเรื่องเหตุแผงเสียหาย", "กฟภ. มีหนังสือแจ้งลูกค้าให้ทราบความคืบหน้าและแผนซ่อม", "open"],
        ["INC-DEMO-003", anchor, "site", &indiv0, anchor, "customer_to_pea", "2024-04-01", "CUST-78/2567", "2024-04-01", case_storm, "ลูกค้าขอเลื่อนวันเข้าซ่อม", "ลูกค้าขอเลื่อนวันปฏิบัติงานเป็นสัปดาห์ถัดไป", "resolved"],
        ["INC-DEMO-004", anchor, "phase", &phase_key, &all_ids, "pea_internal", "2024-04-10", "กฟภ.ภายใน 12/2567", "2024-04-10", case_storm, "บันทึกภายในเรื่องแผนบำรุงรักษาพิเศษ", "บันทึกภายในเพื่อประสานแผนก O&M หลังเหตุพายุ", "closed"],
        ["INC-DEMO-005", pids[1], "site", &indiv1, pids[1], "other", "2025-01-20", "กฟภ. 89/2568", "2025-01-21", case_inverter, "ตรวจพบความผิดปกติของอินเวอร์เตอร์", "พบ error code ชั่วคราวที่อินเวอร์เตอร์อาคาร B — ติดตามผล", "open"],
    ];
    for r in rows {
        conn.execute(
            "INSERT OR IGNORE INTO project_incidents(
			id,project_id,scope_type,scope_key,target_project_ids,event_type,event_date,letter_no,letter_date,case_title,title,description,status,files,created_by,created_at,updated_by,updated_at
		) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
            params![r[0], r[1], r[2], r[3], r[4], r[5], r[6], r[7], r[8], r[9], r[10], r[11], r[12], "[]", "admin", now, "admin", now],
        )?;
        let _ = conn.execute(
            "UPDATE project_incidents SET case_title=?, title=?, description=?, event_type=?, letter_no=?, letter_date=?, status=? WHERE id=?",
            params![r[9], r[10], r[11], r[5], r[7], r[8], r[12], r[0]],
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts(conn: &Connection) -> Vec<(String, i64)> {
        let tables: Vec<String> = {
            let mut s = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name").unwrap();
            s.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        tables
            .into_iter()
            .map(|t| {
                let n: i64 = conn.query_row(&format!("SELECT COUNT(*) FROM \"{}\"", t), [], |r| r.get(0)).unwrap();
                (t, n)
            })
            .collect()
    }

    #[test]
    fn fresh_db_init_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        init(&conn).unwrap();
        let a = counts(&conn);
        init(&conn).unwrap();
        assert_eq!(a, counts(&conn));
        for t in ["projects", "project_incidents", "project_delete_requests", "notification_log", "departments", "users"] {
            assert!(a.iter().any(|(n, _)| n == t), "missing table {}", t);
        }
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM users WHERE username='admin'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        let v: String = conn.query_row("SELECT value FROM settings WHERE key='deptFkMigrated'", [], |r| r.get(0)).unwrap();
        assert_eq!(v, "1");
    }

    #[test]
    fn real_go_database_migrates_without_data_loss() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data.sqlite");
        if !src.exists() {
            eprintln!("skip: {:?} not found", src);
            return;
        }
        let dir = std::env::temp_dir().join(format!("sam-schema-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dst = dir.join("data.sqlite");
        std::fs::copy(&src, &dst).unwrap();
        let conn = Connection::open(&dst).unwrap();
        let before = counts(&conn);
        init(&conn).unwrap();
        let after = counts(&conn);
        for (t, n) in &before {
            let m = after.iter().find(|(x, _)| x == t).map(|x| x.1).unwrap_or(-1);
            // users may gain the admin row; settings gain defaults; departments/incidents mock cleanup only removes DEMO rows
            assert!(m >= *n || t == "project_incidents" || t == "projects" || t == "cycle_overrides", "table {} lost rows: {} -> {}", t, n, m);
        }
        init(&conn).unwrap();
        assert_eq!(after, counts(&conn), "second init changed data");
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
