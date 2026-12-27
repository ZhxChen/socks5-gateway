/**
 * 流量统计页面
 */

import { api } from '../api.js';
import { formatBytes, formatSpeed, dateUtils, dom } from '../utils.js';
import { DataTable, LineChart, Toast } from '../components.js';

let realtimeTable = null;
let dailyTable = null;
let currentTab = 'realtime';
// 五秒窗口可能产生小于 1 B/s 的读数，保留小数和字节单位。
const displayRate = rate => rate > 0 && rate < 1 ? `${rate.toFixed(1)} B/s` : formatSpeed(rate);

let refreshInterval = null;
let trafficChart = null;

export default {
    name: 'traffic',
    title: '流量统计',

    init() {
        currentTab = 'realtime';
        trafficChart = null;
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
        const today = dateUtils.today();

        container.innerHTML = `
            <div class="page-header">
                <div class="page-title">
                    <h1>流量统计</h1>
                </div>
            </div>

            <div class="tabs">
                <button class="tab active" data-tab="realtime" id="tab-realtime">实时流量</button>
                <button class="tab" data-tab="daily" id="tab-daily">日流量汇总</button>
                <button class="tab" data-tab="trend" id="tab-trend">流量趋势</button>
            </div>

            <div id="realtime-container"></div>

            <div id="daily-container" class="hidden">
                <div class="filter-bar mb-2">
                    <div class="form-group">
                        <label>日期</label>
                        <input type="date" id="date-picker" value="${today}">
                    </div>
                    <div class="form-group">
                        <button class="btn btn-primary" id="load-daily">加载</button>
                    </div>
                </div>
                <div id="daily-table"></div>
            </div>

            <div id="trend-container" class="hidden">
                <div class="filter-bar mb-2">
                    <div class="form-group">
                        <label>时间范围</label>
                        <select id="period-select">
                            <option value="7">最近 7 天</option>
                            <option value="30">最近 30 天</option>
                        </select>
                    </div>
                    <div class="form-group">
                        <button class="btn btn-primary" id="load-trend">加载</button>
                    </div>
                </div>
                <div class="chart-container">
                    <canvas id="traffic-trend-chart" class="chart-canvas"></canvas>
                </div>
                <div id="trend-table"></div>
            </div>
        `;
    },

    initTables() {
        const realtimeContainer = document.getElementById('realtime-container');

        realtimeTable = new DataTable({
            container: realtimeContainer,
            columns: [
                {
                    key: 'username',
                    label: '用户名',
                    render: row => this.escapeHtml(row.username || `#${row.user_id || '-'}`)
                },
                {
                    key: 'note',
                    label: '备注',
                    render: row => `<span style="color:var(--text-secondary);">${this.escapeHtml(row.note || '')}</span>`
                },
                {
                    key: 'active_conns',
                    label: '活跃连接'
                },
                {
                    key: 'inbound_rate',
                    label: '下行速率',
                    render: row => displayRate(row.inbound_rate)
                },
                {
                    key: 'outbound_rate',
                    label: '上行速率',
                    render: row => displayRate(row.outbound_rate)
                },
                {
                    key: 'today_download_bytes',
                    label: '今日下行',
                    render: row => formatBytes(row.today_download_bytes)
                },
                {
                    key: 'today_upload_bytes',
                    label: '今日上行',
                    render: row => formatBytes(row.today_upload_bytes)
                },
                {
                    key: 'today_total_bytes',
                    label: '今日总流量',
                    render: row => formatBytes(row.today_total_bytes)
                },
                {
                    key: 'limits', label: '生效限制',
                    render: row => this.escapeHtml(row.limits?.join(' · ') || '不限')
                }
            ]
        });

        const dailyContainer = document.getElementById('daily-table');

        dailyTable = new DataTable({
            container: dailyContainer,
            pagination: { pageSize: 50, page: 1 },
            columns: [
                { key: 'date', label: '日期', width: '120px' },
                {
                    key: 'username',
                    label: '用户名',
                    width: '150px',
                    render: row => this.escapeHtml(row.username || `#${row.user_id || '-'}`)
                },
                {
                    key: 'note',
                    label: '备注',
                    width: '150px',
                    render: row => `<span style="color:var(--text-secondary);">${this.escapeHtml(row.note || '')}</span>`
                },
                {
                    key: 'download_bytes',
                    label: '下行流量',
                    render: row => formatBytes(row.download_bytes)
                },
                {
                    key: 'upload_bytes',
                    label: '上行流量',
                    render: row => formatBytes(row.upload_bytes)
                },
                {
                    key: 'total_bytes',
                    label: '总流量',
                    render: row => formatBytes(row.total_bytes)
                }
            ],
            onPageChange: page => {
                this.loadDailyTraffic(page);
            }
        });
    },

    bindEvents() {
        document.getElementById('tab-realtime').addEventListener('click', () => {
            this.switchTab('realtime');
        });

        document.getElementById('tab-daily').addEventListener('click', () => {
            this.switchTab('daily');
        });

        document.getElementById('tab-trend').addEventListener('click', () => {
            this.switchTab('trend');
        });

        document.getElementById('load-daily').addEventListener('click', () => {
            this.loadDailyTraffic(1);
        });

        document.getElementById('load-trend').addEventListener('click', () => {
            this.loadTrafficTrend();
        });
    },

    switchTab(tab) {
        currentTab = tab;

        document.getElementById('tab-realtime').classList.toggle('active', tab === 'realtime');
        document.getElementById('tab-daily').classList.toggle('active', tab === 'daily');
        document.getElementById('tab-trend').classList.toggle('active', tab === 'trend');

        dom.toggleClass(document.getElementById('realtime-container'), 'hidden', tab !== 'realtime');
        dom.toggleClass(document.getElementById('daily-container'), 'hidden', tab !== 'daily');
        dom.toggleClass(document.getElementById('trend-container'), 'hidden', tab !== 'trend');

        this.loadData();
    },

    async loadData() {
        if (currentTab === 'realtime') {
            await this.loadRealtimeTraffic();
        } else if (currentTab === 'daily') {
            await this.loadDailyTraffic(1);
        } else if (currentTab === 'trend') {
            await this.loadTrafficTrend();
        }
    },

    async loadRealtimeTraffic() {
        try {
            const realtime = await api.getRealtimeTraffic();
            realtimeTable.setData(Array.isArray(realtime?.users) ? realtime.users : []);
        } catch (error) {
            Toast.error(`加载实时流量失败: ${error.message}`);
        }
    },

    async loadDailyTraffic(page = 1) {
        const date = document.getElementById('date-picker').value;

        try {
            const response = await api.getDailyTraffic(date);

            const data = Array.isArray(response?.traffic) ? response.traffic : [];
            dailyTable.setData(data);
            dailyTable.setPagination({
                page: page,
                pageSize: 50,
                totalPages: Math.max(1, Math.ceil((response.count || 0) / 50))
            });
        } catch (error) {
            Toast.error(`加载日流量失败: ${error.message}`);
        }
    },

    async loadTrafficTrend() {
        const days = parseInt(document.getElementById('period-select').value, 10);

        try {
            const dates = dateUtils.getPastDates(days);
            const responses = await Promise.all(
                dates.map(date => api.getDailyTraffic(date))
            );
            const data = responses.map((response, index) => {
                const traffic = Array.isArray(response?.traffic) ? response.traffic : [];
                return {
                    date: dates[index],
                    download_bytes: traffic.reduce((sum, item) => sum + (item.download_bytes || 0), 0),
                    upload_bytes: traffic.reduce((sum, item) => sum + (item.upload_bytes || 0), 0),
                    total_bytes: traffic.reduce((sum, item) => sum + (item.total_bytes || 0), 0)
                };
            });

            this.renderTrafficChart(data);
            this.renderTrendTable(data);
        } catch (error) {
            Toast.error(`加载流量趋势失败: ${error.message}`);
        }
    },

    renderTrafficChart(data) {
        const canvas = document.getElementById('traffic-trend-chart');

        if (!canvas) return;

        if (!trafficChart) {
            trafficChart = new LineChart(canvas.id, {
                color: '#7aa7ff',
                lineWidth: 2,
                fillArea: true,
                showDots: true
            });
        }

        const chartData = data.map(d => ({
            label: d.date.slice(5),
            value: d.total_bytes
        }));

        trafficChart.setData(chartData);
    },

    renderTrendTable(data) {
        const container = document.getElementById('trend-table');

        if (data.length === 0) {
            container.innerHTML = '<div class="empty-state">暂无流量数据</div>';
            return;
        }

        const html = `
            <div class="card">
                <table class="table">
                    <thead>
                        <tr>
                            <th>日期</th>
                            <th>下行流量</th>
                            <th>上行流量</th>
                            <th>总流量</th>
                        </tr>
                    </thead>
                    <tbody>
                        ${data.map(d => `
                            <tr>
                                <td>${d.date}</td>
                                <td>${formatBytes(d.download_bytes)}</td>
                                <td>${formatBytes(d.upload_bytes)}</td>
                                <td>${formatBytes(d.total_bytes)}</td>
                            </tr>
                        `).join('')}
                    </tbody>
                </table>
            </div>
        `;

        container.innerHTML = html;
    },

    startAutoRefresh() {
        refreshInterval = setInterval(() => {
            if (currentTab === 'realtime') {
                this.loadRealtimeTraffic();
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
