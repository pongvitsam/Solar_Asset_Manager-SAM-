-- ฐานข้อมูลที่สร้างโดย sam-server v1.0.0 ตัวจริง (ข้อมูลสมมติทั้งหมด) ใช้ตรวจว่าอัปเดตแล้วข้อมูลเดิมไม่หาย
BEGIN TRANSACTION;
CREATE TABLE audit_log (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			timestamp TEXT,
			user_name TEXT,
			entity_type TEXT,
			entity_id TEXT,
			action TEXT,
			detail TEXT
		);
INSERT INTO "audit_log" VALUES(1,'2026-12-26T23:58:26.341633800+07:00','admin','USER','editor-old','CREATE','role=editor deptIds=DEPT-001 showTracking=true');
INSERT INTO "audit_log" VALUES(2,'2026-12-26T23:58:26.346421300+07:00','admin','MAINTENANCE','PRJ-OLD1','CREATE','visitNo=1');
INSERT INTO "audit_log" VALUES(3,'2026-12-26T23:58:26.352515900+07:00','admin','PROJECT_LICENSE','PL-96E45A98','SAVE','projectId=PRJ-OLD1');
INSERT INTO "audit_log" VALUES(4,'2026-12-26T23:58:26.354937400+07:00','admin','PROJECT_INCIDENT','INC-59FFB15F-866','CREATE','projectId=PRJ-OLD1');
CREATE TABLE cycle_override_history (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			project_id TEXT NOT NULL,
			offset_val INTEGER NOT NULL DEFAULT 0,
			cycle_display INTEGER NOT NULL DEFAULT 0,
			cycle_from INTEGER NOT NULL DEFAULT 0,
			edited_at TEXT NOT NULL,
			edited_by TEXT DEFAULT ''
		);
INSERT INTO "cycle_override_history" VALUES(1,'PRJ-OLD2',3,10,7,'2026-12-26T23:58:26+07:00','admin');
CREATE TABLE cycle_overrides (
			project_id TEXT PRIMARY KEY,
			offset_val INTEGER NOT NULL DEFAULT 0,
			cycle_from INTEGER NOT NULL DEFAULT 0,
			cycle_to INTEGER NOT NULL DEFAULT 0,
			last_update TEXT,
			update_by TEXT
		);
INSERT INTO "cycle_overrides" VALUES('PRJ-OLD2',3,7,10,'2026-12-26T23:58:26+07:00','admin');
CREATE TABLE departments (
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
		, notify_emails TEXT DEFAULT '', notify_webhook_url TEXT DEFAULT '');
INSERT INTO "departments" VALUES('DEPT-001','OLD','แผนกเดิม','','',100,1,'','','','','','');
CREATE TABLE dept_vault (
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
		, department_id TEXT DEFAULT '');
INSERT INTO "dept_vault" VALUES('DV-F38621C1','แผนกเดิม','credential','รหัสเดิม','','','u','enc:EwRBDhdOV1pJFFQ=','','','','','','dept','','',0,'admin','2026-12-26T23:58:26+07:00','admin','2026-12-26T23:58:26+07:00','DEPT-001');
CREATE TABLE license_types (
			id TEXT PRIMARY KEY,
			name TEXT NOT NULL,
			alert_days INTEGER NOT NULL DEFAULT 90,
			is_other INTEGER NOT NULL DEFAULT 0,
			sort_order INTEGER NOT NULL DEFAULT 100,
			active INTEGER NOT NULL DEFAULT 1
		);
INSERT INTO "license_types" VALUES('LT-F325A27E','ใบอนุญาตเดิม',90,0,100,1);
CREATE TABLE logs (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			timestamp TEXT,
			user_name TEXT,
			action TEXT,
			detail TEXT
		);
