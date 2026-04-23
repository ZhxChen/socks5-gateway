/**
 * 通用 UI 组件库
 */

import { dom, formatBytes } from './utils.js';

export class DataTable {
    constructor(options) {
        this.columns = options.columns || [];
        this.data = Array.isArray(options.data) ? options.data : [];
        this.pagination = options.pagination || { pageSize: 20, page: 1 };
        this.onPageChange = options.onPageChange;
        this.onRowSelect = options.onRowSelect;
        this.actions = options.actions || [];
        this.actionsWidth = options.actionsWidth || '180px';
        this.selectable = options.selectable || false;
        this.selectedRows = new Set();
        this.sortable = options.sortable !== false;
        this.container = options.container;
    }

    setData(data) {
        this.data = Array.isArray(data) ? data : [];
        const validIds = new Set(this.getSelectableRowIds());
        this.selectedRows = new Set(
            Array.from(this.selectedRows).filter(rowId => validIds.has(rowId))
        );
        if (this.onRowSelect) {
            this.onRowSelect(Array.from(this.selectedRows));
        }
        this.render();
    }

    setPagination(pagination) {
        this.pagination = { ...this.pagination, ...pagination };
        this.render();
    }

    selectAll(selectAll) {
        if (selectAll) {
            this.data.forEach(row => {
                if (row.id) this.selectedRows.add(row.id);
            });
        } else {
            this.selectedRows.clear();
        }
        this.render();
        if (this.onRowSelect) {
            this.onRowSelect(Array.from(this.selectedRows));
        }
    }

    selectRow(rowId) {
        if (this.selectedRows.has(rowId)) {
            this.selectedRows.delete(rowId);
        } else {
            this.selectedRows.add(rowId);
        }
        this.render();
        if (this.onRowSelect) {
            this.onRowSelect(Array.from(this.selectedRows));
        }
    }

    getSelectedRows() {
        return Array.from(this.selectedRows);
    }

    clearSelection() {
        this.selectedRows.clear();
        this.render();
    }

    getSelectableRowIds() {
        return this.data
            .map(row => row?.id)
            .filter(rowId => rowId !== undefined && rowId !== null);
    }

    isAllCurrentRowsSelected() {
        const rowIds = this.getSelectableRowIds();
        return rowIds.length > 0 && rowIds.every(rowId => this.selectedRows.has(rowId));
    }

    getCurrentSelectedCount() {
        return this.getSelectableRowIds().filter(rowId => this.selectedRows.has(rowId)).length;
    }

    render() {
        const tableContainer = document.createElement('div');
        tableContainer.className = 'table-container';

        const table = document.createElement('table');
        table.className = 'table';

        const thead = document.createElement('thead');
        const headerRow = document.createElement('tr');

        if (this.selectable) {
            const th = document.createElement('th');
            th.style.width = '40px';
            const checkbox = document.createElement('input');
            checkbox.type = 'checkbox';
            checkbox.checked = this.isAllCurrentRowsSelected();
            checkbox.indeterminate = this.getCurrentSelectedCount() > 0 && !checkbox.checked;
            checkbox.onchange = () => this.selectAll(checkbox.checked);
            th.appendChild(checkbox);
            headerRow.appendChild(th);
        }

        this.columns.forEach(col => {
            const th = document.createElement('th');
            th.textContent = col.label;
            if (col.width) th.style.width = col.width;
            headerRow.appendChild(th);
        });

        if (this.actions.length > 0) {
            const th = document.createElement('th');
            th.textContent = '操作';
            th.style.width = this.actionsWidth;
            headerRow.appendChild(th);
        }

        thead.appendChild(headerRow);
        table.appendChild(thead);

        const tbody = document.createElement('tbody');

        if (this.data.length === 0) {
            const tr = document.createElement('tr');
            const td = document.createElement('td');
            td.colSpan = this.columns.length + (this.selectable ? 1 : 0) + (this.actions.length > 0 ? 1 : 0);
            td.style.textAlign = 'center';
            td.style.padding = '48px';
            td.textContent = '暂无数据';
            tr.appendChild(td);
            tbody.appendChild(tr);
        } else {
            this.data.forEach(row => {
                const tr = document.createElement('tr');

                if (this.selectable) {
                    const td = document.createElement('td');
                    const checkbox = document.createElement('input');
                    checkbox.type = 'checkbox';
                    checkbox.checked = this.selectedRows.has(row.id);
                    checkbox.onclick = () => this.selectRow(row.id);
                    td.appendChild(checkbox);
                    tr.appendChild(td);
                }

                this.columns.forEach(col => {
                    const td = document.createElement('td');
                    const value = col.render ? col.render(row) : row[col.key];
                    td.innerHTML = value !== undefined && value !== null ? value : '-';
                    tr.appendChild(td);
                });

                if (this.actions.length > 0) {
                    const td = document.createElement('td');
                    const actionsDiv = document.createElement('div');
                    actionsDiv.className = 'table-actions';

                    this.actions.forEach(action => {
                        const hidden = typeof action.hidden === 'function' ? action.hidden(row) : action.hidden;
                        if (hidden) return;

                        const btn = document.createElement('button');
                        const className = typeof action.className === 'function' ? action.className(row) : action.className;
                        const label = typeof action.label === 'function' ? action.label(row) : action.label;
                        const disabled = typeof action.disabled === 'function' ? action.disabled(row) : action.disabled;

                        btn.className = `btn btn-sm ${className || 'btn-ghost'}`;
                        btn.textContent = label;
                        btn.disabled = Boolean(disabled);
                        btn.onclick = () => action.handler(row);
                        actionsDiv.appendChild(btn);
                    });

                    td.appendChild(actionsDiv);
                    tr.appendChild(td);
                }

                tbody.appendChild(tr);
            });
        }

        table.appendChild(tbody);
        tableContainer.appendChild(table);

        if (this.pagination && this.pagination.totalPages > 1) {
            const paginationDiv = this.renderPagination();
            tableContainer.appendChild(paginationDiv);
        }

        this.container.innerHTML = '';
        this.container.appendChild(tableContainer);
    }

