//! The index is a directory only. Authorization always uses the protected profile.
use crate::{CredentialError, CredentialStore, StoredCredential};
use client_core::{
    profile::{new_id, Profile, Shortcut},
    ClientConfig,
};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};
type Result<T> = io::Result<T>;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "配置数据无效")
}

pub trait Protection {
    fn seal(&self, data: &[u8]) -> Result<Vec<u8>>;
    fn open(&self, data: &[u8]) -> Result<Vec<u8>>;
}

#[cfg(windows)]
pub struct Dpapi;
#[cfg(windows)]
impl Protection for Dpapi {
    fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
        dpapi(data, true)
    }
    fn open(&self, data: &[u8]) -> Result<Vec<u8>> {
        dpapi(data, false)
    }
}
#[cfg(windows)]
fn dpapi(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into().map_err(|_| invalid())?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // DPAPI borrows the input for this call and returns a LocalAlloc buffer.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        if output.pbData.is_null() {
            return Err(invalid());
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub profile_id: String,
    pub profile_name: String,
    pub encrypted: bool,
    pub username: String,
    revision: String,
}
#[derive(Clone, Default, Serialize, Deserialize)]
struct Index {
    active_profile_id: Option<String>,
    profiles: Vec<Entry>,
}

pub fn credential_target(id: &str, username: &str) -> String {
    format!("socks5-gateway-client/{id}/{username}")
}