INSERT INTO "logs" VALUES(1,'2026-12-26T23:58:26.244040800+07:00','admin','LOGIN','เข้าสู่ระบบสำเร็จ');
INSERT INTO "logs" VALUES(2,'2026-12-26T23:58:26.246670300+07:00','admin','DEPT','เพิ่มแผนก แผนกเดิม (DEPT-001)');
INSERT INTO "logs" VALUES(3,'2026-12-26T23:58:26.341586100+07:00','admin','USER_MGT','บันทึกผู้ใช้: editor-old');
INSERT INTO "logs" VALUES(4,'2026-12-26T23:58:26.343458700+07:00','admin','เพิ่มโครงการ (Bulk)','เพิ่ม 1 โครงการย่อย');
INSERT INTO "logs" VALUES(5,'2026-12-26T23:58:26.344995300+07:00','admin','เพิ่มโครงการ (Bulk)','เพิ่ม 1 โครงการย่อย');
INSERT INTO "logs" VALUES(6,'2026-12-26T23:58:26.346386900+07:00','admin','บันทึกบำรุงรักษา','เพิ่มรอบ 1 จำนวน 1 รายการ');
INSERT INTO "logs" VALUES(7,'2026-12-26T23:58:26.347637+07:00','admin','UPDATE STATUS','อัปเดตสถานะการตรวจ 1 รายการ');
INSERT INTO "logs" VALUES(8,'2026-12-26T23:58:26.348834100+07:00','admin','UPDATE CYCLE','ปรับแก้เลขงวด ID: PRJ-OLD2 จากงวด=7 เป็นงวด=10 offset=3');
INSERT INTO "logs" VALUES(9,'2026-12-26T23:58:26.349768300+07:00','admin','MAINT_WORKFLOW','เริ่ม workflow WF-6785BC7F รอบ 2');
INSERT INTO "logs" VALUES(10,'2026-12-26T23:58:26.351473200+07:00','admin','LICENSE_TYPE','บันทึกประเภท ใบอนุญาตเดิม');
INSERT INTO "logs" VALUES(11,'2026-12-26T23:58:26.352481+07:00','admin','PROJECT_LICENSE','บันทึกใบอนุญาต PRJ-OLD1');
INSERT INTO "logs" VALUES(12,'2026-12-26T23:58:26.353674900+07:00','admin','PROJECT_LICENSE','ต่ออายุใบ PL-96E45A98 · เก็บประวัติ PLH-3F1398D8 · เลขที่ OLD-L2');
INSERT INTO "logs" VALUES(13,'2026-12-26T23:58:26.354899700+07:00','admin','บันทึกเหตุการณ์','CREATE โครงการ PRJ-OLD1: เหตุการณ์เดิม');
INSERT INTO "logs" VALUES(14,'2026-12-26T23:58:26.355884800+07:00','admin','DEPT_VAULT','เพิ่ม: รหัสเดิม');
INSERT INTO "logs" VALUES(15,'2026-12-26T23:58:26.356827200+07:00','admin','SYSTEM','อัปเดตการตั้งค่าระบบ');
INSERT INTO "logs" VALUES(16,'2026-12-26T23:58:26.359823400+07:00','admin','PROJECT_FILE','อัปโหลด 1 ไฟล์ (project)');
CREATE TABLE maint_workflow (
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
		, department_id TEXT DEFAULT '');
INSERT INTO "maint_workflow" VALUES('WF-6785BC7F','OLD-G','PRJ-OLD1','2','DEPT-001','in_progress',2,'2026-12-26T16:58:26Z','','admin','','','');
CREATE TABLE maint_workflow_steps (
			workflow_id TEXT NOT NULL,
			step_no INTEGER NOT NULL,
			letter_no TEXT DEFAULT '',
			step_date TEXT DEFAULT '',
			note TEXT DEFAULT '',
			updated_by TEXT DEFAULT '',
			updated_at TEXT DEFAULT '',
			files TEXT DEFAULT '[]',
			step_date_start TEXT DEFAULT '',
			PRIMARY KEY (workflow_id, step_no)
		);
