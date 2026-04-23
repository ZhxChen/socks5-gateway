/**
 * 审计日志页面
 */

import { api } from '../api.js';
import { formatTime } from '../utils.js';
import { DataTable, Toast } from '../components.js';

let dataTable = null;
let currentPage = 1;
let filters = {
    action: '',
    limit: 50
};

export default {
    name: 'audit',
    title: '审计日志',

    init() {
        currentPage = 1;
        this.render();
        this.initDataTable();
        this.bindEvents();
        this.loadAuditLogs();
    },

    destroy() {
        // 清理工作
    },

    render() {
        const container = document.getElementById('page-container');
        container.innerHTML = `
            <div class="page-header">
                <div class="page-title">
                    <h1>审计日志</h1>
                </div>
            </div>

            <!-- 筛选栏 -->
            <div class="filter-bar">
                <div class="form-group">
                    <label>操作类型</label>
                    <select id="filter-action">
                        <option value="">全部</option>
                        <option value="user_create" ${filters.action === 'user_create' ? 'selected' : ''}>创建用户</option>
                        <option value="user_update" ${filters.action === 'user_update' ? 'selected' : ''}>更新用户</option>
                        <option value="user_delete" ${filters.action === 'user_delete' ? 'selected' : ''}>删除用户</option>
                        <option value="user_enable" ${filters.action === 'user_enable' ? 'selected' : ''}>启用用户</option>
                        <option value="user_disable" ${filters.action === 'user_disable' ? 'selected' : ''}>禁用用户</option>
                        <option value="user_batch_create" ${filters.action === 'user_batch_create' ? 'selected' : ''}>批量创建用户</option>
                        <option value="user_batch_enable" ${filters.action === 'user_batch_enable' ? 'selected' : ''}>批量启用用户</option>
                        <option value="user_batch_disable" ${filters.action === 'user_batch_disable' ? 'selected' : ''}>批量禁用用户</option>
                        <option value="user_batch_delete" ${filters.action === 'user_batch_delete' ? 'selected' : ''}>批量删除用户</option>
                        <option value="session_create" ${filters.action === 'session_create' ? 'selected' : ''}>创建会话</option>
                        <option value="session_end" ${filters.action === 'session_end' ? 'selected' : ''}>结束会话</option>
                        <option value="session_force_kick" ${filters.action === 'session_force_kick' ? 'selected' : ''}>强制踢下线</option>
                        <option value="proxy_auth_failed" ${filters.action === 'proxy_auth_failed' ? 'selected' : ''}>代理认证失败</option>
                        <option value="system_start" ${filters.action === 'system_start' ? 'selected' : ''}>系统启动</option>
                        <option value="system_stop" ${filters.action === 'system_stop' ? 'selected' : ''}>系统停止</option>
                    </select>
                </div>
                <div class="form-group">
                    <label>每页条数</label>
                    <select id="filter-limit">
                        <option value="20" ${filters.limit === 20 ? 'selected' : ''}>20</option>
                        <option value="50" ${filters.limit === 50 ? 'selected' : ''}>50</option>
                        <option value="100" ${filters.limit === 100 ? 'selected' : ''}>100</option>
                    </select>
                </div>
                <div class="form-group">
                    <button class="btn btn-primary" id="apply-filters">应用</button>
                </div>
                <div class="form-group">
                    <button class="btn btn-ghost" id="refresh-btn">刷新</button>
                </div>
            </div>

            <!-- 数据表格 -->
            <div id="audit-table"></div>
        `;
    },

    initDataTable() {
        const container = document.getElementById('audit-table');

        dataTable = new DataTable({
            container: container,
            columns: [
                {
                    key: 'created_at',
                    label: '时间',
                    width: '180px',
                    render: row => formatTime(row.created_at)
                },
                {
                    key: 'actor',
                    label: '来源',
                    width: '100px',
                    render: row => this.renderActor(row)
                },
                {
                    key: 'action',
                    label: '操作',
                    width: '140px',
                    render: row => this.renderAction(row)
                },
                {
                    key: 'target_type',
                    label: '目标类型',
                    width: '100px',
                    render: row => this.escapeHtml(row.target_type || '-')
                },
                {
                    key: 'username',
                    label: '用户名',
                    width: '140px',
                    render: row => this.escapeHtml(row.username || '-')
                },
                {
                    key: 'note',
                    label: '备注',
                    width: '160px',
                    render: row => `<span style="color:var(--text-secondary);">${this.escapeHtml(row.note || '') || '-'}</span>`
                },
                {
                    key: 'details',
                    label: '详情',
                    render: row => this.renderDetails(row)
                }
            ],
            onPageChange: page => {
                currentPage = page;
                this.loadAuditLogs();
            }
        });
    },

    bindEvents() {
        // 应用筛选
        document.getElementById('apply-filters').addEventListener('click', () => {
            filters.action = document.getElementById('filter-action').value;
            filters.limit = parseInt(document.getElementById('filter-limit').value);
            currentPage = 1;
            this.loadAuditLogs();
        });

        // 刷新
        document.getElementById('refresh-btn').addEventListener('click', () => {
            this.loadAuditLogs();
        });
    },

    async loadAuditLogs() {
        try {
            const params = {
                page: currentPage,
                ...filters
            };

            // 移除空值
            Object.keys(params).forEach(key => {
                if (params[key] === '') {
                    delete params[key];
                }
            });

            const response = await api.getAuditLogs(params);

            const logs = Array.isArray(response?.logs) ? response.logs : [];

            dataTable.setData(logs);

            dataTable.setPagination({
                page: currentPage,
                pageSize: filters.limit,
                totalPages: Math.max(1, Math.ceil((response.total || 0) / filters.limit))
            });

        } catch (error) {
            Toast.error(`加载审计日志失败: ${error.message}`);
        }
    },

    renderAction(log) {
        const actionLabels = {
            'user_create': '创建用户',
            'user_update': '更新用户',
            'user_delete': '删除用户',
            'user_enable': '启用用户',
            'user_disable': '禁用用户',
            'user_batch_create': '批量创建用户',
            'user_batch_enable': '批量启用用户',
            'user_batch_disable': '批量禁用用户',
            'user_batch_delete': '批量删除用户',
            'session_create': '创建会话',
            'session_end': '结束会话',
            'proxy_auth_failed': '代理认证失败',
            'session_force_kick': '强制踢下线',
            'system_start': '系统启动',
            'system_stop': '系统停止'
        };

        const label = actionLabels[log.action] || log.action;

        // 根据操作类型设置不同颜色
        const type = this.getActionType(log.action);

        return `<span class="badge badge-${type}" style="white-space:nowrap;">${this.escapeHtml(label)}</span>`;
    },

    getActionType(action) {
        const successActions = [
            'user_create', 'user_update', 'user_enable',
            'user_batch_create', 'user_batch_enable',
            'session_create', 'session_end', 'system_start', 'system_stop'
        ];
        const warningActions = ['user_disable', 'user_batch_disable', 'session_force_kick'];
        const dangerActions = ['user_delete', 'user_batch_delete', 'proxy_auth_failed'];

        if (successActions.includes(action)) return 'success';
        if (warningActions.includes(action)) return 'warning';
        if (dangerActions.includes(action)) return 'danger';
        return 'info';
    },

    renderActor(log) {
        const actor = log.actor || '-';
        if (actor === 'system') {
            return '系统';
        }
        return this.escapeHtml(actor);
    },

    renderDetails(log) {
        if (!log.detail) {
            return '-';
        }

        return `
            <div style="font-size: 12px; color: var(--text-secondary);">
                ${this.escapeHtml(log.detail)}
            </div>
        `;
    },

    escapeHtml(text) {
        const div = document.createElement('div');
        div.textContent = text || '';
        return div.innerHTML;
    }
};
