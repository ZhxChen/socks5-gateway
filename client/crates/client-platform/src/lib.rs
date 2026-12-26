use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use secrecy::SecretString;

/// 凭据存取错误。
#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("当前平台不支持 Windows 凭据管理器")]
    Unsupported,
    #[error("凭据不存在: {0}")]
    NotFound(String),
    #[error("凭据内容无效: {0}")]
    Invalid(String),
    #[error("凭据名称无效: {0}")]
    InvalidTarget(String),
    #[error("Windows 凭据管理器调用失败（{operation}，错误码 {code}）")]
    Platform { operation: &'static str, code: u32 },
    #[error(
        "当前登录会话无法访问 Windows 凭据管理器（错误码 {code}）；请从交互式桌面会话运行客户端"
    )]
    SessionUnavailable { code: u32 },
}

/// 从系统存储读出的凭据。
#[derive(Clone)]
pub struct StoredCredential {
    pub username: String,
    pub secret: SecretString,
}

impl std::fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredCredential")
            .field("username", &self.username)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// 代理密码存储抽象。
pub trait CredentialStore: Send + Sync {
    fn set(&self, target: &str, username: &str, secret: &str) -> Result<(), CredentialError>;
    fn get(&self, target: &str) -> Result<StoredCredential, CredentialError>;
    fn delete(&self, target: &str) -> Result<(), CredentialError>;
}

/// 测试用内存实现。不会写入系统存储。
#[derive(Default)]
pub struct MemoryCredentialStore {
    entries: Mutex<HashMap<String, StoredCredential>>,
}

impl MemoryCredentialStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &self,
        target: impl Into<String>,
        username: impl Into<String>,
        secret: &str,
    ) -> Result<(), CredentialError> {
        let target = target.into();
        let username = username.into();
        self.set(&target, &username, secret)
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn set(&self, target: &str, username: &str, secret: &str) -> Result<(), CredentialError> {
        validate_entry(target, username, secret)?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries.insert(
            target.to_string(),
            StoredCredential {
                username: username.to_string(),
                secret: SecretString::from(secret.to_string()),
            },
        );
        Ok(())
    }

    fn get(&self, target: &str) -> Result<StoredCredential, CredentialError> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries
            .get(target)
            .cloned()
            .ok_or_else(|| CredentialError::NotFound(target.to_string()))
    }

    fn delete(&self, target: &str) -> Result<(), CredentialError> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries
            .remove(target)
            .map(|_| ())
            .ok_or_else(|| CredentialError::NotFound(target.to_string()))
    }
}

/// 非 Windows 平台的占位实现，明确失败而不是退回明文文件。
pub struct UnsupportedCredentialStore;

impl CredentialStore for UnsupportedCredentialStore {
    fn set(&self, _target: &str, _username: &str, _secret: &str) -> Result<(), CredentialError> {
        Err(CredentialError::Unsupported)
    }

    fn get(&self, _target: &str) -> Result<StoredCredential, CredentialError> {
        Err(CredentialError::Unsupported)
    }

    fn delete(&self, _target: &str) -> Result<(), CredentialError> {
        Err(CredentialError::Unsupported)
    }
}

pub fn validate_entry(target: &str, username: &str, secret: &str) -> Result<(), CredentialError> {
    if target.trim().is_empty() {
        return Err(CredentialError::InvalidTarget(target.to_string()));
    }
    if target.len() > 1024 {
        return Err(CredentialError::InvalidTarget(
            "凭据目标名不能超过 1024 字节".into(),
        ));
    }
    if target.contains('\0') {
        return Err(CredentialError::InvalidTarget(
            "凭据目标名不能包含 NUL".into(),
        ));
    }
    if username.is_empty() {
        return Err(CredentialError::Invalid("用户名不能为空".into()));
    }
    if username.contains('\0') {
        return Err(CredentialError::Invalid("用户名不能包含 NUL".into()));
    }
    if secret.is_empty() {
        return Err(CredentialError::Invalid("密码不能为空".into()));
    }
    // CRED_MAX_CREDENTIAL_BLOB_SIZE
    if secret.len() > 2560 {
        return Err(CredentialError::Invalid(
            "密码超过 Windows 凭据管理器 2560 字节上限".into(),
        ));
    }
    Ok(())
}

/// 当前平台的系统凭据存储。
pub fn system_store() -> Arc<dyn CredentialStore> {
    #[cfg(windows)]
    {
        Arc::new(windows_cred::WindowsCredentialStore)
    }
    #[cfg(not(windows))]
    {
        Arc::new(UnsupportedCredentialStore)
    }
}

#[cfg(windows)]
mod windows_cred;

#[cfg(test)]
mod tests {
    use super::*;
    use secrecy::ExposeSecret;

    #[test]
    fn memory_store_roundtrip() {
        let store = MemoryCredentialStore::new();
        store.set("target", "alice", "secret").unwrap();
        let stored = store.get("target").unwrap();
        assert_eq!(stored.username, "alice");
        assert_eq!(stored.secret.expose_secret(), "secret");
        store.delete("target").unwrap();
        assert!(matches!(
            store.get("target"),
            Err(CredentialError::NotFound(_))
        ));
    }

    #[test]
    fn debug_does_not_leak_secret() {
        let store = MemoryCredentialStore::new();
        store.set("target", "alice", "top-secret").unwrap();
        let stored = store.get("target").unwrap();
        let rendered = format!("{stored:?}");
        assert!(!rendered.contains("top-secret"));
        assert!(rendered.contains("redacted"));
    }

    #[test]
    fn rejects_empty_secret() {
        let store = MemoryCredentialStore::new();
        assert!(store.set("target", "alice", "").is_err());
    }
}

pub mod profiles;