    renderPagination() {
        const div = document.createElement('div');
        div.className = 'pagination';

        const { page, totalPages } = this.pagination;

        const prevBtn = document.createElement('button');
        prevBtn.textContent = '‹';
        prevBtn.disabled = page <= 1;
        prevBtn.onclick = () => {
            if (this.onPageChange) this.onPageChange(page - 1);
        };
        div.appendChild(prevBtn);

        let startPage = Math.max(1, page - 2);
        let endPage = Math.min(totalPages, startPage + 4);

        if (endPage - startPage < 4) {
            startPage = Math.max(1, endPage - 4);
        }

        for (let i = startPage; i <= endPage; i++) {
            const btn = document.createElement('button');
            btn.textContent = i;
            btn.className = i === page ? 'active' : '';
            btn.onclick = () => {
                if (this.onPageChange) this.onPageChange(i);
            };
            div.appendChild(btn);
        }

        const nextBtn = document.createElement('button');
        nextBtn.textContent = '›';
        nextBtn.disabled = page >= totalPages;
        nextBtn.onclick = () => {
            if (this.onPageChange) this.onPageChange(page + 1);
        };
        div.appendChild(nextBtn);

        const info = document.createElement('span');
        info.className = 'pagination-info';
        info.textContent = `第 ${page} / ${totalPages} 页`;
        div.appendChild(info);

        return div;
    }
}

export class Modal {
    constructor(options) {
        this.title = options.title || '';
        this.content = options.content || '';
        this.footer = options.footer || null;
        this.danger = options.danger || false;
        this.onClose = options.onClose || null;
        this.container = document.getElementById('modal-content');
        this.overlay = document.getElementById('modal-overlay');
    }

    open() {
        this.render();
        dom.show(this.overlay);

        this.escHandler = e => {
            if (e.key === 'Escape') this.close();
        };
        document.addEventListener('keydown', this.escHandler);
    }

    close() {
        dom.hide(this.overlay);
        document.removeEventListener('keydown', this.escHandler);

        if (this.onClose) {
            this.onClose();
        }
    }

    render() {
        this.container.className = `modal ${this.danger ? 'modal-danger' : ''}`;

        this.container.innerHTML = `
            <div class="modal-header">
                <h2 class="modal-title">${this.title}</h2>
                <button class="modal-close">&times;</button>
            </div>
            <div class="modal-body">
                ${this.content}
            </div>
            ${this.footer ? `<div class="modal-footer">${this.footer}</div>` : ''}
        `;

        this.container.querySelector('.modal-close').onclick = () => this.close();

        this.overlay.onclick = e => {
            if (e.target === this.overlay) this.close();
        };
    }
}

