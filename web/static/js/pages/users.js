/**
 * 用户管理页面
 */

import { api } from '../api.js';
import { formatTime, formatSpeed, formatBytes, debounce } from '../utils.js';
import { DataTable, Modal, Toast, Confirm } from '../components.js';

let dataTable = null;
let currentPage = 1;
let selectedUserIds = [];
let filters = {
    status: '',
    search: ''
};

export default {
    name: 'users',
    title: '用户管理',

    init() {
        currentPage = 1;
        this.render();
        this.initDataTable();
        this.bindEvents();
        this.loadUsers();
    },

    destroy() {
        // 清理选择状态
        selectedUserIds = [];
    },

    render() {
        const container = document.getElementById('page-container');
        container.innerHTML = `
            <div class="page-header">
                <div class="page-title">
                    <h1>用户管理</h1>
                </div>
                <div id="user-actions" class="user-actions">
                    <button class="btn btn-ghost" id="batch-controls" disabled>批量设置策略</button>
                    <button class="btn btn-ghost" id="import-btn">
                        <svg width="16" height="16" viewBox="0 0 20 20" fill="currentColor"><path d="M3 17a1 1 0 011-1h12a1 1 0 110 2H4a1 1 0 01-1-1zm3.293-7.707a1 1 0 011.414 0L9 10.586V3a1 1 0 112 0v7.586l1.293-1.293a1 1 0 111.414 1.414l-3 3a1 1 0 01-1.414 0l-3-3a1 1 0 010-1.414z"/></svg>
                        导入
                    </button>
                    <button class="btn btn-ghost" id="batch-enable-btn" disabled>
                        批量启用
                    </button>
                    <button class="btn btn-ghost" id="batch-disable-btn" disabled>
                        批量禁用
                    </button>
                    <button class="btn btn-ghost btn-danger" id="batch-delete-btn" disabled>
                        批量删除
                    </button>
                    <button class="btn btn-primary" id="create-btn">
                        <svg width="16" height="16" viewBox="0 0 20 20" fill="currentColor"><path fill-rule="evenodd" d="M10 3a1 1 0 011 1v5h5a1 1 0 110 2h-5v5a1 1 0 11-2 0v-5H4a1 1 0 110-2h5V4a1 1 0 011-1z" clip-rule="evenodd"/></svg>
                        创建用户
                    </button>
                </div>
            </div>

            <div class="tabs">
                <button class="tab active" id="users-tab">用户列表</button>
                <button class="tab" id="windows-tab">时间段模板</button>
            </div>
            <div id="window-panel" class="hidden"></div>
            <div id="user-panel">
            <div class="filter-bar">
                <div class="form-group search-box">
                    <input type="text" id="search-input" placeholder="搜索用户名..." value="${this.escapeHtml(filters.search)}">
                </div>
                <div class="form-group">
                    <select id="status-filter">
                        <option value="">全部状态</option>
                        <option value="active" ${filters.status === 'active' ? 'selected' : ''}>已启用</option>
                        <option value="disabled" ${filters.status === 'disabled' ? 'selected' : ''}>已禁用</option>
                    </select>
                </div>
                <div class="form-group">
                    <button class="btn btn-ghost" id="refresh-btn">刷新</button>
                </div>
            </div>

            <!-- 数据表格 -->
            <div id="users-table"></div>
            </div>
        `;
    },

    initDataTable() {
        const container = document.getElementById('users-table');

        dataTable = new DataTable({
            container: container,
            selectable: true,
            sortable: true,
            actionsWidth: '240px',
            columns: [
                { key: 'id', label: 'ID', width: '60px' },
                { key: 'username', label: '用户名', width: '150px' },
                {
                    key: 'note',
                    label: '备注',
                    width: '220px',
                    render: row => {
                        const note = row.note || '-';
                        const safeNote = this.escapeHtml(note);
                        return `<span class="user-note" title="${safeNote}">${safeNote}</span>`;
                    }
                },
                {
                    key: 'status',
                    label: '状态',
                    width: '100px',
                    render: row => this.renderStatus(row)
                },
                {
                    key: 'controls', label: '访问控制与配额', render: row => this.summary(row)
                },
                {
                    key: 'created_at',
                    label: '创建时间',
                    width: '180px',
                    render: row => formatTime(row.created_at)
                }
            ],
            actions: [
                { label: '编辑', handler: row => this.editUser(row.id) },
                {
                    label: row => row.status === 'active' ? '禁用' : '启用',
                    handler: row => row.status === 'active' ? this.disableUser(row.id) : this.enableUser(row.id),
                    className: 'btn-ghost'
                },
                { label: '删除', handler: row => this.deleteUser(row.id), className: 'btn-ghost btn-danger' }
            ],
            onRowSelect: ids => {
                selectedUserIds = ids;
                this.updateBatchButtons();
            },
            onPageChange: page => {
                currentPage = page;
                this.loadUsers();
            }
        });
    },

    bindEvents() {
        const tab = windows => {
            document.getElementById('users-tab').classList.toggle('active', !windows);
            document.getElementById('windows-tab').classList.toggle('active', windows);
            document.getElementById('user-panel').classList.toggle('hidden', windows);
            document.getElementById('user-actions').classList.toggle('hidden', windows);
            document.getElementById('window-panel').classList.toggle('hidden', !windows);
        };
        document.getElementById('users-tab').onclick = () => tab(false);
        document.getElementById('windows-tab').onclick = () => tab(true);
        document.getElementById('batch-controls').onclick = () => this.policyModal({}, [...selectedUserIds]);
        // 搜索
        document.getElementById('search-input').addEventListener('input', debounce(e => {
            filters.search = e.target.value;
            currentPage = 1;
            this.loadUsers();
        }, 300));

        // 状态筛选
        document.getElementById('status-filter').addEventListener('change', e => {
            filters.status = e.target.value;
            currentPage = 1;
            this.loadUsers();
        });

        // 刷新
        document.getElementById('refresh-btn').addEventListener('click', () => {
            this.loadUsers();
        });

        // 创建用户
        document.getElementById('create-btn').addEventListener('click', () => {
            this.showCreateModal();
        });

        // 批量操作
        document.getElementById('batch-enable-btn').addEventListener('click', () => {
            this.batchEnableUsers();
        });

        document.getElementById('batch-disable-btn').addEventListener('click', () => {
            this.batchDisableUsers();
        });

        document.getElementById('batch-delete-btn').addEventListener('click', () => {
            this.batchDeleteUsers();
        });

        // 导入
        document.getElementById('import-btn').addEventListener('click', () => {
            this.showImportModal();
        });
    },

    async loadUsers() {
        try {
            const params = {
                page: currentPage,
                page_size: 20,
                ...filters
            };

            const [response, windows] = await Promise.all([api.getUsers(params), api.windows()]);
            if (!document.getElementById('users-table')) return;
            this.windows = windows;
            this.renderWindows();
            const users = Array.isArray(response.data) ? response.data : [];
            const total = response.total || 0;

            dataTable.setData(users);

            dataTable.setPagination({
                page: currentPage,
                pageSize: 20,
                totalPages: Math.max(1, Math.ceil(total / 20))
            });

        } catch (error) {
            Toast.error(`加载用户失败: ${error.message}`);
        }
    },

    updateBatchButtons() {
        const hasSelection = selectedUserIds.length > 0;
        const policy = document.getElementById('batch-controls');
        policy.disabled = !hasSelection;
        policy.textContent = hasSelection ? '批量设置策略 (' + selectedUserIds.length + ')' : '批量设置策略';
        document.getElementById('batch-enable-btn').disabled = !hasSelection;
        document.getElementById('batch-disable-btn').disabled = !hasSelection;
        document.getElementById('batch-delete-btn').disabled = !hasSelection;
    },

    renderStatus(user) {
        if (user.status === 'active') {
            return '<span class="badge badge-success">已启用</span>';
        } else {
            return '<span class="badge badge-danger">已禁用</span>';
        }
    },

    // ===== 用户操作 =====

    summary(u) {
        const tags = [];
        if (u.remaining_duration_seconds != null) tags.push('剩余 ' + (u.remaining_duration_seconds / 3600).toFixed(2) + ' h');
        if (u.expires_at) tags.push(formatTime(u.expires_at) + ' 到期');
        if (u.traffic_quota_bytes) tags.push(formatBytes(u.traffic_quota_used_bytes) + ' / ' + formatBytes(u.traffic_quota_bytes));
        if (u.rate_limit_download_bps) tags.push('↓ ' + formatSpeed(u.rate_limit_download_bps));
        if (u.rate_limit_upload_bps) tags.push('↑ ' + formatSpeed(u.rate_limit_upload_bps));
        if (u.time_window_template_id) tags.push(this.windows?.find(t => t.id === u.time_window_template_id)?.name || '时段 #' + u.time_window_template_id);
        return tags.length ? `<div class="control-tags">${tags.map(t => `<span>${this.escapeHtml(t)}</span>`).join('')}</div>` : '<span class="text-muted">不限</span>';
    },

    showCreateModal() { this.policyModal(); },
    async editUser(id) {
        try { this.policyModal(await api.getUser(id)); }
        catch (e) { Toast.error(this.escapeHtml(e.message)); }
    },

    policyModal(u = {}, ids = null) {
        const batch = !!ids;
        const field = (id, label, value = '', type = 'text') => `<label>${label}<input id="ctl-${id}" type="${type}" value="${this.escapeHtml(String(value))}" ${type === 'number' ? 'min="0" step="any"' : ''}></label>`;
        const amount = (key, label, bytes, rate = false) => {
            const units = rate ? ['KB/s', 'MB/s'] : ['MB', 'GB', 'TB'];
            const base = rate ? 1024 : 1024 ** 2;
            const scale = !bytes ? (rate ? 0 : 1) : Math.max(0, units.findLastIndex((_, i) => bytes >= base * 1024 ** i));
            return `<div class="control-amount">${field(key, label, bytes ? bytes / (base * 1024 ** scale) : '', 'number')}
                <select aria-label="${label}单位" id="ctl-${key}-unit">${units.map((name, i) => `<option value="${base * 1024 ** i}" ${i === scale ? 'selected' : ''}>${name}</option>`).join('')}</select></div>`;
        };
        const row = (key, label, enabled, content) => `<section class="control-row" data-key="${key}">
            <div class="control-heading">${batch ? `<strong>${label}</strong><select class="mode" aria-label="${label}">
                <option value="keep">保持不变</option><option value="set">统一设置</option><option value="clear">清除限制</option></select>`
                : `<label><input type="checkbox" class="mode" ${enabled ? 'checked' : ''}> ${label}</label>`}</div>
            <div class="control-values ${!enabled ? 'hidden' : ''}">${content}</div></section>`;
        const expires = u.expires_at ? new Date(u.expires_at) : null;
        const localTime = expires ? new Date(expires.getTime() - expires.getTimezoneOffset() * 60000).toISOString().slice(0, 16) : '';
        const hours = u.remaining_duration_seconds == null ? '' : u.remaining_duration_seconds / 3600;
        const modal = new Modal({
            title: batch ? `批量设置策略 · ${ids.length} 个用户` : (u.id ? '编辑用户' : '创建用户'),
            content: `<div class="control-editor">
                ${batch ? '<p>仅更改选中的策略。清除限制后，该项不再限制使用。</p>' : `<div class="control-values">
                    ${field('username', '用户名', u.username)}${field('password', u.id ? '新密码（留空不修改）' : '密码', '', 'password')}
                    ${field('note', '备注', u.note)}</div>`}
                ${row('duration', '在线剩余时长', hours !== '', `<select id="ctl-append" aria-label="时长方式"><option value="set">覆盖设为</option><option value="append">原基础上追加</option></select>${field('hours','小时',hours,'number')}`)}
                ${row('expiry','到期时间',!!expires,field('expires','截止时间（本地时区）',localTime,'datetime-local'))}
                ${row('quota','总流量配额',!!u.traffic_quota_bytes,amount('quota','总量',u.traffic_quota_bytes) + `<label><input type="checkbox" id="ctl-reset"> 同时重置已用流量${u.id ? '（已用 ' + formatBytes(u.traffic_quota_used_bytes) + '）' : ''}</label>`)}
                ${row('rate','速率限制',u.rate_limit_download_bps || u.rate_limit_upload_bps,amount('down','下行',u.rate_limit_download_bps,true) + amount('up','上行',u.rate_limit_upload_bps,true) + '<small>同账号共享。单向留空表示该方向不限。</small>')}
                ${row('window','在线时间段',!!u.time_window_template_id,`<select id="ctl-window" aria-label="时间段模板"><option value="">请选择时间段模板</option>${(this.windows || []).map(t => `<option value="${t.id}" ${u.time_window_template_id === t.id ? 'selected' : ''}>${this.escapeHtml(t.name)} · ${this.escapeHtml(t.timezone)}</option>`).join('')}</select>`)}
            </div>`,
            footer: '<button class="btn btn-ghost" id="ctl-cancel">取消</button><button class="btn btn-primary" id="ctl-save">保存设置</button>'
        });
        modal.open();
        modal.container.classList.add('control-modal');
        const el = id => modal.container.querySelector('#ctl-' + id);
        const rows = [...modal.container.querySelectorAll('.control-row')];
        const mode = row => {
            const input = row.querySelector('.mode');
            return batch ? input.value : input.checked ? 'set' : 'clear';
        };
        rows.forEach(row => {
            row.oninput = row.onchange = () => {
                row.dataset.edited = 'yes';
                row.querySelector('.control-values').classList.toggle('hidden', mode(row) !== 'set');
            };
        });
        el('append').onchange = () => { el('hours').value = el('append').value === 'append' ? '' : hours; };
        const bytes = key => {
            if (!el(key).value) return null;
            const n = Math.round(Number(el(key).value) * Number(el(key + '-unit').value));
            if (!Number.isSafeInteger(n) || n <= 0) throw new Error('流量和速率须为有效正数');
            return n;
        };
        el('cancel').onclick = () => modal.close();
        el('save').onclick = async event => {
            const button = event.currentTarget;
            button.disabled = true;
            try {
                const controls = {};
                for (const row of rows) {
                    const key = row.dataset.key;
                    if (!batch && !row.dataset.edited) continue;
                    const v = controls[key] = { mode: mode(row) };
                    if (v.mode !== 'set') continue;
                    switch (key) {
                    case 'duration':
                        v.value = Math.round(Number(el('hours').value) * 3600);
                        if (!el('hours').value || !Number.isSafeInteger(v.value) || v.value < 0) throw new Error('请填写有效小时数');
                        v.append = el('append').value === 'append';
                        break;
                    case 'expiry':
                        if (!el('expires').value) throw new Error('请选择到期时间');
                        v.at = new Date(el('expires').value).toISOString();
                        break;
                    case 'quota':
                        v.value = bytes('quota');
                        if (!v.value) throw new Error('请填写配额');
                        v.reset = el('reset').checked;
                        break;
                    case 'rate':
                        v.download = bytes('down'); v.upload = bytes('up');
                        if (!v.download && !v.upload) throw new Error('至少设置一个方向的速率');
                        break;
                    case 'window':
                        v.value = Number(el('window').value);
                        if (!v.value) throw new Error('请先创建并选择时段模板');
                    }
                }
                if (batch) {
                    if (!Object.values(controls).some(v => v.mode !== 'keep')) throw new Error('请至少更改一项策略');
                    await api.batchControls(ids, controls);
                    dataTable.clearSelection();
                } else {
                    const data = { username: el('username').value.trim(), note: el('note').value.trim(), controls };
                    if (!u.id || el('password').value) data.password = el('password').value;
                    if (u.id) await api.updateUser(u.id, data);
                    else await api.createUser(data);
                }
                modal.close();
                Toast.success('用户设置已保存');
                this.loadUsers();
            } catch (e) { Toast.error(this.escapeHtml(e.message)); }
            finally { button.disabled = false; }
        };
    },

    async enableUser(userId) {
        try {
            await api.enableUser(userId);
            Toast.success('用户已启用');
            this.loadUsers();
        } catch (error) {
            Toast.error(`启用失败: ${error.message}`);
        }
    },

    async disableUser(userId) {
        Confirm({
            title: '禁用用户',
            message: '确定要禁用此用户吗？禁用后该用户将无法使用代理服务。',
            danger: true,
            onConfirm: async () => {
                try {
                    await api.disableUser(userId);
                    Toast.success('用户已禁用');
                    this.loadUsers();
                } catch (error) {
                    Toast.error(`禁用失败: ${error.message}`);
                }
            }
        });
    },

    async deleteUser(userId) {
        Confirm({
            title: '删除用户',
            message: '确定要删除此用户吗？此操作不可恢复。',
            danger: true,
            onConfirm: async () => {
                try {
                    await api.deleteUser(userId);
                    Toast.success('用户已删除');
                    this.loadUsers();
                } catch (error) {
                    Toast.error(`删除失败: ${error.message}`);
                }
            }
        });
    },

    // ===== 批量操作 =====

    async batchEnableUsers() {
        if (selectedUserIds.length === 0) return;

        try {
            await api.batchEnableUsers(selectedUserIds);
            Toast.success(`已启用 ${selectedUserIds.length} 个用户`);
            selectedUserIds = [];
            this.updateBatchButtons();
            this.loadUsers();
        } catch (error) {
            Toast.error(`批量启用失败: ${error.message}`);
        }
    },

    async batchDisableUsers() {
        if (selectedUserIds.length === 0) return;

        Confirm({
            title: '批量禁用用户',
            message: `确定要禁用 ${selectedUserIds.length} 个用户吗？`,
            danger: true,
            onConfirm: async () => {
                try {
                    await api.batchDisableUsers(selectedUserIds);
                    Toast.success(`已禁用 ${selectedUserIds.length} 个用户`);
                    selectedUserIds = [];
                    this.updateBatchButtons();
                    this.loadUsers();
                } catch (error) {
                    Toast.error(`批量禁用失败: ${error.message}`);
                }
            }
        });
    },

    async batchDeleteUsers() {
        if (selectedUserIds.length === 0) return;

        Confirm({
            title: '批量删除用户',
            message: `确定要删除 ${selectedUserIds.length} 个用户吗？此操作不可恢复。`,
            danger: true,
            onConfirm: async () => {
                try {
                    await api.batchDeleteUsers(selectedUserIds);
                    Toast.success(`已删除 ${selectedUserIds.length} 个用户`);
                    selectedUserIds = [];
                    this.updateBatchButtons();
                    this.loadUsers();
                } catch (error) {
                    Toast.error(`批量删除失败: ${error.message}`);
                }
            }
        });
    },

    // ===== 导入功能 =====

    renderWindows() {
        const panel = document.getElementById('window-panel');
        if (!panel) return;
        panel.innerHTML = `<div class="window-toolbar">
            <div><strong>每周可用时段</strong><p class="text-muted">按模板时区执行，保存后对已绑定用户立即生效。</p></div>
            <button class="btn btn-primary" id="window-new">创建模板</button></div>
            <div class="window-list">${this.windows.map(t => `<article class="card">
                <strong>${this.escapeHtml(t.name)}</strong> · ${t.bound_users} 人绑定
                <p>${this.escapeHtml(t.timezone)} · 每周 ${t.rules.join('').split('1').length - 1} 小时</p>
                <p class="text-muted">${this.escapeHtml(t.description)}</p>
                <button data-edit="${t.id}" class="btn btn-ghost">编辑时段</button>
                <button data-remove="${t.id}" class="btn btn-ghost btn-danger">删除</button>
            </article>`).join('') || '<p class="text-muted">还没有模板。创建后可在用户列表中批量应用。</p>'}</div>`;
        panel.querySelector('#window-new').onclick = () => this.windowModal();
        panel.querySelectorAll('[data-edit]').forEach(b => b.onclick = () => this.windowModal(this.windows.find(t => t.id === Number(b.dataset.edit))));
        panel.querySelectorAll('[data-remove]').forEach(b => b.onclick = () => {
            const t = this.windows.find(t => t.id === Number(b.dataset.remove));
            Confirm({ title: '删除时间段模板', danger: true,
                message: `删除后将解除 ${t.bound_users} 个用户的时段限制，确认删除？`,
                onConfirm: async () => {
                    try { await api.deleteWindow(t.id); await this.loadUsers(); }
                    catch (e) { Toast.error(this.escapeHtml(e.message)); }
                }
            });
        });
    },

    windowModal(t = {}) {
        const days = Array.from('一二三四五六日');
        const hours = Array.from({ length: 24 }, (_, i) => i);
        const modal = new Modal({
            title: t.id ? '编辑时间段模板' : '创建时间段模板',
            content: `<div class="control-editor">
                <div class="control-values">
                    <label>模板名<input id="window-name" value="${this.escapeHtml(t.name || '')}" placeholder="工作日白天"></label>
                    <label>时区<input id="window-zone" value="${this.escapeHtml(t.timezone || 'Asia/Shanghai')}"></label>
                    <label>描述<input id="window-description" value="${this.escapeHtml(t.description || '')}"></label>
                </div>
                <div class="window-presets">
                    <button class="btn btn-ghost" data-preset="work">工作日 09–18</button>
                    <button class="btn btn-ghost" data-preset="evening">每天 18–24</button>
                    <button class="btn btn-ghost" data-preset="all">全天</button>
                    <button class="btn btn-ghost" data-preset="none">清空</button>
                </div>
                <p>绿色允许，灰色禁止。点击切换一小时，点击星期切换整天。</p>
                <div class="window-scroll"><div class="window-grid"><span></span>
                    ${hours.map(h => `<span>${String(h).padStart(2,'0')}</span>`).join('')}
                    ${days.map((d, i) => `<button class="window-day" data-day="${i}">周${d}</button>${hours.map(h => `<button class="window-hour" aria-label="周${d} ${h}点至${h + 1}点" aria-pressed="false"></button>`).join('')}`).join('')}
                </div></div>
                <p id="window-count" aria-live="polite"></p></div>`,
            footer: '<button class="btn btn-ghost" id="window-cancel">取消</button><button class="btn btn-primary" id="window-save">保存模板</button>'
        });
        modal.open();
        modal.container.classList.add('window-modal');
        const root = modal.container;
        const cells = [...root.querySelectorAll('.window-hour')];
        const active = c => c.getAttribute('aria-pressed') === 'true';
        const count = () => { root.querySelector('#window-count').textContent = `每周允许 ${cells.filter(active).length} 小时 · 已绑定 ${t.bound_users || 0} 人`; };
        const set = (c, on) => c.setAttribute('aria-pressed', String(on));
        const preset = key => {
            cells.forEach((c, i) => {
                const day = Math.floor(i / 24), h = i % 24;
                set(c, key === 'saved' ? t.rules[day][h] === '1' :
                    key === 'all' || (key === 'work' && day < 5 && h >= 9 && h < 18) || (key === 'evening' && h >= 18));
            });
            count();
        };
        preset(t.rules ? 'saved' : 'work');
        cells.forEach(c => c.onclick = () => { set(c, !active(c)); count(); });
        root.querySelectorAll('[data-preset]').forEach(b => b.onclick = () => preset(b.dataset.preset));
        root.querySelectorAll('[data-day]').forEach(b => b.onclick = () => {
            const start = Number(b.dataset.day) * 24;
            const row = cells.slice(start, start + 24);
            const on = !row.every(active);
            row.forEach(c => set(c, on)); count();
        });
        root.querySelector('#window-cancel').onclick = () => modal.close();
        root.querySelector('#window-save').onclick = async event => {
            const button = event.currentTarget;
            button.disabled = true;
            try {
                const rules = days.map((_, d) => cells.slice(d * 24, d * 24 + 24).map(c => active(c) ? '1' : '0').join(''));
                await api.saveWindow(t.id, { name: root.querySelector('#window-name').value.trim(),
                    timezone: root.querySelector('#window-zone').value.trim(),
                    description: root.querySelector('#window-description').value.trim(), rules });
                modal.close();
                Toast.success('模板已保存');
                this.loadUsers();
            } catch (e) { Toast.error(this.escapeHtml(e.message)); }
            finally { button.disabled = false; }
        };
    },

    showImportModal() {
        let file, version = 0, sending = false;
        const modal = new Modal({
            title: '从 CSV 导入用户',
            content: `<div class="csv-tools"><button class="btn btn-ghost" id="csv-download">下载模板</button>
                <p>支持 UTF-8、UTF-16、GBK 和 GB18030。可选策略留空表示不限，到期时间按北京时间填写。模板名须与已有模板一致。</p>
                <label class="csv-drop" id="csv-drop"><strong id="csv-name">拖入文件或点击选择 CSV</strong>
                <span>单个文件，最大 2 MB</span><input type="file" id="csv-file" accept=".csv,text/csv"></label>
                <label><input type="checkbox" id="csv-skip" checked> 跳过示例行（example_alice）</label>
                <p id="csv-summary" aria-live="polite">预检仅校验，不创建用户。确认后仅导入通过的行。</p>
                <div class="csv-preview" id="csv-preview"></div></div>`,
            footer: '<button class="btn btn-ghost" id="csv-close">关闭</button><button class="btn btn-primary" disabled id="csv-submit">确认导入</button>',
            onClose: () => { version++; }
        });
        modal.open();
        modal.container.classList.add('control-modal');
        const get = id => modal.container.querySelector('#csv-' + id);
        const submit = get('submit'), skip = get('skip'), drop = get('drop'), input = get('file');
        const summary = get('summary'), table = get('preview');
        get('close').onclick = () => modal.close();
        get('download').onclick = async () => {
            try {
                const link = document.createElement('a');
                link.href = URL.createObjectURL(await api.importTemplate());
                link.download = 'users_import_template.csv';
                link.click();
                setTimeout(() => URL.revokeObjectURL(link.href), 10000);
            } catch (e) { Toast.error(this.escapeHtml(e.message)); }
        };
        const load = async preview => {
            if (sending) return;
            const current = ++version;
            submit.disabled = true; table.innerHTML = '';
            if (!file || !/\.csv$/i.test(file.name) || file.size > 2 * 1024 ** 2) {
                summary.textContent = '请选择一个不超过 2 MB 的 .csv 文件'; return;
            }
            sending = !preview;
            skip.disabled = input.disabled = sending;
            get('name').textContent = file.name;
            summary.textContent = preview ? '正在预检…' : '正在导入…';
            try {
                const result = await api.batchImportUsers(file, skip.checked, preview);
                if (version !== current) return;
                summary.textContent = `${result.encoding} · ${preview ? '可导入 ' + result.ready : '已创建 ' + result.success} · 失败 ${result.failed} · 跳过 ${result.skipped}`;
                const labels = { ready: '可导入', success: '成功', failed: '失败', skipped: '已跳过' };
                table.innerHTML = `<table class="table"><thead><tr><th>行</th><th>用户名</th><th>备注</th><th>结果</th></tr></thead>
                    <tbody>${result.rows.map(row => `<tr><td>${row.line}</td><td>${this.escapeHtml(row.username)}</td><td>${this.escapeHtml(row.note)}</td><td class="${row.status === 'failed' ? 'text-danger' : ''}">${labels[row.status]} ${this.escapeHtml(row.message)}</td></tr>`).join('')}</tbody></table>`;
                submit.disabled = !preview || !result.ready;
                if (!preview) this.loadUsers();
            } catch (e) { if (version === current) summary.textContent = e.message; }
            finally { if (version === current) { sending = false; skip.disabled = input.disabled = false; } }
        };
        input.onchange = () => { file = input.files[0]; load(true); };
        drop.ondragover = e => { e.preventDefault(); drop.classList.add('dragging'); };
        drop.ondragleave = () => drop.classList.remove('dragging');
        drop.ondrop = e => {
            e.preventDefault(); drop.classList.remove('dragging');
            if (sending) return;
            file = e.dataTransfer.files.length === 1 ? e.dataTransfer.files[0] : null;
            load(true);
        };
        skip.onchange = () => load(true);
        submit.onclick = () => load(false);
    },

    escapeHtml(text) {
        const div = document.createElement('div');
        div.textContent = text || '';
        return div.innerHTML.replaceAll('"', '&quot;').replaceAll("'", '&#39;');
    }
};
