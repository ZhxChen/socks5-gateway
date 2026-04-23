/**
 * 工具函数库
 */

export function formatBytes(bytes) {
    if (bytes === 0 || bytes === null || bytes === undefined) return '0 B';
    const k = 1024;
    const sizes = ['B', 'KB', 'MB', 'GB', 'TB'];
    const i = Math.floor(Math.log(bytes) / Math.log(k));
    return parseFloat((bytes / Math.pow(k, i)).toFixed(2)) + ' ' + sizes[i];
}

export function parseTimestamp(value) {
    if (value === null || value === undefined || value === '') return null;

    if (value instanceof Date) {
        return Number.isNaN(value.getTime()) ? null : value;
    }

    if (typeof value === 'number') {
        const ms = value > 1e12 ? value : value * 1000;
        const date = new Date(ms);
        return Number.isNaN(date.getTime()) ? null : date;
    }

    if (typeof value === 'string') {
        const trimmed = value.trim();
        if (!trimmed) return null;

        if (/^\d+$/.test(trimmed)) {
            return parseTimestamp(Number(trimmed));
        }

        const date = new Date(trimmed);
        return Number.isNaN(date.getTime()) ? null : date;
    }

    return null;
}

export function formatSpeed(bytesPerSecond) {
    if (bytesPerSecond === 0 || bytesPerSecond === null || bytesPerSecond === undefined) return '0 B/s';
    return formatBytes(bytesPerSecond) + '/s';
}

export function formatTime(timestamp) {
    const date = parseTimestamp(timestamp);
    if (!date) return '-';
    return date.toLocaleString('zh-CN', {
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit'
    });
}

export function formatRelativeTime(timestamp) {
    const date = parseTimestamp(timestamp);
    if (!date) return '-';
    const now = Date.now();
    const diff = now - date.getTime();
    const seconds = Math.floor(diff / 1000);
    const minutes = Math.floor(seconds / 60);
    const hours = Math.floor(minutes / 60);
    const days = Math.floor(hours / 24);

    if (seconds < 60) return '刚刚';
    if (minutes < 60) return `${minutes} 分钟前`;
    if (hours < 24) return `${hours} 小时前`;
    if (days < 7) return `${days} 天前`;
    return formatTime(timestamp);
}

export function formatDuration(startTime, endTime) {
    const start = parseTimestamp(startTime);
    if (!start) return '-';

    const end = parseTimestamp(endTime) || new Date();
    const diff = Math.floor((end - start) / 1000);
    if (diff < 0) return '-';

    const hours = Math.floor(diff / 3600);
    const minutes = Math.floor((diff % 3600) / 60);
    const seconds = diff % 60;

    if (hours > 0) {
        return `${hours}:${String(minutes).padStart(2, '0')}:${String(seconds).padStart(2, '0')}`;
    }
    return `${minutes}:${String(seconds).padStart(2, '0')}`;
}

export function debounce(func, wait) {
    let timeout;
    return function executedFunction(...args) {
        const later = () => {
            clearTimeout(timeout);
            func(...args);
        };
        clearTimeout(timeout);
        timeout = setTimeout(later, wait);
    };
}

export const dom = {
    $(selector) {
        return document.querySelector(selector);
    },

    $$(selector) {
        return document.querySelectorAll(selector);
    },

    show(el) {
        if (el) el.classList.remove('hidden');
    },

    hide(el) {
        if (el) el.classList.add('hidden');
    },

    addClass(el, className) {
        if (el) el.classList.add(className);
    },

    removeClass(el, className) {
        if (el) el.classList.remove(className);
    },

    toggleClass(el, className, condition) {
        if (!el) return;
        if (condition === undefined) {
            el.classList.toggle(className);
        } else if (condition) {
            el.classList.add(className);
        } else {
            el.classList.remove(className);
        }
    }
};

export const dateUtils = {
    today() {
        const date = new Date();
        return this.formatDate(date);
    },

    formatDate(date) {
        const year = date.getFullYear();
        const month = String(date.getMonth() + 1).padStart(2, '0');
        const day = String(date.getDate()).padStart(2, '0');
        return `${year}-${month}-${day}`;
    },

    getRange(days) {
        const end = new Date();
        const start = new Date();
        start.setDate(start.getDate() - days);
        return {
            start: this.formatDate(start),
            end: this.formatDate(end)
        };
    },

    getPastDates(days) {
        return Array.from({ length: days }, (_, index) => {
            const date = new Date();
            date.setDate(date.getDate() - (days - index - 1));
            return this.formatDate(date);
        });
    }
};
