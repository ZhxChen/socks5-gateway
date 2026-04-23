/**
 * 用户管理页面
 */

import { api } from '../api.js';
import { formatTime, debounce } from '../utils.js';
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
                <div style="display: flex; gap: 12px;">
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

            <!-- 筛选栏 -->
            <div class="filter-bar">
                <div class="form-group search-box">
                    <input type="text" id="search-input" placeholder="搜索用户名..." value="${filters.search}">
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

            const response = await api.getUsers(params);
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

    showCreateModal() {
        const modal = new Modal({
            title: '创建用户',
            content: `
                <div class="form-group">
                    <label>用户名</label>
                    <input type="text" id="new-username" placeholder="3-32字符，仅字母、数字、下划线" required>
                </div>
                <div class="form-group">
                    <label>密码</label>
                    <input type="password" id="new-password" placeholder="至少6字符" required>
                </div>
                <div class="form-group">
                    <label>备注</label>
                    <input type="text" id="new-note" placeholder="可选备注信息">
                </div>
            `,
            footer: `
                <button class="btn btn-ghost" id="create-cancel">取消</button>
                <button class="btn btn-primary" id="create-submit">创建</button>
            `
        });

        modal.open();

        modal.container.querySelector('#create-cancel').onclick = () => modal.close();
        modal.container.querySelector('#create-submit').onclick = async () => {
            const username = document.getElementById('new-username').value.trim();
            const password = document.getElementById('new-password').value;
            const note = document.getElementById('new-note').value.trim();

            if (!username || !password) {
                Toast.error('请填写用户名和密码');
                return;
            }

            try {
                await api.createUser({ username, password, note });
                Toast.success('用户创建成功');
                modal.close();
                this.loadUsers();
            } catch (error) {
                Toast.error(`创建失败: ${error.message}`);
            }
        };
    },

    async editUser(userId) {
        try {
            const user = await api.getUser(userId);

            const modal = new Modal({
                title: '编辑用户',
                content: `
                    <div class="form-group">
                        <label>用户名</label>
                        <input type="text" id="edit-username" value="${this.escapeHtml(user.username)}">
                    </div>
                    <div class="form-group">
                        <label>新密码（留空不修改）</label>
                        <input type="password" id="edit-password" placeholder="留空不修改密码">
                    </div>
                    <div class="form-group">
                        <label>备注</label>
                        <input type="text" id="edit-note" value="${this.escapeHtml(user.note || '')}">
                    </div>
                `,
                footer: `
                    <button class="btn btn-ghost" id="edit-cancel">取消</button>
                    <button class="btn btn-primary" id="edit-submit">保存</button>
                `
            });

            modal.open();

            modal.container.querySelector('#edit-cancel').onclick = () => modal.close();
            modal.container.querySelector('#edit-submit').onclick = async () => {
                const username = document.getElementById('edit-username').value.trim();
                const password = document.getElementById('edit-password').value;
                const note = document.getElementById('edit-note').value.trim();

                const updates = { username, note };
                if (password) {
                    updates.password = password;
                }

                try {
                    await api.updateUser(userId, updates);
                    Toast.success('用户更新成功');
                    modal.close();
                    this.loadUsers();
                } catch (error) {
                    Toast.error(`更新失败: ${error.message}`);
                }
            };

        } catch (error) {
            Toast.error(`加载用户失败: ${error.message}`);
        }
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

    showImportModal() {
        const modal = new Modal({
            title: '批量导入用户',
            content: `
                <div class="form-group">
                    <label>CSV 数据</label>
                    <textarea id="import-csv" placeholder="格式: username,password,note&#10;user1,pass123,User One&#10;user2,pass456,User Two"></textarea>
                    <div style="font-size: 12px; color: var(--text-muted); margin-top: 8px;">
                        格式：每行一个用户，用逗号分隔用户名、密码、备注（可选）
                    </div>
                </div>
                <div id="import-result"></div>
            `,
            footer: `
                <button class="btn btn-ghost" id="import-cancel">取消</button>
                <button class="btn btn-primary" id="import-submit">导入</button>
            `
        });

        modal.open();

        modal.container.querySelector('#import-cancel').onclick = () => modal.close();
        modal.container.querySelector('#import-submit').onclick = async () => {
            const csv = document.getElementById('import-csv').value.trim();

            if (!csv) {
                Toast.error('请输入 CSV 数据');
                return;
            }

            try {
                const result = await api.batchImportUsers(csv);
                const successCount = result.success || 0;
                const failedDetails = Array.isArray(result.failed_details) ? result.failed_details : [];

                const resultDiv = document.getElementById('import-result');
                resultDiv.innerHTML = `
                    <div class="mb-2">
                        <span class="text-success">成功导入: ${successCount}</span>
                        ${failedDetails.length > 0 ? `<span class="text-danger ml-2">失败: ${failedDetails.length}</span>` : ''}
                    </div>
                    ${failedDetails.length > 0 ? `
                        <div style="max-height: 200px; overflow-y: auto; font-size: 12px; color: var(--text-muted);">
                            ${failedDetails.map(message => `<div>${this.escapeHtml(message)}</div>`).join('')}
                        </div>
                    ` : ''}
                `;

                if (successCount > 0) {
                    Toast.success(`成功导入 ${successCount} 个用户`);
                    this.loadUsers();
                }

            } catch (error) {
                Toast.error(`导入失败: ${error.message}`);
            }
        };
    },

    escapeHtml(text) {
        const div = document.createElement('div');
        div.textContent = text || '';
        return div.innerHTML;
    }
};
