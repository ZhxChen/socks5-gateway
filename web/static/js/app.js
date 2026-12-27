/**
 * SOCKS5 Gateway 管理后台 - 主应用
 */

import { api } from './api.js';
import { dom } from './utils.js';
import { Toast, Confirm } from './components.js';
import dashboard from './pages/dashboard.js';
import users from './pages/users.js';
import sessions from './pages/sessions.js';
import traffic from './pages/traffic.js';
import audit from './pages/audit.js';

// 页面注册表
const pages = {
    'dashboard': dashboard,
    'users': users,
    'sessions': sessions,
    'traffic': traffic,
    'audit': audit
};

// 当前页面
let currentPage = null;
let pageContainer = null;
let loginFormBound = false;

function showAppShell(stats) {
    const version = document.getElementById('server-version');
    if (version && stats?.version) {
        version.textContent = `服务端 ${stats.version}`;
        version.title = stats.commit || '';
        version.hidden = false;
    }
    dom.hide(document.getElementById('login-page'));
    dom.show(document.getElementById('app'));
}

function hasValidSession() {
    return Boolean(localStorage.getItem('admin_token'));
}

function destroyCurrentPage() {
    if (currentPage && currentPage.destroy) {
        currentPage.destroy();
    }
    currentPage = null;
}

function bindLoginForm() {
    if (loginFormBound) {
        return;
    }

    const loginForm = document.getElementById('login-form');
    loginForm.addEventListener('submit', async (e) => {
        e.preventDefault();

        const token = document.getElementById('login-token').value.trim();

        if (!token) {
            showLoginError('请输入管理 Token');
            return;
        }

        // 显示加载状态
        setLoginLoading(true);

        try {
            // 验证 Token
            api.setToken(token);
            const stats = await api.getStats();

            // 登录成功
            setLoginLoading(false);
            showAppShell(stats);
            window.location.hash = '#/dashboard';

        } catch (error) {
            setLoginLoading(false);
            api.clearToken();
            showLoginError(`认证失败: ${error.message}`);
        }
    });

    loginFormBound = true;
}

// 应用初始化
function initApp() {
    // 检查认证状态
    const token = localStorage.getItem('admin_token');

    if (!token) {
        showLoginPage();
    } else {
        // 验证 Token 有效性
        validateToken(token);
    }

    // 绑定 hash 变化事件
    window.addEventListener('hashchange', handleHashChange);

    // 初始化页面容器
    pageContainer = document.getElementById('page-container');

    // 绑定退出登录
    document.getElementById('logout-btn').addEventListener('click', handleLogout);

    // 移动端侧边栏开关
    const mobileMenuBtn = document.getElementById('mobile-menu-btn');
    const sidebar = document.getElementById('sidebar');
    const backdrop = document.getElementById('sidebar-backdrop');

    if (mobileMenuBtn && sidebar && backdrop) {
        mobileMenuBtn.addEventListener('click', () => {
            sidebar.classList.toggle('open');
            backdrop.classList.toggle('hidden');
        });
        backdrop.addEventListener('click', () => {
            sidebar.classList.remove('open');
            backdrop.classList.add('hidden');
        });
    }
}

// 验证 Token
async function validateToken(token) {
    try {
        api.setToken(token);
        showAppShell(await api.getStats());
        handleHashChange();
    } catch (error) {
        // Token 无效
        localStorage.removeItem('admin_token');
        api.clearToken();
        showLoginPage();
        Toast.error('认证已失效，请重新登录');
    }
}

// 显示登录页
function showLoginPage() {
    destroyCurrentPage();
    dom.show(document.getElementById('login-page'));
    dom.hide(document.getElementById('app'));
    updateSidebarHighlight('');

    const sidebar = document.getElementById('sidebar');
    const backdrop = document.getElementById('sidebar-backdrop');
    if (sidebar) {
        sidebar.classList.remove('open');
    }
    if (backdrop) {
        backdrop.classList.add('hidden');
    }

    const loginError = document.getElementById('login-error');
    loginError.textContent = '';
    dom.hide(loginError);
    setLoginLoading(false);
    bindLoginForm();
}

// 显示登录错误
function showLoginError(message) {
    const errorEl = document.getElementById('login-error');
    errorEl.textContent = message;
    dom.show(errorEl);
}

// 设置登录加载状态
function setLoginLoading(loading) {
    const btn = document.getElementById('login-btn');
    const btnText = btn.querySelector('.btn-text');
    const btnLoading = btn.querySelector('.btn-loading');

    if (loading) {
        dom.hide(btnText);
        dom.show(btnLoading);
        btn.disabled = true;
    } else {
        dom.show(btnText);
        dom.hide(btnLoading);
        btn.disabled = false;
    }
}

// 处理 Hash 变化
function handleHashChange() {
    const authenticated = hasValidSession();
    const hash = window.location.hash || (authenticated ? '#/dashboard' : '#/login');

    if (!authenticated) {
        if (hash !== '#/login') {
            window.location.hash = '#/login';
            return;
        }
        showLoginPage();
        return;
    }

    if (hash === '#/login') {
        window.location.hash = '#/dashboard';
        return;
    }

    // 解析路由
    let pageName = 'dashboard';

    if (hash.startsWith('#/')) {
        pageName = hash.slice(2);
    }

    // 检查页面是否存在
    if (!pages[pageName]) {
        pageName = 'dashboard';
        window.location.hash = '#/dashboard';
        return;
    }

    // 切换页面
    switchPage(pageName);
}

// 切换页面
async function switchPage(pageName) {
    // 清理当前页面
    destroyCurrentPage();

    // 更新侧边栏高亮
    updateSidebarHighlight(pageName);

    // 初始化新页面
    const page = pages[pageName];
    currentPage = page;

    try {
        // 执行页面初始化
        if (page.init) {
            await page.init();
        }
    } catch (error) {
        console.error(`页面 ${pageName} 初始化失败:`, error);
        Toast.error(`页面加载失败: ${error.message}`);
    }
}

// 更新侧边栏高亮
function updateSidebarHighlight(pageName) {
    const navItems = document.querySelectorAll('.nav-item');

    navItems.forEach(item => {
        if (item.dataset.page === pageName) {
            dom.addClass(item, 'active');
        } else {
            dom.removeClass(item, 'active');
        }
    });
}

// 处理退出登录
function handleLogout() {
    Confirm({
        title: '退出登录',
        message: '确定要退出登录吗？',
        onConfirm: () => {
            localStorage.removeItem('admin_token');
            api.clearToken();
            window.location.hash = '#/login';
            showLoginPage();
        }
    });
}

// DOM 加载完成后初始化
if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', initApp);
} else {
    initApp();
}