INSERT INTO "maint_workflow_steps" VALUES('WF-6785BC7F',1,'มท เดิม/1','2024-03-01','','admin','2026-12-26T16:58:26Z','[]','');
CREATE TABLE maintenance (
			row_id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			visit_no TEXT,
			scheduled_date TEXT,
			actual_date TEXT,
			remarks TEXT,
			files TEXT,
			cycle_matched TEXT
		, actual_date_start TEXT DEFAULT '');
INSERT INTO "maintenance" VALUES('M-A00E3259','PRJ-OLD1','1','2024-01-01','2024-01-09','ล้างปกติ','[]','','');
CREATE TABLE notification_alerts (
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
		);
CREATE TABLE notification_log (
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
		);
CREATE TABLE project_custom_folders (
			id TEXT PRIMARY KEY,
			project_id TEXT NOT NULL,
			name TEXT NOT NULL,
			disk_rel_dir TEXT DEFAULT '',
			created_by TEXT DEFAULT '',
			created_at TEXT DEFAULT ''
		);
CREATE TABLE project_delete_requests (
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
	);
CREATE TABLE project_file_meta (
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
		);
INSERT INTO "project_file_meta" VALUES('PF-91EADEDA','PRJ-OLD1','project','','','สัญญาเดิม.txt','สัญญาเดิม.txt','OLD/โครงการเดิม 1_บริษัท ข้อมูลเด/project/เอกสาร','text/plain',8,'admin','2026-12-26T16:58:26Z');
CREATE TABLE project_incidents (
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
		, party_letters TEXT DEFAULT '');
INSERT INTO "project_incidents" VALUES('INC-59FFB15F-866','PRJ-OLD1','site','INDIV::PRJ-OLD1','PRJ-OLD1','other','2024-02-02','OLD-7','','เหตุการณ์เดิม','เหตุการณ์เดิม','','open','[]','admin','2026-12-26T16:58:26Z','admin','2026-12-26T16:58:26Z','{"customer":{"detail":"","letterDate":"","letterNo":""},"pea":{"detail":"","letterDate":"","letterNo":""},"vendor":{"detail":"","letterDate":"","letterNo":""}}');
CREATE TABLE project_license_history (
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
		);
INSERT INTO "project_license_history" VALUES('PLH-3F1398D8','PL-96E45A98','PRJ-OLD1','LT-F325A27E','OLD-L1','2023-01-01','2025-01-01',2.0,'','admin','2026-12-26T16:58:26Z');
CREATE TABLE project_licenses (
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
		);
INSERT INTO "project_licenses" VALUES('PL-96E45A98','PRJ-OLD1','LT-F325A27E','','OLD-L2','2025-01-01',5.0,'2030-01-01',NULL,'','renewed','admin','2026-12-26T16:58:26Z');
CREATE TABLE projects (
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
		, department_id TEXT DEFAULT '');
INSERT INTO "projects" VALUES('PRJ-OLD1','บริษัท ข้อมูลเดิม จำกัด','โครงการเดิม 1','nationwide','โครงการหลักเดิม','เดิม1','เฟส 1','แผนกเดิม','2023-05-01','99.5','','กฟน.1','20','','quarterly','','','OLD-1','first_day','1','','[]','','[]','','[]','บันทึกเดิม',1,'DEPT-001');
INSERT INTO "projects" VALUES('PRJ-OLD2','บริษัท ข้อมูลเดิม จำกัด','โครงการเดิม 2','nationwide','โครงการหลักเดิม','เดิม2','เฟส 1','แผนกเดิม','2023-05-01','99.5','','กฟน.1','20','','quarterly','','','OLD-2','first_day','1','','[]','','[]','','[]','บันทึกเดิม',1,'DEPT-001');
CREATE TABLE settings (
			key TEXT PRIMARY KEY,
			value TEXT
		);
