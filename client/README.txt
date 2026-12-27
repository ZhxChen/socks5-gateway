SOCKS5 Gateway · Windows 10/11 x64

完整解压到可信目录，双击 socks5-client-ui.exe。保留同目录下的 DLL、驱动和启动器。
在“文件”中新建配置或导入管理员提供的 .s5profile，填写个人账号，启动代理。
启用透明代理需要管理员权限。命令行入口为 socks5-client.exe --help。
SOCKS5 本身不加密，请在可信网络内使用。请勿将管理员 Token 放进配置文件。

升级前先退出代理和桌面程序，将新版解压到新目录。旧版受保护配置需要相同发行密钥。
如管理员更换了密钥，请联系管理员重新导出配置。不要直接删除旧目录或清空配置。
在“查看”菜单中可查看版本和提交号，完整信息见 VERSION.txt。开发版应用未签名。

许可证见 licenses/LICENSE。透明代理动态加载 WinDivert 2.2.2-A（Basil / basil00 及贡献者），
采用 LGPLv3，原始许可文本和对应源码包见 licenses/WinDivert/。
可替换为接口兼容的库并调试修改，驱动须符合 Windows 签名要求。
项目主页 https://reqrypt.org/windivert.html