pub struct ProfileStore<P> {
    root: PathBuf,
    index: Index,
    protection: P,
    credentials: Arc<dyn CredentialStore>,
    key: [u8; 32],
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let temp = path.with_extension(format!("{}.tmp", new_id()));
    let mut file = fs::File::create_new(&temp)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

impl<P: Protection> ProfileStore<P> {
    pub fn open(
        root: PathBuf,
        protection: P,
        credentials: Arc<dyn CredentialStore>,
        key: [u8; 32],
    ) -> Result<Self> {
        fs::create_dir_all(&root)?;
        let index: Index = match fs::read(root.join("index.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| invalid())?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Index::default(),
            Err(e) => return Err(e),
        };
        let mut ids = std::collections::HashSet::new();
        for e in &index.profiles {
            if e.revision.parse::<u128>().is_err() || !ids.insert(&e.profile_id) {
                return Err(invalid());
            }
        }
        if index
            .active_profile_id
            .as_ref()
            .is_some_and(|id| !ids.contains(id))
            || index.active_profile_id.is_none() != ids.is_empty()
        {
            return Err(invalid());
        }
        Ok(Self {
            root,
            index,
            protection,
            credentials,
            key,
        })
    }
    fn save(&mut self, index: Index) -> Result<()> {
        replace(&self.root.join("index.json"), &serde_json::to_vec(&index)?)?;
        self.index = index;
        Ok(())
    }
    pub fn entries(&self) -> &[Entry] {
        &self.index.profiles
    }
    pub fn current(&self) -> Option<&Entry> {
        let id = self.index.active_profile_id.as_ref()?;
        self.entries().iter().find(|e| &e.profile_id == id)
    }
    fn path(&self, e: &Entry) -> PathBuf {
        self.root.join(format!("{}.bin", e.revision))
    }
    fn read(&self, e: &Entry) -> Result<Profile> {
        let data = self.protection.open(&fs::read(self.path(e))?)?;
        let text = std::str::from_utf8(&data).map_err(|_| invalid())?;
        let p = Profile::decode(text, "", &self.key).map_err(|_| invalid())?;
        if p.id != e.profile_id || p.name != e.profile_name || p.encrypted() != e.encrypted {
            return Err(invalid());
        }
        Ok(p)
    }
    pub fn active(&self) -> Result<Option<Profile>> {
        self.current().map(|e| self.read(e)).transpose()
    }
    pub fn switch(&mut self, id: &str) -> Result<Profile> {
        let entry = self
            .entries()
            .iter()
            .find(|e| e.profile_id == id)
            .ok_or_else(invalid)?;
        let profile = self.read(entry)?;
        let mut index = self.index.clone();
        index.active_profile_id = Some(id.into());
        self.save(index)?;
        Ok(profile)
    }
    pub fn create_blank(&mut self) -> Result<Profile> {
        let names: std::collections::HashSet<_> = self
            .entries()
            .iter()
            .map(|e| e.profile_name.trim())
            .collect();
        let mut name = String::from("新建配置");
        let mut suffix = 2;
        while names.contains(name.as_str()) {
            name = format!("新建配置 {suffix}");
            suffix += 1;
        }
        self.persist(Profile::blank(name), false)
    }

    pub fn import(&mut self, text: &str, legacy_name: &str) -> Result<Profile> {
        let p = Profile::decode(text, legacy_name, &self.key).map_err(|_| invalid())?;
        self.persist(p, false)
    }

    /// 仅供本地已解锁的编辑页调用，不能用外部配置替换原有的保护策略。
    pub fn save_active(
        &mut self,
        id: &str,
        name: &str,
        config: ClientConfig,
        apps: Vec<Shortcut>,
    ) -> Result<Profile> {
        let current = self.active()?.filter(|p| p.id == id).ok_or_else(invalid)?;
        let edited = current.edited(name, config, apps).map_err(|_| invalid())?;
        self.persist(edited, true)
    }

    fn persist(&mut self, p: Profile, editing: bool) -> Result<Profile> {
        let mut index = self.index.clone();
        let mut entry = Entry {
            profile_id: p.id.clone(),
            profile_name: p.name.clone(),
            encrypted: p.encrypted(),
            username: String::new(),
            revision: new_id(),
        };
        let mut retired = None;
        let mut clear_password = false;
        if let Some(old) = index.profiles.iter_mut().find(|e| e.profile_id == p.id) {
            let prior = self.read(old)?;
            // A matching public ID alone must not redirect a saved password or downgrade a lock.
            let redirected = !old.username.is_empty()
                && p.config().servers.iter().any(|s| {
                    !prior.config().servers.iter().any(|a| {
                        (!editing || s.name == a.name) && s.host == a.host && s.port == a.port
                    })
                });
            if (prior.encrypted() && !p.encrypted()) || (redirected && !editing) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "请用新配置编号导入",
                ));
            }
            clear_password = redirected;
            entry.username.clone_from(&old.username);
            retired = Some(self.path(old));
            *old = entry.clone();
        } else {
            index.profiles.push(entry.clone());
        }
        index.active_profile_id = Some(p.id.clone());
        // Normalize legacy files once so their assigned ID survives a restart.
        let wire = p.local_snapshot(&self.key).map_err(|_| invalid())?;
        let path = self.path(&entry);
        replace(&path, &self.protection.seal(wire.as_bytes())?)?;
        // Only forget after the new protected file is safely written, but before
        // publishing an index that could send the previous password to a new host.
        let commit = (|| {
            if clear_password {
                self.forget(&entry.profile_id, &entry.username)?;
            }
            self.save(index)
        })();
        if let Err(e) = commit {
            let _ = fs::remove_file(path);
            return Err(e);
        }
        if let Some(path) = retired {
            let _ = fs::remove_file(path);
        }
        Ok(p)
    }
    pub fn remembered(&self) -> Result<Option<StoredCredential>> {
        let Some(e) = self.current().filter(|e| !e.username.is_empty()) else {
            return Ok(None);
        };
        self.read(e)?;
        match self
            .credentials
            .get(&credential_target(&e.profile_id, &e.username))
        {
            Ok(cred) if cred.username == e.username => Ok(Some(cred)),
            Err(CredentialError::NotFound(_)) => Ok(None),
            _ => Err(invalid()),
        }
    }
    fn forget(&self, id: &str, name: &str) -> Result<()> {
        if name.is_empty() {
            return Ok(());
        }
        match self.credentials.delete(&credential_target(id, name)) {
            Ok(()) | Err(CredentialError::NotFound(_)) => Ok(()),
            Err(_) => Err(io::Error::other("无法删除保存的密码")),
        }
    }
    pub fn remember(&mut self, name: &str, password: Option<&str>) -> Result<()> {
        let e = self.current().ok_or_else(invalid)?;
        let target = credential_target(&e.profile_id, name);
        if let Some(secret) = password {
            self.credentials
                .set(&target, name, secret)
                .map_err(|_| io::Error::other("无法保存密码"))?;
        }
        if password.is_none() || !e.username.eq_ignore_ascii_case(name) {
            self.forget(&e.profile_id, &e.username)?
        }
        let mut index = self.index.clone();
        index
            .profiles
            .iter_mut()
            .find(|row| row.profile_id == e.profile_id)
            .ok_or_else(invalid)?
            .username = name.to_owned();
        self.save(index)
    }
    pub fn remove(&mut self, id: &str, clear_password: bool) -> Result<()> {
        let mut index = self.index.clone();
        let pos = index
            .profiles
            .iter()
            .position(|e| e.profile_id == id)
            .ok_or_else(invalid)?;
        let e = index.profiles.remove(pos);
        if clear_password {
            self.forget(id, &e.username)?
        }
        if index.active_profile_id.as_deref() == Some(id) {
            index.active_profile_id = index.profiles.first().map(|row| row.profile_id.clone());
        }
        self.save(index)?;
        fs::remove_file(self.path(&e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryCredentialStore;
    use secrecy::ExposeSecret;
    use std::{collections::HashMap, sync::Mutex};
    #[derive(Default, Clone)]
    struct Memory(Arc<Mutex<HashMap<Vec<u8>, Vec<u8>>>>);
    impl Protection for Memory {
        fn seal(&self, data: &[u8]) -> Result<Vec<u8>> {
            let handle = new_id().into_bytes();
            self.0.lock().unwrap().insert(handle.clone(), data.to_vec());
            Ok(handle)
        }
        fn open(&self, data: &[u8]) -> Result<Vec<u8>> {
            self.0
                .lock()
                .unwrap()
                .get(data)
                .cloned()
                .ok_or_else(invalid)
        }
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "需要 Windows 交互式桌面会话"]
    fn dpapi_round_trip() {
        let plain = b"offline-profile";
        let protected = Dpapi.seal(plain).unwrap();
        assert_ne!(protected, plain);
        assert_eq!(Dpapi.open(&protected).unwrap(), plain);
    }
    #[test]
    fn create_rename_and_reopen_blank_profiles() {
        let path = std::env::temp_dir().join(new_id());
        let credentials = Arc::new(MemoryCredentialStore::new());
        let mem = Memory::default();
        let open =
            || ProfileStore::open(path.clone(), mem.clone(), credentials.clone(), [1; 32]).unwrap();
        let mut store = open();
        let first = store.create_blank().unwrap();
        assert_eq!(first.name, "新建配置");
        store.remember("alice", Some("first")).unwrap();
        let second = store.create_blank().unwrap();
        assert_eq!(second.name, "新建配置 2");
        assert_ne!(first.id, second.id);
        assert!(store.remembered().unwrap().is_none());
        assert_eq!(store.current().unwrap().profile_id, second.id);
        assert_eq!(store.create_blank().unwrap().name, "新建配置 3");
        store.switch(&second.id).unwrap();
        let mut config = second.config().clone();
        config.servers[0].host = "proxy.example.org".into();
        assert!(store
            .save_active(&second.id, "  ", config.clone(), vec![])
            .is_err());
        assert_eq!(store.current().unwrap().profile_name, second.name);
        assert_eq!(
            store.active().unwrap().unwrap().config().servers[0].host,
            "127.0.0.1"
        );
        store
            .save_active(&second.id, "  办公网络  ", config, vec![])
            .unwrap();
        drop(store);
        let mut store = open();
        assert_eq!(store.current().unwrap().profile_name, "办公网络");
        let restored = store.active().unwrap().unwrap();
        assert_eq!(restored.id, second.id);
        assert_eq!(restored.name, "办公网络");
        assert_eq!(restored.config().servers[0].host, "proxy.example.org");
        assert_eq!(store.create_blank().unwrap().name, "新建配置 2");
        store.switch(&first.id).unwrap();
        assert_eq!(
            store.remembered().unwrap().unwrap().secret.expose_secret(),
            "first"
        );
        fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn edits_keep_lock_rules_shortcuts_and_local_token() {
        let path = std::env::temp_dir().join(new_id());
        let mut store = ProfileStore::open(
            path.clone(),
            Memory::default(),
            Arc::new(MemoryCredentialStore::new()),
            [1; 32],
        )
        .unwrap();
        let text = include_str!("../../../configs/client.example.toml");
        let mut p = store.import(text, "Office").unwrap();
        p.protect("admin", true).unwrap();
        store.import(&p.encode(&[1; 32]).unwrap(), "").unwrap();
        store.remember("same", Some("password")).unwrap();
        let mut cfg = p.config().clone();
        cfg.agent.local_auth_token = Some("local-token".into());
        cfg.rules.swap(0, 1);
        cfg.rules[0].enabled = false;
        let apps = vec![Shortcut {
            label: "Editor".into(),
            path: r"C:\Tools\Editor.exe".into(),
            enabled: true,
        }];
        assert!(store
            .save_active("stale", &p.name, cfg.clone(), apps.clone())
            .is_err());
        store
            .save_active(&p.id, "新名称", cfg.clone(), apps.clone())
            .unwrap();
        let renamed = store.active().unwrap().unwrap();
        assert_eq!(renamed.name, "新名称");
        assert!(renamed.encrypted() && renamed.lock_connections_view && renamed.verify("admin"));
        assert!(store.remembered().unwrap().is_some());
        cfg.servers[0].port = 0;
        assert!(store
            .save_active(&p.id, &p.name, cfg.clone(), apps.clone())
            .is_err());
        assert_eq!(
            store.active().unwrap().unwrap().config().servers[0].port,
            1080
        );
        cfg.servers[0].port = 1088;
        store.save_active(&p.id, &p.name, cfg, apps).unwrap();
        assert!(store.remembered().unwrap().is_none());
        let saved = store.active().unwrap().unwrap();
        assert_eq!(saved.config().servers[0].port, 1088);
        assert!(saved.encrypted() && saved.verify("admin") && saved.lock_connections_view);
        assert_eq!(
            saved.config().agent.local_auth_token.as_deref(),
            Some("local-token")
        );
        assert_eq!(saved.config().rules[0].name, p.config().rules[1].name);
        assert!(!saved.config().rules[0].enabled);
        assert_eq!(saved.apps()[0].label, "Editor");
        store.remove(&p.id, true).unwrap();
        fs::remove_file(path.join("index.json")).unwrap();
        fs::remove_dir(path).unwrap();
    }
    #[test]
    fn profiles_switch_update_restart_and_delete() {
        let path = std::env::temp_dir().join(new_id());
        let credentials = Arc::new(MemoryCredentialStore::new());
        let mem = Memory::default();
        let open =
            || ProfileStore::open(path.clone(), mem.clone(), credentials.clone(), [1; 32]).unwrap();
        let mut store = open();
        let text = include_str!("../../../configs/client.example.toml");
        let mut a = store.import(text, "A").unwrap();
        store.remember("same", Some("first")).unwrap();
        let b = store.import(text, "B").unwrap();
        store.remember("same", Some("second")).unwrap();
        store.switch(&a.id).unwrap();
        a.name = "A2".into();
        let plain = a.encode(&[1; 32]).unwrap();
        let redirected = plain.replace("203.0.113.10", "203.0.113.11");
        assert!(store.import(&redirected, "").is_err());
        assert_eq!(store.active().unwrap().unwrap().id, a.id);
        a.protect("test", true).unwrap();
        store.import(&a.encode(&[1; 32]).unwrap(), "").unwrap();
        assert!(store.import(&plain, "").is_err());
        let mut store = open();
        assert!(store.active().unwrap().unwrap().encrypted());
        assert_eq!(store.entries().len(), 2);
        assert_eq!(
            store.remembered().unwrap().unwrap().secret.expose_secret(),
            "first"
        );
        assert!(!fs::read_to_string(path.join("index.json"))
            .unwrap()
            .contains("203.0.113.10"));
        store.remove(&a.id, true).unwrap();
        assert!(credentials.get(&credential_target(&a.id, "same")).is_err());
        assert_eq!(store.current().unwrap().profile_id, b.id);
        assert_eq!(
            store.remembered().unwrap().unwrap().secret.expose_secret(),
            "second"
        );
        store.remove(&b.id, false).unwrap();
        assert!(credentials.get(&credential_target(&b.id, "same")).is_ok());
        fs::remove_dir_all(path).unwrap();
    }
}