INSERT INTO "settings" VALUES('phaseLabel','ระยะ');
INSERT INTO "settings" VALUES('sessionTimeoutMinutes','120');
INSERT INTO "settings" VALUES('deptFkMigrated','1');
INSERT INTO "settings" VALUES('notifyEnabled','false');
INSERT INTO "settings" VALUES('notifyEmailEnabled','true');
INSERT INTO "settings" VALUES('notifyWebhookEnabled','true');
INSERT INTO "settings" VALUES('smtpPort','587');
INSERT INTO "settings" VALUES('smtpTls','true');
INSERT INTO "settings" VALUES('notifyWeeklyWeekday','1');
INSERT INTO "settings" VALUES('notifyWeeklyHour','8');
INSERT INTO "settings" VALUES('appBaseUrl','http://localhost:8092');
INSERT INTO "settings" VALUES('VAULT_SECRET','ee4bcc86-9e8a-4c6d-aa17-628f3eb5c3a942d0445a-ddbf-452d-99a6-d8929c861a0f');
INSERT INTO "settings" VALUES('BannerText','ประกาศเดิม');
INSERT INTO "settings" VALUES('BannerActive','true');
INSERT INTO "settings" VALUES('BannerColor','teal');
INSERT INTO "settings" VALUES('autoBackupEnabled','false');
INSERT INTO "settings" VALUES('autoBackupIntervalHours','24');
INSERT INTO "settings" VALUES('autoBackupMode','data');
INSERT INTO "settings" VALUES('autoBackupDestDir','');
INSERT INTO "settings" VALUES('autoBackupKeepCount','14');
INSERT INTO "settings" VALUES('autoBackupLastRun','');
CREATE TABLE statuses (
			period_key TEXT PRIMARY KEY,
			status TEXT,
			inspector TEXT,
			exec_checked INTEGER DEFAULT 0,
			last_updated TEXT,
			period_ym INTEGER NOT NULL DEFAULT 0
		);
INSERT INTO "statuses" VALUES('PRJ-OLD1_2024-1','ส่งแล้ว','ผู้ตรวจเดิม',1,'2026-12-26T23:58:26+07:00',202401);
CREATE TABLE user_sessions (
			token TEXT PRIMARY KEY,
			username TEXT NOT NULL,
			expires_at INTEGER NOT NULL
		);
CREATE TABLE users (
			username TEXT PRIMARY KEY,
			password TEXT NOT NULL,
			role TEXT NOT NULL DEFAULT 'editor',
			depts TEXT NOT NULL DEFAULT 'ALL',
			show_tracking TEXT NOT NULL DEFAULT 'true',
			password_view TEXT DEFAULT ''
		, dept_ids TEXT DEFAULT '');
INSERT INTO "users" VALUES('admin','$2b$10$1jCo4o.5ZtwOi90kmwcceOa5C2AirXFVAwMXXzM51knHytLjrbA0O','admin','ALL','true','enc:BAFZCw0=','');
INSERT INTO "users" VALUES('editor-old','$2b$10$kiS4RWki629aq7YJm.RRK.uHCKWx4xlC7lVm2USe.24vGkU54vkIa','editor','DEPT-001','true','enc:CglQTxMCS0UACA==','DEPT-001');
CREATE INDEX idx_project_incidents_project_date ON project_incidents(project_id, event_date DESC);
CREATE INDEX idx_project_incidents_scope_date ON project_incidents(scope_key, event_date DESC);
CREATE INDEX idx_project_incidents_letter_no ON project_incidents(letter_no);
CREATE INDEX idx_maintenance_project_id ON maintenance(project_id);
CREATE INDEX idx_statuses_period_ym ON statuses(period_ym);
CREATE INDEX idx_projects_department_id ON projects(department_id);
CREATE INDEX idx_project_licenses_project_id ON project_licenses(project_id);
CREATE INDEX idx_statuses_period_key ON statuses(period_key);
CREATE INDEX idx_cycle_override_history_project ON cycle_override_history(project_id, id DESC);
CREATE INDEX idx_project_incidents_case ON project_incidents(project_id, case_title);
DELETE FROM "sqlite_sequence";
INSERT INTO "sqlite_sequence" VALUES('cycle_override_history',1);
INSERT INTO "sqlite_sequence" VALUES('logs',16);
INSERT INTO "sqlite_sequence" VALUES('audit_log',4);
COMMIT;
