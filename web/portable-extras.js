/* PEA NEXUS Portable-only features (not synced to GAS) */
(function () {
  window.LIC_RENEWAL_STATUS_LABELS = {
    pending: 'รอดำเนินการ',
    in_progress: 'กำลังยื่น',
    renewed: 'ต่อแล้ว',
    deferred: 'เลื่อน/ยกเลิก'
  };

  window.licFilterByRenewalStatus = function (status) {
    var sel = document.getElementById('licRenewalStatusFilter');
    if (sel) sel.value = status;
    window.licResetPageAndRender();
  };

  window.updateLicWfSummary = function () {
    var counts = { pending: 0, in_progress: 0, renewed: 0 };
    (window.getDedupedAccessibleProjectLicenses ? window.getDedupedAccessibleProjectLicenses() : window.getAccessibleProjectLicenses()).forEach(function (lic) {
      var s = window.getLicenseRenewalStatus(lic);
      if (counts[s] != null) counts[s]++;
    });
    var pEl = document.getElementById('licWfPendingN');
    var iEl = document.getElementById('licWfProgressN');
    var rEl = document.getElementById('licWfRenewedN');
    if (pEl) pEl.textContent = counts.pending;
    if (iEl) iEl.textContent = counts.in_progress;
    if (rEl) rEl.textContent = counts.renewed;
  };

  var _origRefreshLicenseView = window.refreshLicenseView;
  window.refreshLicenseView = function () {
    if (typeof _origRefreshLicenseView === 'function') _origRefreshLicenseView();
    window.updateLicWfSummary();
  };

  window.lrwRenderSteps = function (current) {
    var order = ['pending', 'in_progress', 'renewed'];
    var idx = order.indexOf(current);
    document.querySelectorAll('#lrwSteps .lrw-step').forEach(function (el) {
      var step = el.getAttribute('data-step');
      var si = order.indexOf(step);
      el.classList.remove('is-active', 'is-done');
      if (current && si >= 0) {
        if (si < idx) el.classList.add('is-done');
        else if (si === idx) el.classList.add('is-active');
      }
    });
    var defBtn = document.getElementById('lrwDeferredBtn');
    if (defBtn) defBtn.classList.toggle('is-active', current === 'deferred');
  };

  window.openLicenseRenewalStatusPicker = function (licId) {
    var lic = (allData.projectLicenses || []).find(function (l) { return String(l.ID) === String(licId); });
    if (!lic) return;
    if (!window.shouldShowLicenseRenewalWorkflow(lic, window.getLicenseTypeMap())) {
      if (typeof Swal !== 'undefined') Swal.fire('ไม่จำเป็น', 'สถานะ workflow แสดงเฉพาะเมื่อใบใกล้หมดหรือหมดแล้ว', 'info');
      return;
    }
    var idEl = document.getElementById('lrwLicId');
    var modal = document.getElementById('licRenewalWorkflowModal');
    if (!idEl || !modal) {
      if (typeof Swal !== 'undefined') Swal.fire('ข้อผิดพลาด', 'ไม่พบหน้าต่าง Workflow — กรุณารีเฟรชหน้า (Ctrl+F5)', 'error');
      return;
    }
    var p = window.getProjectByIdLocal(lic.ProjectID);
    idEl.value = licId;
    var titleEl = document.getElementById('lrwProjectTitle');
    var nameEl = document.getElementById('lrwLicenseName');
    var noteEl = document.getElementById('lrwNote');
    if (titleEl) titleEl.textContent = p ? window.getInspectorProjectTitle(p) : (lic.ProjectID || '');
    if (nameEl) nameEl.textContent = window.getLicenseDisplayName(lic, window.getLicenseTypeMap()) + (lic.LicenseNo ? ' · เลข ' + lic.LicenseNo : '') + ' · รหัส ' + String(lic.ID || '');
    if (noteEl) noteEl.value = lic.Notes || lic.notes || '';
    window.lrwRenderSteps(window.getLicenseRenewalStatus(lic));
    window.showModal('licRenewalWorkflowModal');
  };

  window.lrwSetStatus = function (status) {
    var licId = (document.getElementById('lrwLicId') || {}).value;
    if (!licId || !window.currentUser) return;
    window.lrwRenderSteps(status);
    var lic = (allData.projectLicenses || []).find(function (l) { return String(l.ID) === String(licId); });
    if (lic) lic.RenewalStatus = status;
    window.updateLicenseRenewalStatus(licId, status);
    window.closeModal('licRenewalWorkflowModal');
  };

  window.computeGroupOmStatus = function (g, selYear, selMonth) {
    var p0 = g.projects[0];
    var fRawStr = String(window.getSafeVal(p0.MaintFreq || p0.maintFreq)).trim().toLowerCase();
    var isFlex = fRawStr === '2 ครั้ง/ปี' || fRawStr === 'flex' || fRawStr === 'แบบยืดหยุ่น' || fRawStr === '6';
    var f = isFlex ? 6 : (parseInt(fRawStr) || 6);
    var startD = p0.StartDate || p0.startDate;
    var durationCyclesStr = p0.DurationCycles || p0.durationCycle || p0.durationCycles;
    var durationYearsStr = p0.DurationYears || p0.durationYear || p0.durationYears;
    var tV = Math.floor((parseInt(durationCyclesStr) || Math.round(parseFloat(durationYearsStr) * 12) || 0) / f);
    var targetIds = g.projects.map(function (p) { return String(p.ID); });
    var relMaint = (allData.maintenance || []).filter(function (m) {
      var mPID = String(m.ProjectID || '').trim();
      var pID = String(p0.ID).trim();
      return mPID === pID || mPID === g.key || mPID === ('INDIV::' + pID) || targetIds.indexOf(mPID) >= 0;
    });
    var maxV = 0, latestMaintDate = null;
    relMaint.forEach(function (m) {
      var mDate = window.safeParseDate(m.ScheduledDate || m.ActualDate);
      if (!mDate) return;
      if (mDate.getFullYear() < selYear || (mDate.getFullYear() === selYear && mDate.getMonth() <= selMonth)) {
        var v = parseInt(m.VisitNo);
        if (!isNaN(v) && v > maxV) { maxV = v; latestMaintDate = m.ScheduledDate || m.ActualDate; }
      }
    });
    var nV = maxV + 1, diffM = 0;
    if (startD) {
      var safeStart = window.safeParseDate(startD);
      var nextDate = new Date();
      if (latestMaintDate && maxV > 0) {
        var baseDate = window.safeParseDate(latestMaintDate);
        if (baseDate && !isNaN(baseDate.getTime())) { nextDate = new Date(baseDate); nextDate.setMonth(nextDate.getMonth() + f); }
        else if (safeStart) { nextDate = new Date(safeStart); nextDate.setMonth(nextDate.getMonth() + (nV * f)); }
      } else if (safeStart && !isNaN(safeStart.getTime())) {
        nextDate = new Date(safeStart); nextDate.setMonth(nextDate.getMonth() + (nV * f));
      }
      if (safeStart && !isNaN(safeStart.getTime()) && !isNaN(nextDate.getTime())) {
        diffM = (nextDate.getFullYear() - selYear) * 12 + (nextDate.getMonth() - selMonth);
      }
    }
    if (nV <= tV) {
      if (diffM < 0) return 'overdue';
      if (diffM >= 0 && diffM <= 2) return 'due2m';
      return 'normal';
    }
    return 'normal';
  };

  window.renderKpiTables = function (groupedProjects, selYear, selMonth) {
    var deptStats = {}, inspStats = {};
    Object.values(groupedProjects || {}).forEach(function (g) {
      var p0 = g.projects[0];
      var dept = p0.Department || p0.department || 'ไม่ระบุ';
      var insp = String(p0.DefaultInspector || p0.defaultInspector || '').trim() || '(ยังไม่กำหนด)';
      var st = window.computeGroupOmStatus(g, selYear, selMonth);
      if (!deptStats[dept]) deptStats[dept] = { total: 0, normal: 0, due2m: 0, overdue: 0 };
      deptStats[dept].total++;
      deptStats[dept][st === 'overdue' ? 'overdue' : (st === 'due2m' ? 'due2m' : 'normal')]++;
      if (!inspStats[insp]) inspStats[insp] = { total: 0, normal: 0, due2m: 0, overdue: 0 };
      inspStats[insp].total++;
      inspStats[insp][st === 'overdue' ? 'overdue' : (st === 'due2m' ? 'due2m' : 'normal')]++;
    });
    var slaClass = function (pct) { return pct >= 85 ? 'kpi-sla-good' : (pct >= 70 ? 'kpi-sla-warn' : 'kpi-sla-bad'); };
    var deptBody = document.getElementById('kpiDeptTableBody');
    if (deptBody) {
      deptBody.innerHTML = Object.keys(deptStats).sort(function (a, b) { return a.localeCompare(b, 'th'); }).map(function (dept) {
        var s = deptStats[dept];
        var sla = s.total ? Math.round((s.normal / s.total) * 100) : 100;
        return '<tr class="border-b border-slate-100 dark:border-slate-700"><td class="p-2 font-bold">' + window.esc(dept) + '</td><td class="p-2 text-center">' + s.total + '</td><td class="p-2 text-center text-emerald-600">' + s.normal + '</td><td class="p-2 text-center text-amber-600">' + s.due2m + '</td><td class="p-2 text-center text-rose-600">' + s.overdue + '</td><td class="p-2 text-center ' + slaClass(sla) + '">' + sla + '%</td></tr>';
      }).join('') || '<tr><td colspan="6" class="p-4 text-center text-slate-400">ไม่มีข้อมูล</td></tr>';
    }
    var inspBody = document.getElementById('kpiInspectorTableBody');
    if (inspBody) {
      inspBody.innerHTML = Object.keys(inspStats).sort(function (a, b) {
        if (a === '(ยังไม่กำหนด)') return 1;
        if (b === '(ยังไม่กำหนด)') return -1;
        return a.localeCompare(b, 'th');
      }).map(function (insp) {
        var s = inspStats[insp];
        var sla = s.total ? Math.round((s.normal / s.total) * 100) : 100;
        return '<tr class="border-b border-slate-100 dark:border-slate-700"><td class="p-2 font-bold">' + window.esc(insp) + '</td><td class="p-2 text-center">' + s.total + '</td><td class="p-2 text-center text-rose-600">' + s.overdue + '</td><td class="p-2 text-center text-amber-600">' + s.due2m + '</td><td class="p-2 text-center ' + slaClass(sla) + '">' + sla + '%</td></tr>';
      }).join('') || '<tr><td colspan="5" class="p-4 text-center text-slate-400">ไม่มีข้อมูล</td></tr>';
    }
    window._lastKpiDeptStats = deptStats;
    window._lastKpiInspStats = inspStats;
  };

  window.exportKpiCSV = function () {
    if (!window.requireExportAuth()) return;
    var lines = ['\uFEFF"แผนก","กลุ่ม","ตรงเวลา","2 เดือน","ล่าช้า","SLA %"'];
    Object.keys(window._lastKpiDeptStats || {}).sort().forEach(function (dept) {
      var s = window._lastKpiDeptStats[dept];
      var sla = s.total ? Math.round((s.normal / s.total) * 100) : 100;
      lines.push(['"' + dept + '"', s.total, s.normal, s.due2m, s.overdue, sla].join(','));
    });
    lines.push(''); lines.push('"ผู้ตรวจ","โครงการ","ล่าช้า","2 เดือน","SLA %"');
    Object.keys(window._lastKpiInspStats || {}).sort().forEach(function (insp) {
      var s = window._lastKpiInspStats[insp];
      var sla = s.total ? Math.round((s.normal / s.total) * 100) : 100;
      lines.push(['"' + insp + '"', s.total, s.overdue, s.due2m, sla].join(','));
    });
    var blob = new Blob([lines.join('\n')], { type: 'text/csv;charset=utf-8;' });
    var link = document.createElement('a');
    link.href = URL.createObjectURL(blob);
    link.download = 'kpi_sla_' + new Date().toISOString().slice(0, 10) + '.csv';
    link.click();
    setTimeout(function () { URL.revokeObjectURL(link.href); }, 500);
  };

  var _origRenderDashboard = window.renderDashboard;
  if (typeof _origRenderDashboard === 'function') {
    window.renderDashboard = function () {
      _origRenderDashboard.apply(this, arguments);
      if (window.currentDashboardData) {
        var monthVal = window.getDashMonthPickerValue();
        var mpParts = String(monthVal || '').split('-');
        var selYear = parseInt(mpParts[0], 10);
        var selMonth = parseInt(mpParts[1], 10) - 1;
        if (isNaN(selYear) || isNaN(selMonth)) {
          var today = new Date();
          selYear = today.getFullYear();
          selMonth = today.getMonth();
        }
        window.renderKpiTables(window.currentDashboardData, selYear, selMonth);
      }
    };
  }

  window._auditLogItems = [];
  window._logsSearchTimer = null;
  window.debounceLogsSearch = function () {
    clearTimeout(window._logsSearchTimer);
    window._logsSearchTimer = setTimeout(window.loadAuditLogsFiltered, 350);
  };

  window.renderLogsList = function (rows, isAudit) {
    var html = '';
    if (rows && rows.length) {
      rows.forEach(function (l) {
        var d = new Date(l.Timestamp || l.timestamp);
        var ds = isNaN(d) ? (l.Timestamp || '-') : window.formatDateTH(d.toISOString());
        var action = l.Action || l.action || '—';
        var detail = l.Detail || l.detail || '';
        var user = l.UserName || l.User || l.username || '—';
        var et = l.EntityType || l.entityType || '';
        var eid = l.EntityID || l.entityId || '';
        var meta = isAudit && et ? '<span class="text-[9px] bg-slate-100 dark:bg-slate-800 px-1.5 py-0.5 rounded mr-1">' + window.esc(et) + '</span>' : '';
        html += '<div class="flex flex-col bg-white dark:bg-slate-700 p-3 rounded-xl border border-slate-100 dark:border-slate-600 shadow-sm"><div class="flex justify-between items-center flex-wrap gap-1"><span class="font-bold text-royal-700 dark:text-royal-300">' + meta + window.esc(action) + (eid ? ' <span class="text-[10px] font-mono text-slate-400">' + window.esc(eid) + '</span>' : '') + '</span><span class="text-[10px] text-slate-400 font-mono">' + ds + '</span></div><p class="text-xs text-slate-600 dark:text-slate-300 mt-1">' + window.esc(detail) + '</p><p class="text-[10px] text-slate-500 mt-2 bg-slate-50 dark:bg-slate-800 px-2 py-1 rounded inline-block"><i class="fa-solid fa-user mr-1 text-royal-400"></i>' + window.esc(user) + '</p></div>';
      });
    } else {
      html = '<div class="text-center text-slate-400 py-10 font-bold">' + (isAudit ? 'ไม่มีประวัติการแก้ไขข้อมูล' : 'ไม่มีประวัติการทำงาน') + '</div>';
    }
    var container = document.getElementById('logsListContainer');
    if (container) container.innerHTML = html;
  };

  window.loadAuditLogsFiltered = function () {
    if (window._logsActiveTab !== 'audit') return;
    var opts = {
      query: (document.getElementById('logsFilterQuery') || {}).value || '',
      user: (document.getElementById('logsFilterUser') || {}).value || '',
      entityType: (document.getElementById('logsFilterEntity') || {}).value || 'all',
      dateFrom: (document.getElementById('logsFilterFrom') || {}).value || '',
      dateTo: (document.getElementById('logsFilterTo') || {}).value || '',
      limit: 200, offset: 0,
      userName: (window.currentUser && window.currentUser.username) ? window.currentUser.username : ''
    };
    google.script.run.withSuccessHandler(function (res) {
      if (res && res.status === 'success') {
        window._auditLogItems = res.items || [];
        var cnt = document.getElementById('logsAuditCount');
        if (cnt) cnt.textContent = 'แสดง ' + window._auditLogItems.length + ' / ' + (res.total || 0) + ' รายการ';
        window.renderLogsList(window._auditLogItems, true);
      }
    }).withFailureHandler(function () {
      window.renderLogsList(allData.auditLogs || [], true);
    }).searchAuditLogs(opts);
  };

  window.exportAuditLogsCSV = function () {
    var rows = window._auditLogItems.length ? window._auditLogItems : (allData.auditLogs || []);
    if (!rows.length) return window.showToast('ไม่มีข้อมูล');
    var lines = ['\uFEFF"วันที่","ผู้ใช้","ประเภท","รหัส","การกระทำ","รายละเอียด"'];
    rows.forEach(function (l) {
      lines.push(['"' + (l.Timestamp || '') + '"', '"' + (l.UserName || '') + '"', '"' + (l.EntityType || '') + '"', '"' + (l.EntityID || '') + '"', '"' + String(l.Action || '').replace(/"/g, '""') + '"', '"' + String(l.Detail || '').replace(/"/g, '""') + '"'].join(','));
    });
    var blob = new Blob([lines.join('\n')], { type: 'text/csv;charset=utf-8;' });
    var link = document.createElement('a');
    link.href = URL.createObjectURL(blob);
    link.download = 'audit_log_' + new Date().toISOString().slice(0, 10) + '.csv';
    link.click();
    setTimeout(function () { URL.revokeObjectURL(link.href); }, 500);
  };

  var _origSwitchLogsTab = window.switchLogsTab;
  window.switchLogsTab = function (tab) {
    window._logsActiveTab = tab === 'audit' ? 'audit' : 'system';
    var sysBtn = document.getElementById('logsTabSystem');
    var auditBtn = document.getElementById('logsTabAudit');
    if (sysBtn) {
      sysBtn.className = window._logsActiveTab === 'system'
        ? 'flex-1 py-2 rounded-xl text-sm font-bold bg-royal-600 text-white shadow-sm transition'
        : 'flex-1 py-2 rounded-xl text-sm font-bold bg-slate-100 dark:bg-slate-700 text-slate-600 dark:text-slate-300 hover:bg-slate-200 dark:hover:bg-slate-600 transition';
    }
    if (auditBtn) {
      auditBtn.className = window._logsActiveTab === 'audit'
        ? 'flex-1 py-2 rounded-xl text-sm font-bold bg-royal-600 text-white shadow-sm transition'
        : 'flex-1 py-2 rounded-xl text-sm font-bold bg-slate-100 dark:bg-slate-700 text-slate-600 dark:text-slate-300 hover:bg-slate-200 dark:hover:bg-slate-600 transition';
    }
    var filterBar = document.getElementById('logsFilterBar');
    var auditToolbar = document.getElementById('logsAuditToolbar');
    if (filterBar) filterBar.classList.toggle('hidden', window._logsActiveTab !== 'audit');
    if (auditToolbar) auditToolbar.classList.toggle('hidden', window._logsActiveTab !== 'audit');
    if (window._logsActiveTab === 'audit') window.loadAuditLogsFiltered();
    else window.renderLogsList(allData.logs || [], false);
  };

  window.saveAutoBackupSettings = function () {
    if (!window.currentUser || window.normalizeUserRole(window.currentUser.role) !== 'admin') return;
    var destInp = document.getElementById('backupDestDir');
    var data = {
      enabled: !!(document.getElementById('autoBackupEnabled') || {}).checked,
      intervalHours: parseInt((document.getElementById('autoBackupInterval') || {}).value, 10) || 24,
      mode: (document.querySelector('input[name="backupMode"]:checked') || {}).value || 'data',
      destDir: destInp ? destInp.value.trim() : '',
      keepCount: parseInt((document.getElementById('autoBackupKeep') || {}).value, 10) || 14
    };
    google.script.run.withSuccessHandler(function (res) {
      if (res && res.status === 'success') window.showToast('บันทึกตั้งค่าสำรองอัตโนมัติแล้ว');
      else Swal.fire('Error', window.rpcResultMessage(res, 'บันทึกไม่สำเร็จ'), 'error');
    }).updateAutoBackupSettings(data, window.currentUser.username);
  };

  var _origShowBackupModal = window.showBackupModal;
  window.showBackupModal = function () {
    if (typeof _origShowBackupModal === 'function') _origShowBackupModal();
    if (!window.currentUser) return;
    google.script.run.withSuccessHandler(function (res) {
      if (!res || res.status !== 'success') return;
      var en = document.getElementById('autoBackupEnabled');
      var iv = document.getElementById('autoBackupInterval');
      var kp = document.getElementById('autoBackupKeep');
      var lr = document.getElementById('autoBackupLastRun');
      if (en) en.checked = !!res.enabled;
      if (iv) iv.value = res.intervalHours || 24;
      if (kp) kp.value = res.keepCount || 14;
      if (lr) lr.textContent = res.lastRun ? ('สำรองล่าสุด: ' + res.lastRun) : 'ยังไม่เคยสำรองอัตโนมัติ';
    }).getAutoBackupSettings(window.currentUser.username);
  };

  window.buildGlobalSearchResults = function (q) {
    q = (q || '').trim().toLowerCase();
    if (q.length < 2) return [];
    var out = [], limit = 24;
    (allData.projects || []).forEach(function (p) {
      if (out.length >= limit) return;
      if (window.getProjectLicenseSearchBlob(p).indexOf(q) >= 0) {
        var deptId = window.projectDeptId ? window.projectDeptId(p) : (p.DepartmentID || p.departmentId || p.Department || p.department || '');
        var deptLabel = window.notifyDeptLabel ? window.notifyDeptLabel(deptId) : (window.DeptRegistry && window.DeptRegistry.getLabel ? (window.DeptRegistry.getLabel(deptId) || deptId) : deptId);
        out.push({ type: 'project', tab: 'list', label: window.getInspectorProjectTitle(p), sub: (deptLabel || '') + ' · โครงการ', dept: deptId, id: p.ID });
      }
    });
    (allData.projectLicenses || []).forEach(function (lic) {
      if (out.length >= limit) return;
      var p = window.getProjectByIdLocal(lic.ProjectID);
      var hay = [lic.LicenseNo, lic.Notes, window.getLicenseDisplayName(lic, window.getLicenseTypeMap()), p ? window.getInspectorProjectTitle(p) : ''].join(' ').toLowerCase();
      if (hay.indexOf(q) >= 0) {
        var licDept = p && window.projectDeptId ? window.projectDeptId(p) : (p ? (p.DepartmentID || p.departmentId || p.Department || p.department || '') : '');
        out.push({ type: 'license', tab: 'licenseRenewal', label: window.getLicenseDisplayName(lic, window.getLicenseTypeMap()), sub: (p ? window.getInspectorProjectTitle(p) : lic.ProjectID) + ' · ใบอนุญาต', dept: licDept });
      }
    });
    (window.deptVaultItems || []).forEach(function (it) {
      if (out.length >= limit) return;
      var hay = [it.Title, it.Content, it.URL, it.Username, it.Tags, it.Department].join(' ').toLowerCase();
      if (hay.indexOf(q) >= 0) {
        var vaultDept = it.DepartmentID || it.departmentId || it.Department || '';
        var vaultLabel = window.notifyDeptLabel ? window.notifyDeptLabel(vaultDept) : (it.Department || vaultDept);
        out.push({ type: 'vault', tab: 'deptVault', label: it.Title || '(ไม่มีชื่อ)', sub: vaultLabel + ' · ข้อมูลแผนก', dept: vaultDept });
      }
    });
    return out;
  };

  window.onGlobalSearchInput = function () {
    var inp = document.getElementById('globalSearchInput');
    var box = document.getElementById('globalSearchResults');
    if (!inp || !box) return;
    var items = window.buildGlobalSearchResults(inp.value);
    if (!items.length) { box.classList.add('hidden'); box.innerHTML = ''; return; }
    var typeLabel = { project: 'โครงการ', license: 'ใบอนุญาต', vault: 'แผนก' };
    box.innerHTML = items.map(function (it, i) {
      return '<button type="button" class="gs-result-item" onclick="window.pickGlobalSearch(' + i + ')"><span class="gs-result-type">' + (typeLabel[it.type] || it.type) + '</span><p class="font-bold text-sm truncate">' + window.esc(it.label) + '</p><p class="text-[10px] text-slate-400 truncate">' + window.esc(it.sub) + '</p></button>';
    }).join('');
    window._globalSearchItems = items;
    box.classList.remove('hidden');
  };

  window.pickGlobalSearch = function (idx) {
    var it = (window._globalSearchItems || [])[idx];
    if (!it) return;
    var box = document.getElementById('globalSearchResults');
    if (box) box.classList.add('hidden');
    if (it.dept) {
      var resolvedDept = (window.DeptRegistry && window.DeptRegistry.resolveId) ? (window.DeptRegistry.resolveId(it.dept) || it.dept) : it.dept;
      if (window.DeptCombobox && window.DeptCombobox.isMounted('deptFilter')) window.DeptCombobox.setValue('deptFilter', resolvedDept);
      else { var df = document.getElementById('deptFilter'); if (df) df.value = resolvedDept; }
    }
    window.switchTab(it.tab || 'dashboard');
    if (it.tab === 'list' && it.id) setTimeout(function () { window.openDetailView(it.id); }, 300);
    if (it.tab === 'deptVault') setTimeout(window.loadDeptVault, 200);
  };

  window.onGlobalSearchFocus = function () {
    var inp = document.getElementById('globalSearchInput');
    if (inp && inp.value.length >= 2) window.onGlobalSearchInput();
  };
  window.onGlobalSearchKeydown = function (e) {
    if (e.key === 'Escape') { var box = document.getElementById('globalSearchResults'); if (box) box.classList.add('hidden'); }
  };

  document.addEventListener('click', function (e) {
    var wrap = document.getElementById('globalSearchWrap');
    var box = document.getElementById('globalSearchResults');
    if (!wrap || !box || box.classList.contains('hidden')) return;
    if (!wrap.contains(e.target)) box.classList.add('hidden');
  });
  document.addEventListener('keydown', function (e) {
    if ((e.ctrlKey || e.metaKey) && e.key === 'k') {
      e.preventDefault();
      var inp = document.getElementById('globalSearchInput');
      if (inp) inp.focus();
    }
  });

  window.ensurePortableChrome = function () {
    if (!document.getElementById('peaPortableChromeCss')) {
      var style = document.createElement('style');
      style.id = 'peaPortableChromeCss';
      style.textContent = ''
        + '#globalSearchResults{position:absolute;left:0;right:0;top:calc(100% + 6px);z-index:60;max-height:22rem;overflow:auto;border-radius:1rem;border:1px solid #e2e8f0;background:#fff;box-shadow:0 16px 40px rgba(15,23,42,.16)}'
        + '.dark #globalSearchResults{background:#1e293b;border-color:#334155}'
        + '.gs-result-item{display:block;width:100%;text-align:left;padding:.65rem .85rem;border-bottom:1px solid #f1f5f9}'
        + '.dark .gs-result-item{border-color:#334155;color:#e2e8f0}'
        + '.gs-result-item:hover{background:#eff6ff}.dark .gs-result-item:hover{background:#0f172a}'
        + '.gs-result-type{font-size:10px;font-weight:700;letter-spacing:.04em;text-transform:uppercase;color:#1d4ed8}'
        + '.kpi-sla-good{color:#059669;font-weight:800}.kpi-sla-warn{color:#d97706;font-weight:800}.kpi-sla-bad{color:#e11d48;font-weight:800}';
      document.head.appendChild(style);
    }

    if (!document.getElementById('globalSearchWrap')) {
      var anchor = document.getElementById('deptFilterWrap');
      if (anchor) {
        var wrap = document.createElement('div');
        wrap.id = 'globalSearchWrap';
        wrap.className = 'relative hidden lg:block w-full max-w-[220px] z-30';
        wrap.innerHTML = '<i class="fa-solid fa-magnifying-glass absolute left-4 top-1/2 -translate-y-1/2 text-slate-400 text-sm pointer-events-none"></i>'
          + '<input id="globalSearchInput" type="search" autocomplete="off" placeholder="ค้นหา  Ctrl+K" oninput="window.onGlobalSearchInput()" onfocus="window.onGlobalSearchFocus()" onkeydown="window.onGlobalSearchKeydown(event)" class="w-full pl-10 pr-3 py-3 bg-white dark:bg-slate-800 border border-slate-200 dark:border-slate-700 rounded-2xl text-sm font-medium text-slate-700 dark:text-slate-200 outline-none focus:ring-2 focus:ring-royal-500 shadow-sm">'
          + '<div id="globalSearchResults" class="hidden"></div>';
        anchor.insertAdjacentElement('afterend', wrap);
      }
    }

    if (!document.getElementById('kpiDeptTableBody')) {
      var charts = document.getElementById('dashChartsArea');
      if (charts) {
        var sec = document.createElement('div');
        sec.id = 'dashKpiSection';
        sec.className = 'grid grid-cols-1 xl:grid-cols-2 gap-6';
        sec.innerHTML = ''
          + '<div class="glass-panel p-6 rounded-3xl shadow-lg">'
          + '<div class="flex items-center justify-between gap-3 mb-4 border-b border-slate-100 dark:border-slate-700 pb-3">'
          + '<h3 class="font-bold text-slate-700 dark:text-slate-200">SLA การบำรุงรักษาตามแผนก</h3>'
          + '<button type="button" onclick="window.exportKpiCSV()" class="auth-required hidden text-[10px] bg-slate-100 dark:bg-slate-700 text-slate-600 dark:text-slate-300 border border-slate-200 dark:border-slate-600 px-3 py-1.5 rounded-lg font-bold">โหลด CSV</button>'
          + '</div>'
          + '<div class="overflow-x-auto"><table class="w-full text-sm"><thead class="text-[11px] uppercase text-slate-400"><tr><th class="p-2 text-left">แผนก</th><th class="p-2">กลุ่ม</th><th class="p-2">ตรงเวลา</th><th class="p-2">2 เดือน</th><th class="p-2">ล่าช้า</th><th class="p-2">SLA</th></tr></thead><tbody id="kpiDeptTableBody"></tbody></table></div></div>'
          + '<div class="glass-panel p-6 rounded-3xl shadow-lg">'
          + '<h3 class="font-bold text-slate-700 dark:text-slate-200 mb-4 border-b border-slate-100 dark:border-slate-700 pb-3">ภาระงานตามผู้ตรวจ</h3>'
          + '<div class="overflow-x-auto"><table class="w-full text-sm"><thead class="text-[11px] uppercase text-slate-400"><tr><th class="p-2 text-left">ผู้ตรวจ</th><th class="p-2">โครงการ</th><th class="p-2">ล่าช้า</th><th class="p-2">2 เดือน</th><th class="p-2">SLA</th></tr></thead><tbody id="kpiInspectorTableBody"></tbody></table></div></div>';
        charts.insertAdjacentElement('afterend', sec);
      }
    }

    if (!document.getElementById('licWfPendingN')) {
      var licCards = document.getElementById('licSummaryCards');
      if (licCards) {
        var wf = document.createElement('div');
        wf.id = 'licWfSummary';
        wf.className = 'grid grid-cols-3 gap-2';
        wf.innerHTML = ''
          + '<button type="button" onclick="window.licFilterByRenewalStatus(\'pending\')" class="rounded-2xl border border-amber-200 dark:border-amber-800 bg-amber-50/70 dark:bg-amber-900/20 px-3 py-2 text-left"><p class="text-[10px] font-bold uppercase text-amber-700">รอดำเนินการ</p><p class="text-xl font-black text-amber-700" id="licWfPendingN">0</p></button>'
          + '<button type="button" onclick="window.licFilterByRenewalStatus(\'in_progress\')" class="rounded-2xl border border-sky-200 dark:border-sky-800 bg-sky-50/70 dark:bg-sky-900/20 px-3 py-2 text-left"><p class="text-[10px] font-bold uppercase text-sky-700">กำลังยื่น</p><p class="text-xl font-black text-sky-700" id="licWfProgressN">0</p></button>'
          + '<button type="button" onclick="window.licFilterByRenewalStatus(\'renewed\')" class="rounded-2xl border border-teal-200 dark:border-teal-800 bg-teal-50/70 dark:bg-teal-900/20 px-3 py-2 text-left"><p class="text-[10px] font-bold uppercase text-teal-700">ต่อแล้ว</p><p class="text-xl font-black text-teal-700" id="licWfRenewedN">0</p></button>';
        licCards.insertAdjacentElement('afterend', wf);
      }
    }

    if (!document.getElementById('logsFilterBar')) {
      var auditBtn = document.getElementById('logsTabAudit');
      var tabRow = auditBtn && auditBtn.parentElement;
      if (tabRow) {
        var bar = document.createElement('div');
        bar.id = 'logsFilterBar';
        bar.className = 'hidden mb-3 grid grid-cols-1 sm:grid-cols-2 gap-2';
        bar.innerHTML = ''
          + '<input id="logsFilterQuery" oninput="window.debounceLogsSearch()" placeholder="ค้นหาการกระทำ / รายละเอียด" class="px-3 py-2 rounded-xl border border-slate-200 dark:border-slate-600 bg-white dark:bg-slate-800 text-sm dark:text-white outline-none">'
          + '<input id="logsFilterUser" oninput="window.debounceLogsSearch()" placeholder="ชื่อผู้ใช้" class="px-3 py-2 rounded-xl border border-slate-200 dark:border-slate-600 bg-white dark:bg-slate-800 text-sm dark:text-white outline-none">'
          + '<select id="logsFilterEntity" onchange="window.debounceLogsSearch()" class="px-3 py-2 rounded-xl border border-slate-200 dark:border-slate-600 bg-white dark:bg-slate-800 text-sm dark:text-white outline-none"><option value="all">ทุกประเภท</option><option value="PROJECT">โครงการ</option><option value="MAINTENANCE">บำรุงรักษา</option><option value="PROJECT_LICENSE">ใบอนุญาต</option><option value="PROJECT_INCIDENT">เหตุการณ์</option><option value="USER">ผู้ใช้</option><option value="SETTINGS">ตั้งค่า</option><option value="PROJECT_DELETE_REQUEST">คำขอลบ</option></select>'
          + '<div class="grid grid-cols-2 gap-2"><input id="logsFilterFrom" type="date" onchange="window.debounceLogsSearch()" class="px-3 py-2 rounded-xl border border-slate-200 dark:border-slate-600 bg-white dark:bg-slate-800 text-sm dark:text-white outline-none"><input id="logsFilterTo" type="date" onchange="window.debounceLogsSearch()" class="px-3 py-2 rounded-xl border border-slate-200 dark:border-slate-600 bg-white dark:bg-slate-800 text-sm dark:text-white outline-none"></div>';
        var tools = document.createElement('div');
        tools.id = 'logsAuditToolbar';
        tools.className = 'hidden mb-3 flex items-center justify-between gap-2';
        tools.innerHTML = '<span id="logsAuditCount" class="text-xs text-slate-500"></span><button type="button" onclick="window.exportAuditLogsCSV()" class="text-xs font-bold px-3 py-1.5 rounded-lg bg-emerald-50 text-emerald-700 border border-emerald-200">ส่งออก CSV</button>';
        tabRow.insertAdjacentElement('afterend', tools);
        tabRow.insertAdjacentElement('afterend', bar);
      }
    }
  };

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', window.ensurePortableChrome);
  else window.ensurePortableChrome();

  // ---- Multi-device live sync (SAM 2.0): refresh when another device changed data ----
  (function () {
    var last = null, busy = false, origFetch = window.fetch;
    if (typeof origFetch !== 'function') return;
    window.fetch = function (input) {
      var p = origFetch.apply(this, arguments);
      try {
        if (typeof input === 'string' && input.indexOf('/rpc') === 0) {
          p.then(function (r) { var v = r.headers.get('X-Data-Version'); if (v) last = v; }, function () {});
        }
      } catch (e) {}
      return p;
    };
    function userIsBusy() {
      if (window.Swal && Swal.isVisible && Swal.isVisible()) return true;
      if (document.querySelector('[id$="Modal"]:not(.hidden):not([style*="display: none"])')) return true;
      var a = document.activeElement;
      return !!(a && /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName) && a.type !== 'checkbox');
    }
    function poll() {
      if (document.hidden || busy || typeof window.fetchData !== 'function') return;
      origFetch('/rpc', { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ method: 'getDataVersion', args: [] }) })
        .then(function (r) { return r.json(); })
        .then(function (j) {
          var v = j && j.result && String(j.result.version);
          if (!v) return;
          if (last === null) { last = v; return; }
          if (v === last || userIsBusy()) return;
          busy = true;
          window.fetchData(function () {
            last = v; busy = false;
            if (typeof window.refreshAll === 'function') { try { window.refreshAll(); } catch (e) {} }
            if (window.Swal) Swal.fire({ toast: true, position: 'bottom-end', icon: 'info', title: 'อัปเดตข้อมูลจากอุปกรณ์อื่นแล้ว', showConfirmButton: false, timer: 2500 });
          });
          setTimeout(function () { busy = false; }, 15000);
        }).catch(function () {});
    }
    setInterval(poll, 8000);
    document.addEventListener('visibilitychange', function () { if (!document.hidden) poll(); });
  })();

  if ('serviceWorker' in navigator) {
    navigator.serviceWorker.register('/sw.js').catch(function () {});
  }
})();
