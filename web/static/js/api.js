/**
 * API 客户端封装
 */

export class ApiClient {
    constructor() {
        this.baseURL = '/api/v1';
        this.token = null;
    }

    getToken() {
        if (!this.token) {
            this.token = localStorage.getItem('admin_token');
        }
        return this.token;
    }

    setToken(token) {
        this.token = token;
        if (token) {
            localStorage.setItem('admin_token', token);
        } else {
            localStorage.removeItem('admin_token');
        }
    }

    clearToken() {
        this.token = null;
        localStorage.removeItem('admin_token');
    }

    async request(path, options = {}) {
        const url = `${this.baseURL}${path}`;
        const headers = {
            'Content-Type': 'application/json',
            ...options.headers
        };

        const token = this.getToken();
        if (token) {
            headers.Authorization = `Bearer ${token}`;
        }

        const config = { ...options, headers };

        try {
            const response = await fetch(url, config);

            if (response.status === 401) {
                this.clearToken();
                window.location.hash = '#/login';
                throw new Error('认证失败，请重新登录');
            }

            const text = await response.text();
            let data;

            try {
                data = text ? JSON.parse(text) : null;
            } catch {
                if (!response.ok) {
                    throw new Error(text || `HTTP ${response.status}`);
                }
                return null;
            }

            if (!response.ok) {
                const message = data?.error?.message || data?.message || `HTTP ${response.status}`;
                throw new Error(message);
            }

            return data?.data ?? data;
        } catch (error) {
            if (error.name === 'AbortError') {
                throw new Error('请求已取消');
            }
            throw error;
        }
    }

    async get(path, params) {
        const queryString = new URLSearchParams(
            Object.entries(params || {})
                .filter(([_, value]) => value !== null && value !== undefined && value !== '')
        ).toString();

        const url = queryString ? `${path}?${queryString}` : path;
        return this.request(url, { method: 'GET' });
    }

    async post(path, body) {
        return this.request(path, {
            method: 'POST',
            body: body === undefined ? undefined : JSON.stringify(body)
        });
    }

    async patch(path, body) {
        return this.request(path, {
            method: 'PATCH',
            body: JSON.stringify(body)
        });
    }

    async delete(path) {
        return this.request(path, { method: 'DELETE' });
    }

    getUsers(params) {
        if (!params) {
            return this.get('/users');
        }

        const nextParams = { ...params };
        if (nextParams.search !== undefined && nextParams.keyword === undefined) {
            nextParams.keyword = nextParams.search;
            delete nextParams.search;
        }

        return this.get('/users', nextParams);
    }
    getUser(userId) { return this.get(`/users/${userId}`); }
    createUser(data) { return this.post('/users', data); }
    updateUser(userId, data) { return this.patch(`/users/${userId}`, data); }
    deleteUser(userId) { return this.delete(`/users/${userId}`); }
    enableUser(userId) { return this.post(`/users/${userId}/enable`); }
    disableUser(userId) { return this.post(`/users/${userId}/disable`); }

    batchImportUsers(csv) { return this.post('/batch/users/import', { csv }); }
    batchEnableUsers(userIds) { return this.post('/batch/users/enable', { user_ids: userIds }); }
    batchDisableUsers(userIds) { return this.post('/batch/users/disable', { user_ids: userIds }); }
    batchDeleteUsers(userIds) { return this.post('/batch/users/delete', { user_ids: userIds }); }

    getSessions() { return this.get('/sessions'); }
    getHistorySessions(params) { return this.get('/sessions/history', params); }
    kickSessionUser(userId) { return this.post('/sessions/kick', { user_id: userId }); }
    getOnlineUsers() { return this.get('/online-users'); }

    getTraffic(params) { return this.get('/traffic', params); }
    getRealtimeTraffic() { return this.get('/traffic/realtime'); }
    getDailyTraffic(date) { return this.get('/traffic/daily', { date }); }
    getTrafficByPeriod(params) { return this.get('/traffic/period', params); }

    getStats() { return this.get('/stats'); }

    getAuditLogs(params) { return this.get('/audit-logs', params); }
}

export const api = new ApiClient();