export const Toast = {
    show(message, type, duration) {
        type = type || 'info';
        duration = duration || 3000;
        const container = document.getElementById('toast-container');

        const toast = document.createElement('div');
        toast.className = `toast ${type}`;

        const icons = {
            success: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path fill-rule="evenodd" d="M16.707 5.293a1 1 0 010 1.414l-8 8a1 1 0 01-1.414 0l-4-4a1 1 0 011.414-1.414L8 12.586l7.293-7.293a1 1 0 011.414 0z" clip-rule="evenodd"/></svg>',
            error: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path fill-rule="evenodd" d="M10 18a.8 8 0 100-16 8 8 0 000 16zM8.707 7.293a1 1 0 00-1.414 1.414L8.586 10l-1.293 1.293a1 1 0 101.414 1.414L10 11.414l1.293 1.293a1 1 0 001.414-1.414L11.414 10l1.293-1.293a1 1 0 00-1.414-1.414L10 8.586 8.707 7.293z" clip-rule="evenodd"/></svg>',
            warning: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path fill-rule="evenodd" d="M8.257 3.099c.765-1.36 2.722-1.36 3.486 0l5.58 9.92c.75 1.334-.213 2.98-1.742 2.98H4.42c-1.53 0-2.493-1.646-1.743-2.98l5.58-9.92zM11 13a1 1 0 11-2 0 1 1 0 012 0zm-1-8a1 1 0 00-1 1v3a1 1 0 002 0V6a1 1 0 00-1-1z" clip-rule="evenodd"/></svg>',
            info: '<svg width="20" height="20" viewBox="0 0 20 20" fill="currentColor"><path fill-rule="evenodd" d="M18 10a8 8 0 11-16 0 8 8 0 0116 0zm-7-4a1 1 0 11-2 0 1 1 0 012 0zM9 9a1 1 0 000 2v3a1 1 0 001 1h1a1 1 0 100-2v-3a1 1 0 00-1-1H9z" clip-rule="evenodd"/></svg>'
        };

        toast.innerHTML = `
            <div class="toast-icon">${icons[type]}</div>
            <div class="toast-message">${message}</div>
            <button class="toast-close">&times;</button>
        `;

        toast.querySelector('.toast-close').onclick = () => {
            toast.remove();
        };

        container.appendChild(toast);

        if (duration > 0) {
            setTimeout(() => toast.remove(), duration);
        }

        return toast;
    },

    success(message, duration) {
        return this.show(message, 'success', duration);
    },

    error(message, duration) {
        return this.show(message, 'error', duration);
    },

    warning(message, duration) {
        return this.show(message, 'warning', duration);
    },

    info(message, duration) {
        return this.show(message, 'info', duration);
    }
};

export function Confirm(options) {
    const { title, message, onConfirm, onCancel, danger } = options;
    const modal = new Modal({
        title: title || '确认操作',
        danger: danger || false,
        content: `<p>${message}</p>`,
        footer: `
            <button class="btn btn-ghost" id="confirm-cancel">取消</button>
            <button class="btn ${danger ? 'btn-danger' : 'btn-primary'}" id="confirm-ok">确认</button>
        `,
        onClose: onCancel
    });

    modal.open();

    modal.container.querySelector('#confirm-cancel').onclick = () => modal.close();
    modal.container.querySelector('#confirm-ok').onclick = () => {
        if (onConfirm) onConfirm();
        modal.close();
    };
}

export class LineChart {
    constructor(canvasId, options) {
        this.canvas = document.getElementById(canvasId);
        this.ctx = this.canvas.getContext('2d');
        this.options = {
            color: '#7aa7ff',
            lineWidth: 2,
            fillArea: true,
            showDots: true,
            ...options
        };
        this.data = [];
        this.theme = {
            grid: 'rgba(122, 147, 181, 0.22)',
            label: '#8a99ad'
        };
    }

    setData(data) {
        this.data = data;
        this.render();
    }

    updateTheme() {
        const styles = getComputedStyle(document.documentElement);
        this.theme = {
            grid: styles.getPropertyValue('--chart-grid').trim() || 'rgba(122, 147, 181, 0.22)',
            label: styles.getPropertyValue('--chart-label').trim() || '#8a99ad'
        };
    }

