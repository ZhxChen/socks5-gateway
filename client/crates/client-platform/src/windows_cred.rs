use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use secrecy::SecretString;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_NOT_FOUND, FILETIME};
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

use crate::{validate_entry, CredentialError, CredentialStore, StoredCredential};

/// SSH/服务会话等非交互式登录会话无法访问当前用户的凭据管理器。
const ERROR_NO_SUCH_LOGON_SESSION: u32 = 1312;

/// 使用 Windows Credential Manager 的通用凭据保存代理密码。
pub struct WindowsCredentialStore;

impl CredentialStore for WindowsCredentialStore {
    fn set(&self, target: &str, username: &str, secret: &str) -> Result<(), CredentialError> {
        validate_entry(target, username, secret)?;
        let target_wide = wide(target)?;
        let user_wide = wide(username)?;
        let blob = secret.as_bytes();

        let credential = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_wide.as_ptr() as *mut u16,
            Comment: std::ptr::null_mut(),
            LastWritten: FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user_wide.as_ptr() as *mut u16,
        };

        let ok = unsafe { CredWriteW(&credential, 0) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NO_SUCH_LOGON_SESSION {
                return Err(CredentialError::SessionUnavailable { code });
            }
            return Err(CredentialError::Platform {
                operation: "CredWriteW",
                code,
            });
        }
        Ok(())
    }

    fn get(&self, target: &str) -> Result<StoredCredential, CredentialError> {
        let target_wide = wide(target)?;
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        let ok = unsafe { CredReadW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Err(CredentialError::NotFound(target.to_string()));
            }
            if code == ERROR_NO_SUCH_LOGON_SESSION {
                return Err(CredentialError::SessionUnavailable { code });
            }
            return Err(CredentialError::Platform {
                operation: "CredReadW",
                code,
            });
        }
        if credential.is_null() {
            return Err(CredentialError::Invalid("CredReadW 返回了空指针".into()));
        }

        let result = (|| {
            let credential = unsafe { &*credential };
            let username = read_wide_string(credential.UserName)
                .ok_or_else(|| CredentialError::Invalid("凭据中的用户名为空或无效".into()))?;
            if username.is_empty() {
                return Err(CredentialError::Invalid("凭据中的用户名为空".into()));
            }

            let size = credential.CredentialBlobSize as usize;
            if size > 2560 {
                return Err(CredentialError::Invalid(
                    "凭据内容超过 Windows 凭据管理器上限".into(),
                ));
            }
            if size > 0 && credential.CredentialBlob.is_null() {
                return Err(CredentialError::Invalid("凭据内容指针为空".into()));
            }
            let bytes: &[u8] = if size == 0 {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(credential.CredentialBlob, size) }
            };
            let secret = std::str::from_utf8(bytes)
                .map_err(|_| CredentialError::Invalid("凭据内容不是有效 UTF-8".into()))?;
            if secret.is_empty() {
                return Err(CredentialError::Invalid("凭据中的密码为空".into()));
            }

            Ok(StoredCredential {
                username,
                secret: SecretString::from(secret.to_string()),
            })
        })();

        unsafe { CredFree(credential as *const core::ffi::c_void) };
        result
    }

    fn delete(&self, target: &str) -> Result<(), CredentialError> {
        let target_wide = wide(target)?;
        let ok = unsafe { CredDeleteW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == ERROR_NOT_FOUND {
                return Err(CredentialError::NotFound(target.to_string()));
            }
            if code == ERROR_NO_SUCH_LOGON_SESSION {
                return Err(CredentialError::SessionUnavailable { code });
            }
            return Err(CredentialError::Platform {
                operation: "CredDeleteW",
                code,
            });
        }
        Ok(())
    }
}

fn wide(value: &str) -> Result<Vec<u16>, CredentialError> {
    if value.contains('\0') {
        return Err(CredentialError::InvalidTarget("字符串不能包含 NUL".into()));
    }
    Ok(OsStr::new(value).encode_wide().chain(Some(0)).collect())
}

fn read_wide_string(value: *mut u16) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 32_768 {
        if unsafe { *value.add(len) } == 0 {
            let slice = unsafe { std::slice::from_raw_parts(value, len) };
            return Some(String::from_utf16_lossy(slice));
        }
        len += 1;
    }
    None
}
