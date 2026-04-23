/**
 * 仪表盘页面
 */

import { api } from '../api.js';
import { formatBytes, formatSpeed, formatRelativeTime, dateUtils } from '../utils.js';
import { Toast, LineChart } from '../components.js';

let refreshInterval = null;
let trafficChart = null;
let usersTotal = 0;
let todayTrafficTotal = 0;

export default {
    name: 'dashboard',
    title: '仪表盘',

    init() {
        trafficChart = null;
        usersTotal = 0;
        todayTrafficTotal = 0;
        this.render();
        this.loadData();
        this.startAutoRefresh();
    },

    destroy() {
        this.stopAutoRefresh();
        trafficChart = null;
    },

    render() {
        const container = document.getElementById('page-container');
        container.innerHTML = `
            <div class="page-header">
                <div class="page-title">
                    <h1>仪表盘</h1>
                </div>
            </div>

            <div class="stats-grid" id="stats-grid">
                <div class="loading">加载中...</div>
            </div>

            <div class="card mb-4">
                <div class="card-header">
                    <h3 class="card-title">在线用户实时流量</h3>
                </div>
                <div class="table-container">
                    <table class="table">
                        <thead>
                            <tr>
                                <th>用户名</th>
                                <th>下行速率</th>
                                <th>上行速率</th>
                                <th>总流量</th>
                            </tr>
                        </thead>
                        <tbody id="realtime-users">
                            <tr><td colspan="4" class="text-center">加载中...</td></tr>
                        </tbody>
                    </table>
                </div>
            </div>

            <div class="dashboard-grid">
                <div class="chart-container">
                    <div class="card-header">
                        <h3 class="card-title">流量趋势</h3>
                    </div>
                    <canvas id="traffic-chart" class="chart-canvas"></canvas>
                </div>

                <div class="card">
                    <div class="card-header">
                        <h3 class="card-title">最近审计事件</h3>
                    </div>
                    <div id="audit-timeline">
                        <div class="loading">加载中...</div>
                    </div>
                </div>
            </div>
        `;
    },

    async loadData() {
        try {
            const [stats, realtime, auditLogs, usersPage, dailyTraffic] = await Promise.all([
                api.getStats(),
                api.getRealtimeTraffic(),
                api.getAuditLogs({ limit: 10 }),
                api.getUsers({ page: 1, page_size: 1 }),
                api.getDailyTraffic(dateUtils.today())
            ]);

            this.renderStats(stats, usersPage, dailyTraffic);
            this.renderRealtimeTraffic(realtime);
            this.renderAuditLogs(auditLogs);
            this.loadTrafficChart();
        } catch (error) {
            Toast.error(`加载数据失败: ${error.message}`);
        }
    },

    renderStats(stats, usersPage, dailyTraffic) {
        const grid = document.getElementById('stats-grid');
        if (!grid) return;

        if (typeof usersPage?.total === 'number') {
            usersTotal = usersPage.total;
        }
        if (Array.isArray(dailyTraffic?.traffic)) {
            todayTrafficTotal = dailyTraffic.traffic.reduce((sum, item) => sum + (item.total_bytes || 0), 0);
        }

        const statsData = [
            { label: '在线用户数', value: stats.online_users || 0, suffix: '' },
            { label: '活跃会话数', value: stats.total_sessions || 0, suffix: '' },
            { label: '今日流量', value: todayTrafficTotal, format: 'bytes' },
            { label: '总用户数', value: usersTotal, suffix: '' }
        ];

        grid.innerHTML = statsData.map(stat => {
            const value = stat.format === 'bytes'
                ? formatBytes(stat.value)
                : `${stat.value}${stat.suffix}`;

            return `
                <div class="stat-card">
                    <div class="stat-label">${stat.label}</div>
                    <div class="stat-value">${value}</div>
                </div>
            `;
        }).join('');
    },

    renderRealtimeTraffic(realtime) {
        const tbody = document.getElementById('realtime-users');
        if (!tbody) return;

        const users = Array.isArray(realtime?.users) ? realtime.users : [];

        if (users.length === 0) {
            tbody.innerHTML = '<tr><td colspan="4" class="text-center text-muted">暂无在线用户</td></tr>';
            return;
        }

        tbody.innerHTML = users.map(user => `
            <tr>
                <td>${this.escapeHtml(user.username || `#${user.user_id || '-'}`)}</td>
                <td class="text-success">${formatSpeed(user.inbound_rate)}</td>
                <td class="text-info">${formatSpeed(user.outbound_rate)}</td>
                <td>${formatBytes(user.total_bytes ?? ((user.inbound_bytes || 0) + (user.outbound_bytes || 0)))}</td>
            </tr>
        `).join('');
    },

    async loadTrafficChart() {
        try {
            const dates = dateUtils.getPastDates(7);
            const responses = await Promise.all(
                dates.map(date => api.getDailyTraffic(date))
            );

            const chartData = responses.map((response, index) => ({
                label: dates[index].slice(5),
                value: (response?.traffic || []).reduce((sum, item) => sum + (item.total_bytes || 0), 0)
            }));

            const canvas = document.getElementById('traffic-chart');
            if (canvas && !trafficChart) {
                trafficChart = new LineChart(canvas.id, {
                    color: '#5db8a0',
                    lineWidth: 2,
                    fillArea: true,
                    showDots: true
                });
            }

            if (trafficChart) {
                trafficChart.setData(chartData);
            }
        } catch (error) {
            console.error('加载流量图表失败:', error);
        }
    },

    renderAuditLogs(auditLogs) {
        const container = document.getElementById('audit-timeline');
        if (!container) return;

        const logs = Array.isArray(auditLogs?.logs) ? auditLogs.logs : [];

        if (logs.length === 0) {
            container.innerHTML = '<div class="empty-state">暂无审计事件</div>';
            return;
        }

        container.innerHTML = `
            <div style="display: flex; flex-direction: column; gap: 4px; padding: 4px 0;">
                ${logs.map(log => `
                    <div class="audit-timeline-item">
                        <div class="audit-timeline-dot" style="background: ${this.getAuditColor(log.action)};
                             box-shadow: 0 0 6px ${this.getAuditColor(log.action)};"></div>
                        <div class="audit-timeline-action">${this.escapeHtml(log.action)}</div>
                        <div class="audit-timeline-meta">
                            ${this.escapeHtml(log.actor)} · ${formatRelativeTime(log.created_at)}
                        </div>
                    </div>
                `).join('')}
            </div>
        `;
    },

    getAuditColor(action) {
        const colors = {
            'create':              '#5db8a0',
            'update':              '#7aa7ff',
            'delete':              '#ff9f82',
            'enable':              '#5db8a0',
            'disable':             '#d79d48',
            'login':               '#7aa7ff',
            'login_failed':        '#ff9f82',
            'user_create':         '#5db8a0',
            'user_update':         '#7aa7ff',
            'proxy_auth_success':  '#5db8a0',
            'proxy_auth_failed':   '#ff9f82'
        };
        return colors[action] || '#a6b5c6';
    },

    startAutoRefresh() {
        refreshInterval = setInterval(() => {
            this.refreshRealtimeData();
        }, 5000);
    },

    stopAutoRefresh() {
        if (refreshInterval) {
            clearInterval(refreshInterval);
            refreshInterval = null;
        }
    },

    async refreshRealtimeData() {
        try {
            const [stats, realtime] = await Promise.all([
                api.getStats(),
                api.getRealtimeTraffic()
            ]);

            this.renderStats(stats);
            this.renderRealtimeTraffic(realtime);
        } catch (error) {
            console.error('刷新实时数据失败:', error);
        }
    },

    escapeHtml(text) {
        const div = document.createElement('div');
        div.textContent = text || '';
        return div.innerHTML;
    }
};
