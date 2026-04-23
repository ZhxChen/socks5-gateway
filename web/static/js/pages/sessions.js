/**
 * 会话监控页面
 */

import { api } from '../api.js';
import { formatDuration, formatTime, dom } from '../utils.js';
import { DataTable, Toast } from '../components.js';

let activeTable = null;
let historyTable = null;
let currentTab = 'active';
let refreshInterval = null;
let currentPage = 1;

export default {
    name: 'sessions',
    title: '会话监控',

    init() {
        currentTab = 'active';
        this.render();
        this.initTables();
        this.bindEvents();
        this.loadData();
        this.startAutoRefresh();
    },

    destroy() {
        this.stopAutoRefresh();
    },

    render() {
        const container = document.getElementById('page-container');
        container.innerHTML = `
            <div class="page-header">
                <div class="page-title">
                    <h1>会话监控</h1>
                </div>
            </div>

            <!-- Tab 切换 -->
            <div class="tabs">
                <button class="tab active" data-tab="active" id="tab-active">活跃会话</button>
                <button class="tab" data-tab="history" id="tab-history">历史会话</button>
            </div>

            <!-- 表格容器 -->
            <div id="sessions-table-container"></div>
        `;
    },

    initTables() {
        const container = document.getElementById('sessions-table-container');

        // 活跃会话表格
        activeTable = new DataTable({
            container: container,
            columns: [
                { key: 'username', label: '用户名', width: '120px' },
                {
                    key: 'note',
                    label: '备注',
                    width: '150px',
                    render: row => `<span style="color:var(--text-secondary);">${this.escapeHtml(row.note || '')}</span>`
                },
                {
                    key: 'remote_addr',
                    label: '来源 IP',
                    width: '150px',
                    render: row => this.escapeHtml(row.remote_addr || '-')
                },
                { 
                    key: 'active_conns', 
                    label: '活跃连接数', 
                    width: '100px',
                    render: row => `<span style="color:var(--success); font-weight:bold;">${row.active_conns || 0}</span>`
                },
                { key: 'connection_count', label: '总连接数', width: '100px' },
                {
                    key: 'started_at',
                    label: '持续时间',
                    width: '120px',
                    render: row => formatDuration(row.started_at)
                },
                {
                    key: 'actions',
                    label: '操作',
                    width: '100px',
                    render: row => `
                        <button class="btn btn-sm btn-danger action-kick" data-user-id="${row.user_id}">
                            踢线
                        </button>
                    `
                }
            ]
        });

        // 历史会话表格
        historyTable = new DataTable({
            container: container,
            pagination: { pageSize: 20, page: 1 },
            columns: [
                { key: 'id', label: '会话 ID', width: '200px' },
                { key: 'username', label: '用户名', width: '150px' },
                {
                    key: 'note',
                    label: '备注',
                    width: '150px',
                    render: row => `<span style="color:var(--text-secondary);">${this.escapeHtml(row.note || '')}</span>`
                },
                {
                    key: 'client_ip',
                    label: '来源 IP',
                    width: '150px',
                    render: row => this.escapeHtml(row.client_ip || '-')
                },
                { key: 'connection_count', label: '连接数', width: '100px' },
                {
                    key: 'duration',
                    label: '持续时间',
                    width: '100px',
                    render: row => formatDuration(row.started_at, row.ended_at)
                },
                {
                    key: 'started_at',
                    label: '开始时间',
                    width: '180px',
                    render: row => formatTime(row.started_at)
                },
                {
                    key: 'ended_at',
                    label: '结束时间',
                    width: '180px',
                    render: row => formatTime(row.ended_at)
                }
            ],
            onPageChange: page => {
                currentPage = page;
                this.loadHistorySessions();
            }
        });
    },

    bindEvents() {
        // Tab 切换
        document.getElementById('tab-active').addEventListener('click', () => {
            this.switchTab('active');
        });

        document.getElementById('tab-history').addEventListener('click', () => {
            this.switchTab('history');
        });

        // 踢线下线操作代理事件
        document.getElementById('sessions-table-container').addEventListener('click', async (e) => {
            const kickBtn = e.target.closest('.action-kick');
            if (kickBtn && currentTab === 'active') {
                const userId = parseInt(kickBtn.dataset.userId, 10);
                if (!userId) return;
                
                if (confirm('确定要强制该用户的所有会话下线吗？这不会禁用账号，但会允许用户从新 IP 登录。')) {
                    try {
                        const res = await api.kickSessionUser(userId);
                        Toast.success(`成功踢出该用户的 ${res.kicked_sessions || 0} 个会话`);
                        this.loadActiveSessions();
                    } catch (error) {
                        Toast.error(`操作失败: ${error.message}`);
                    }
                }
            }
        });
    },

    switchTab(tab) {
        currentTab = tab;

        // 更新 Tab 样式
        document.getElementById('tab-active').classList.toggle('active', tab === 'active');
        document.getElementById('tab-history').classList.toggle('active', tab === 'history');

        // 加载数据
        this.loadData();
    },

    async loadData() {
        if (currentTab === 'active') {
            await this.loadActiveSessions();
        } else {
            await this.loadHistorySessions();
        }
    },

    async loadActiveSessions() {
        try {
            const response = await api.getSessions();
            const sessions = Array.isArray(response?.sessions) ? response.sessions : [];

            if (sessions.length === 0) {
                activeTable.setData([]);
                return;
            }

            // 添加用户名（需要从在线用户接口获取）
            try {
                const onlineUsersResponse = await api.getOnlineUsers();
                const onlineUsers = Array.isArray(onlineUsersResponse?.users) ? onlineUsersResponse.users : [];
                const userMap = {};

                onlineUsers.forEach(user => {
                    userMap[user.user_id] = user.username;
                });

                sessions.forEach(session => {
                    if (session.user_id && userMap[session.user_id]) {
                        session.username = userMap[session.user_id];
                    }
                });
            } catch (error) {
                console.error('获取在线用户失败:', error);
            }

            activeTable.setData(sessions);

        } catch (error) {
            Toast.error(`加载活跃会话失败: ${error.message}`);
        }
    },

    async loadHistorySessions() {
        try {
            const params = {
                offset: (currentPage - 1) * 20,
                limit: 20,
            };

            const response = await api.getHistorySessions(params);
            const sessions = Array.isArray(response?.sessions) ? response.sessions : [];
            const hasMore = sessions.length === 20;

            historyTable.setData(sessions);

            historyTable.setPagination({
                page: currentPage,
                pageSize: 20,
                totalPages: hasMore ? currentPage + 1 : currentPage
            });

        } catch (error) {
            Toast.error(`加载历史会话失败: ${error.message}`);
        }
    },

    startAutoRefresh() {
        // 每 5 秒刷新活跃会话
        refreshInterval = setInterval(() => {
            if (currentTab === 'active') {
                this.loadActiveSessions();
            }
        }, 5000);
    },

    stopAutoRefresh() {
        if (refreshInterval) {
            clearInterval(refreshInterval);
            refreshInterval = null;
        }
    },

    escapeHtml(text) {
        const div = document.createElement('div');
        div.textContent = text || '';
        return div.innerHTML;
    }
};
