//! Port of perf.go (non-template parts): index creation, period_ym backfill, repairMaintenanceKeys.
//! configureSQLite lives in db.rs; template reloading no longer applies (assets are served from disk by web.rs).
use crate::error::{Res, R};
use crate::state::Ctx;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::HashMap;

/// Return Some(result) if this module handles `method`, else None.
pub fn dispatch(_ctx: &Ctx, _method: &str, _args: &[Value]) -> Option<Res> {
    None
}

/// Go: yearMonthToInt — "YYYY-M" / "YYYY-MM" -> YYYYMM
pub fn year_month_to_int(ym: &str) -> Option<i64> {
    let (y, m) = ym.trim().split_once('-')?;
    if y.len() != 4 || !y.bytes().all(|b| b.is_ascii_digit()) || m.is_empty() || m.len() > 2 || !m.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(y.parse::<i64>().ok()? * 100 + m.parse::<i64>().ok()?)
}

/// Go: periodKeyToInt — uses the part after the last '_'
pub fn period_key_to_int(period_key: &str) -> Option<i64> {
    let s = period_key.trim();
    let i = s.rfind('_')?;
    year_month_to_int(&s[i + 1..])
}

/// Go: ensureSchemaIndexes
pub fn ensure_schema_indexes(conn: &Connection) -> R<()> {
    for st in [
        "CREATE INDEX IF NOT EXISTS idx_maintenance_project_id ON maintenance(project_id)",
        "CREATE INDEX IF NOT EXISTS idx_statuses_period_ym ON statuses(period_ym)",
        "CREATE INDEX IF NOT EXISTS idx_projects_department_id ON projects(department_id)",
        "CREATE INDEX IF NOT EXISTS idx_project_licenses_project_id ON project_licenses(project_id)",
        "CREATE INDEX IF NOT EXISTS idx_statuses_period_key ON statuses(period_key)",
        "CREATE INDEX IF NOT EXISTS idx_cycle_override_history_project ON cycle_override_history(project_id, id DESC)",
    ] {
        conn.execute_batch(st)?;
    }
    Ok(())
}

/// Go: backfillStatusPeriodYM
pub fn backfill_status_period_ym(conn: &Connection) -> R<()> {
    let pending: Vec<(String, i64)> = {
        let mut stmt = conn.prepare("SELECT period_key FROM statuses WHERE COALESCE(period_ym,0)=0")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut v = Vec::new();
        for r in rows {
            let k = r?;
            if let Some(ym) = period_key_to_int(&k) {
                v.push((k, ym));
            }
        }
        v
    };
    if pending.is_empty() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare("UPDATE statuses SET period_ym=? WHERE period_key=?")?;
        for (k, ym) in &pending {
            stmt.execute(params![ym, k])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Go: repairMaintenanceKeys — rewrite legacy INDIV::/PHASE::/NW:: maintenance.project_id keys to real project ids.
pub fn repair_maintenance_keys(conn: &Connection) -> R<()> {
    let projects: Vec<(String, String, String, String)> = {
        let mut stmt = conn.prepare("SELECT id, COALESCE(company,''), COALESCE(main_project_name,''), COALESCE(phase,'') FROM projects")?;
        let it = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?;
        it.collect::<Result<_, _>>()?
    };
    let mut by_indiv: HashMap<String, String> = HashMap::new();
    let mut by_phase: HashMap<String, String> = HashMap::new();
    let mut nw_keys: HashMap<String, String> = HashMap::new();
    for (id, company, main_name, phase) in &projects {
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        by_indiv.insert(format!("INDIV::{}", id), id.to_string());
        let phase = phase.trim();
        if !phase.is_empty() {
            by_phase.entry(format!("PHASE::{}", phase)).or_insert_with(|| id.to_string());
            for name in [company.trim(), main_name.trim()] {
                if name.is_empty() {
                    continue;
                }
                nw_keys.entry(format!("NW::{}::{}", name, phase)).or_insert_with(|| id.to_string());
            }
        }
    }
    let updates: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT row_id, project_id FROM maintenance WHERE project_id LIKE 'INDIV::%' OR project_id LIKE 'PHASE::%' OR project_id LIKE 'NW::%'")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut v = Vec::new();
        for r in rows {
            let (row_id, pid) = r?;
            let pid = pid.trim().to_string();
            let new_pid = if pid.starts_with("INDIV::") {
                by_indiv.get(&pid).cloned().unwrap_or_else(|| pid["INDIV::".len()..].to_string())
            } else if pid.starts_with("PHASE::") {
                by_phase.get(&pid).cloned().unwrap_or_default()
            } else if pid.starts_with("NW::") {
                nw_keys.get(&pid).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            if !new_pid.is_empty() && new_pid != pid {
                v.push((row_id, new_pid));
            }
        }
        v
    };
    if updates.is_empty() {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    {
        let mut stmt = tx.prepare("UPDATE maintenance SET project_id=? WHERE row_id=?")?;
        for (row_id, pid) in &updates {
            stmt.execute(params![pid, row_id])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn period_keys() {
        assert_eq!(year_month_to_int("2024-3"), Some(202403));
        assert_eq!(year_month_to_int(" 2024-12 "), Some(202412));
        assert_eq!(year_month_to_int("24-12"), None);
        assert_eq!(year_month_to_int("2024-123"), None);
        assert_eq!(period_key_to_int("P1_2024-05"), Some(202405));
        assert_eq!(period_key_to_int("nounderscore"), None);
    }
}