    render() {
        const { width, height } = this.canvas.getBoundingClientRect();
        this.updateTheme();

        this.canvas.width = width * window.devicePixelRatio;
        this.canvas.height = height * window.devicePixelRatio;
        this.ctx.setTransform(1, 0, 0, 1, 0, 0);
        this.ctx.scale(window.devicePixelRatio, window.devicePixelRatio);

        this.ctx.clearRect(0, 0, width, height);

        if (this.data.length < 2) {
            this.drawEmptyState();
            return;
        }

        const padding = { top: 20, right: 20, bottom: 30, left: 50 };
        const chartWidth = width - padding.left - padding.right;
        const chartHeight = height - padding.top - padding.bottom;

        const maxValue = Math.max(...this.data.map(d => d.value)) * 1.1;

        this.drawGrid(padding, chartWidth, chartHeight, maxValue);
        this.drawLine(padding, chartWidth, chartHeight, maxValue);
        this.drawLabels(padding, chartWidth, chartHeight, maxValue);
    }

    drawGrid(padding, chartWidth, chartHeight) {
        const { ctx } = this;

        ctx.strokeStyle = this.theme.grid;
        ctx.lineWidth = 1;

        const rows = 5;
        for (let i = 0; i <= rows; i++) {
            const y = padding.top + (chartHeight / rows) * i;
            ctx.beginPath();
            ctx.moveTo(padding.left, y);
            ctx.lineTo(padding.left + chartWidth, y);
            ctx.stroke();
        }
    }

    drawLine(padding, chartWidth, chartHeight, maxValue) {
        const { ctx } = this;
        const { color, lineWidth, fillArea, showDots } = this.options;

        if (this.data.length === 0) return;

        const stepX = chartWidth / (this.data.length - 1);

        const getX = index => padding.left + stepX * index;
        const getY = value => padding.top + chartHeight - (value / maxValue) * chartHeight;

        if (fillArea) {
            ctx.beginPath();
            ctx.moveTo(getX(0), padding.top + chartHeight);
            this.data.forEach((d, i) => {
                ctx.lineTo(getX(i), getY(d.value));
            });
            ctx.lineTo(getX(this.data.length - 1), padding.top + chartHeight);
            ctx.closePath();

            const gradient = ctx.createLinearGradient(0, padding.top, 0, padding.top + chartHeight);
            gradient.addColorStop(0, color + '40');
            gradient.addColorStop(1, color + '00');
            ctx.fillStyle = gradient;
            ctx.fill();
        }

        ctx.beginPath();
        ctx.strokeStyle = color;
        ctx.lineWidth = lineWidth;
        ctx.lineCap = 'round';
        ctx.lineJoin = 'round';

        this.data.forEach((d, i) => {
            if (i === 0) {
                ctx.moveTo(getX(i), getY(d.value));
            } else {
                ctx.lineTo(getX(i), getY(d.value));
            }
        });

        ctx.stroke();

        if (showDots) {
            ctx.fillStyle = color;
            this.data.forEach((d, i) => {
                ctx.beginPath();
                ctx.arc(getX(i), getY(d.value), 4, 0, Math.PI * 2);
                ctx.fill();
            });
        }
    }

    drawLabels(padding, chartWidth, chartHeight, maxValue) {
        const { ctx } = this;

        ctx.fillStyle = this.theme.label;
        ctx.font = '10px "IBM Plex Mono", monospace';
        ctx.textAlign = 'right';

        const rows = 5;
        for (let i = 0; i <= rows; i++) {
            const value = (maxValue / rows) * (rows - i);
            const y = padding.top + (chartHeight / rows) * i;
            const formatted = formatBytes(value);
            ctx.fillText(formatted, padding.left - 8, y + 4);
        }

        ctx.textAlign = 'center';
        const stepX = chartWidth / (this.data.length - 1);
        const labelStep = Math.ceil(this.data.length / 6);

        this.data.forEach((d, i) => {
            if (i % labelStep === 0) {
                const x = padding.left + stepX * i;
                ctx.fillText(d.label, x, padding.top + chartHeight + 16);
            }
        });
    }

    drawEmptyState() {
        const { ctx, canvas } = this;
        const width = canvas.width / window.devicePixelRatio;
        const height = canvas.height / window.devicePixelRatio;

        ctx.fillStyle = this.theme.label;
        ctx.font = '10px "IBM Plex Mono", monospace';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText('暂无数据', width / 2, height / 2);
    }
}
