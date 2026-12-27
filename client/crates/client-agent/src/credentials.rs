use std::collections::HashMap;

use anyhow::{bail, Context, Result};
use client_core::{ClientConfig, ServerConfig};
use client_platform::CredentialStore;
use secrecy::{ExposeSecret, SecretString};

/// 已解析的代理账号，密码只保存在 agent 内存中。
#[derive(Clone)]
pub struct ResolvedCredential {
    pub username: String,
    pub password: SecretString,
}

impl ResolvedCredential {
    pub fn new(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: SecretString::from(password.into()),
        }
    }
}

impl std::fmt::Debug for ResolvedCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedCredential")
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

pub fn resolve_credentials(
    config: &ClientConfig,
    store: &dyn CredentialStore,
) -> Result<HashMap<String, ResolvedCredential>> {
    let mut resolved = HashMap::with_capacity(config.servers.len());
    for server in &config.servers {
        let credential = resolve_server_credential(server, store)
            .with_context(|| format!("解析服务器 {} 的凭据失败", server.name))?;
        resolved.insert(server.name.clone(), credential);
    }
    Ok(resolved)
}

pub fn resolve_server_credential(
    server: &ServerConfig,
    store: &dyn CredentialStore,
) -> Result<ResolvedCredential> {
    let target = server.effective_credential_target();
    let stored = store
        .get(&target)
        .with_context(|| format!("读取凭据 {target} 失败"))?;

    if stored.username != server.username {
        bail!(
            "凭据 {target} 中的用户名 {:?} 与配置中的 {:?} 不一致；请重新保存凭据",
            stored.username,
            server.username
        );
    }

    let password = stored.secret.expose_secret();
    if password.is_empty() {
        bail!("凭据 {target} 中的密码为空");
    }
    if password.len() > 255 {
        bail!("凭据 {target} 中的密码超过 SOCKS5 用户名/密码认证的 255 字节上限");
    }
    if server.username.len() > 255 {
        bail!("服务器 {} 的用户名超过 255 字节", server.name);
    }

    Ok(ResolvedCredential {
        username: server.username.clone(),
        password: stored.secret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use client_platform::MemoryCredentialStore;
    use secrecy::ExposeSecret;

    fn server(username: &str) -> ServerConfig {
        ServerConfig {
            name: "test".into(),
            host: "127.0.0.1".into(),
            port: 1080,
            username: username.into(),
            api_url: None,
            credential_target: Some("test/target".into()),
            connect_timeout_seconds: None,
            note: None,
        }
    }

    #[test]
    fn rejects_username_over_socks_limit() {
        let store = MemoryCredentialStore::new();
        let username = "u".repeat(256);
        store.set("test/target", &username, "secret").unwrap();
        let error = resolve_server_credential(&server(&username), &store).unwrap_err();
        assert!(error.to_string().contains("用户名超过"), "{error}");
    }

    #[test]
    fn rejects_password_over_socks_limit() {
        let store = MemoryCredentialStore::new();
        let password = "p".repeat(256);
        store.set("test/target", "alice", &password).unwrap();
        let error = resolve_server_credential(&server("alice"), &store).unwrap_err();
        assert!(error.to_string().contains("255"), "{error}");
    }

    #[test]
    fn accepts_maximum_password_length() {
        let store = MemoryCredentialStore::new();
        let password = "p".repeat(255);
        store.set("test/target", "alice", &password).unwrap();
        let credential = resolve_server_credential(&server("alice"), &store).unwrap();
        assert_eq!(credential.password.expose_secret().len(), 255);
    }
}
