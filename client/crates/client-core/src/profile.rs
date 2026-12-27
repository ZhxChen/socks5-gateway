//! s5profile-v1. The deployment key lets a distributed client open managed
//! packages offline. It does not establish a security boundary against someone
//! controlling that client. The admin password gates editing, not proxy use.
use crate::{Action, AgentConfig, ClientConfig, Engine, RuleConfig, ServerConfig};
use aes_gcm::{
    aead::{rand_core::RngCore, Aead, OsRng, Payload},
    Aes256Gcm, KeyInit,
};
use argon2::Argon2;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;

pub const MAX_BYTES: usize = 2 * 1024 * 1024;
const VERSION: &str = "s5profile-v1";

#[derive(Debug, thiserror::Error)]
#[error("配置格式无效、文件已损坏或不属于本发行版本")]
pub struct InvalidProfile;
type Result<T> = std::result::Result<T, InvalidProfile>;

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

pub fn new_id() -> String {
    u128::from_le_bytes(random()).to_string()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shortcut {
    pub label: String,
    pub path: String,
    pub enabled: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Content {
    config: ClientConfig,
    #[serde(default)]
    apps: Vec<Shortcut>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Pin {
    algorithm: String,
    salt: [u8; 16],
    hash: [u8; 32],
}

fn derive(password: &str, salt: &[u8; 16]) -> Result<[u8; 32]> {
    if password.trim().is_empty() || password.len() > 255 {
        return Err(InvalidProfile);
    }
    let mut output = [0; 32];
    // v1 fixes Argon2id v19 parameters, never trust cost parameters from a file.
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, &mut output)
        .map_err(|_| InvalidProfile)?;
    Ok(output)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    profile_id: String,
    profile_name: String,
    encrypted: bool,
    lock_connections_view: bool,
    admin_pin_kdf: Option<Pin>,
    nonce: Option<[u8; 12]>,
    ciphertext: Option<String>,
    config: Option<ClientConfig>,
    apps: Option<Vec<Shortcut>>,
}
impl Envelope {
    fn aad(&self) -> Result<Vec<u8>> {
        serde_json::to_vec(&(
            &self.format,
            &self.profile_id,
            &self.profile_name,
            self.encrypted,
            self.lock_connections_view,
            &self.admin_pin_kdf,
        ))
        .map_err(|_| InvalidProfile)
    }
}

#[derive(Clone)]
pub struct Profile {
    pub id: String,
    pub name: String,
    pub lock_connections_view: bool,
    pin: Option<Pin>,
    body: Content,
}

impl Profile {
    pub fn blank(name: String) -> Self {
        let server = ServerConfig {
            name: "default".into(),
            host: "127.0.0.1".into(),
            port: 1080,
            username: "user".into(),
            api_url: None,
            credential_target: None,
            connect_timeout_seconds: Some(10),
            note: None,
        };
        let config = ClientConfig {
            agent: AgentConfig {
                transparent_proxy_enabled: true,
                ..AgentConfig::default()
            },
            default_action: Action::Proxy,
            default_server: Some(server.name.clone()),
            servers: vec![server],
            rules: vec![RuleConfig {
                name: "Localhost".into(),
                enabled: true,
                action: Action::Direct,
                server: None,
                apps: vec![],
                domains: vec!["localhost".into()],
                ips: vec!["127.0.0.1".into(), "::1".into()],
                ports: vec![],
            }],
        };
        Self::new(name, config, vec![])
    }

    pub fn new(name: String, config: ClientConfig, apps: Vec<Shortcut>) -> Self {
        Self {
            id: new_id(),
            name,
            lock_connections_view: false,
            pin: None,
            body: Content { config, apps },
        }
    }
    pub fn config(&self) -> &ClientConfig {
        &self.body.config
    }
    pub fn apps(&self) -> &[Shortcut] {
        &self.body.apps
    }
    pub fn encrypted(&self) -> bool {
        self.pin.is_some()
    }
    pub fn verify(&self, password: &str) -> bool {
        self.pin
            .as_ref()
            .is_none_or(|p| derive(password, &p.salt).is_ok_and(|h| bool::from(h.ct_eq(&p.hash))))
    }
    pub fn protect(&mut self, password: &str, lock_connections: bool) -> Result<()> {
        let salt = random();
        self.pin = Some(Pin {
            algorithm: "argon2id".into(),
            salt,
            hash: derive(password, &salt)?,
        });
        self.lock_connections_view = lock_connections;
        Ok(())
    }

    /// 编辑仅替换业务数据，编号和保护策略始终沿用原配置。
    pub fn edited(&self, name: &str, config: ClientConfig, apps: Vec<Shortcut>) -> Result<Self> {
        let mut next = self.clone();
        next.name = name.trim().to_owned();
        next.body = Content { config, apps };
        next.validate()?;
        Ok(next)
    }

    /// 导出选项只作用于副本。解密导出分配新编号，不能覆盖已有的受保护配置。
    pub fn export(
        &self,
        name: &str,
        password: Option<&str>,
        lock: bool,
        key: &[u8; 32],
    ) -> Result<String> {
        let mut copy = self.clone();
        copy.name = name.trim().into();
        if let Some(password) = password {
            copy.protect(password, lock)?;
        } else {
            if self.encrypted() {
                copy.id = new_id();
            }
            copy.pin = None;
            copy.lock_connections_view = false;
        }
        copy.encode(key)
    }

    fn validate(&self) -> Result<()> {
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_".contains(&b))
            || self.name.trim().is_empty()
            || self.name.chars().count() > 80
            || self.name.chars().any(char::is_control)
            || (!self.encrypted() && self.lock_connections_view)
            || self.body.apps.len() > 128
            || self.body.apps.iter().any(|a| {
                a.label.trim().is_empty()
                    || a.label.chars().any(char::is_control)
                    || a.label.len() > 128
                    || a.path.is_empty()
                    || a.path.contains('\0')
            })
        {
            return Err(InvalidProfile);
        }
        Engine::compile(self.config()).map_err(|_| InvalidProfile)?;
        Ok(())
    }

    /// 导出可分发配置，去除原用户的账号、凭据引用和本机入口令牌。
    pub fn encode(&self, key: &[u8; 32]) -> Result<String> {
        let mut body = self.body.clone();
        body.config.agent.local_auth_token = None;
        for s in &mut body.config.servers {
            s.username = "user".into();
            s.credential_target = None;
        }
        self.encode_body(key, &body)
    }

    /// 仅供存储层随即封装到 DPAPI 中，保留导入时启用的本地入口鉴权。
    pub fn local_snapshot(&self, key: &[u8; 32]) -> Result<String> {
        self.encode_body(key, &self.body)
    }

    fn encode_body(&self, key: &[u8; 32], body: &Content) -> Result<String> {
        self.validate()?;
        let mut env = Envelope {
            format: VERSION.into(),
            profile_id: self.id.clone(),
            profile_name: self.name.clone(),
            encrypted: self.encrypted(),
            lock_connections_view: self.lock_connections_view,
            admin_pin_kdf: self.pin.clone(),
            nonce: None,
            ciphertext: None,
            config: None,
            apps: None,
        };
        if self.encrypted() {
            let nonce = random::<12>();
            let data = serde_json::to_vec(body).map_err(|_| InvalidProfile)?;
            let bytes = Aes256Gcm::new(key.into())
                .encrypt(
                    &nonce.into(),
                    Payload {
                        msg: &data,
                        aad: &env.aad()?,
                    },
                )
                .map_err(|_| InvalidProfile)?;
            env.nonce = Some(nonce);
            env.ciphertext = Some(STANDARD.encode(bytes));
        } else {
            env.config = Some(body.config.clone());
            env.apps = Some(body.apps.clone());
        }
        let text = toml::to_string(&env).map_err(|_| InvalidProfile)?;
        if text.len() > MAX_BYTES {
            return Err(InvalidProfile);
        }
        Ok(text)
    }

    pub fn decode(text: &str, legacy_name: &str, key: &[u8; 32]) -> Result<Self> {
        if text.len() > MAX_BYTES {
            return Err(InvalidProfile);
        }
        let text = text.trim_start_matches('\u{feff}');
        if let Ok(config) = ClientConfig::parse_str(text) {
            let profile = Self::new(legacy_name.into(), config, vec![]);
            profile.validate()?;
            return Ok(profile);
        }
        let mut env: Envelope = toml::from_str(text).map_err(|_| InvalidProfile)?;
        if env.format != VERSION {
            return Err(InvalidProfile);
        }
        let body = if env.encrypted {
            if env.config.is_some()
                || env.apps.is_some()
                || env
                    .admin_pin_kdf
                    .as_ref()
                    .is_none_or(|p| p.algorithm != "argon2id")
            {
                return Err(InvalidProfile);
            }
            let nonce = env.nonce.ok_or(InvalidProfile)?;
            let bytes = STANDARD
                .decode(env.ciphertext.take().ok_or(InvalidProfile)?)
                .map_err(|_| InvalidProfile)?;
            let data = Aes256Gcm::new(key.into())
                .decrypt(
                    &nonce.into(),
                    Payload {
                        msg: &bytes,
                        aad: &env.aad()?,
                    },
                )
                .map_err(|_| InvalidProfile)?;
            serde_json::from_slice(&data).map_err(|_| InvalidProfile)?
        } else {
            if env.admin_pin_kdf.is_some() || env.nonce.is_some() || env.ciphertext.is_some() {
                return Err(InvalidProfile);
            }
            Content {
                config: env.config.ok_or(InvalidProfile)?,
                apps: env.apps.unwrap_or_default(),
            }
        };
        let profile = Self {
            id: env.profile_id,
            name: env.profile_name,
            lock_connections_view: env.lock_connections_view,
            pin: env.admin_pin_kdf,
            body,
        };
        profile.validate()?;
        Ok(profile)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEY: [u8; 32] = [17; 32];
    fn sample() -> Profile {
        Profile::decode(
            include_str!("../../../configs/client.example.toml"),
            "Office",
            &KEY,
        )
        .unwrap()
    }
    #[test]
    fn blank_profile_is_editable_and_ready_for_proxy_rules() {
        let p = Profile::blank("新建配置".into());
        p.validate().unwrap();
        let config = p.config();
        let engine = Engine::compile(config).unwrap();
        assert!(config.agent.transparent_proxy_enabled && config.agent.block_quic_on_proxy);
        assert_eq!(engine.default_action(), Action::Proxy);
        assert_eq!(engine.default_server(), Some("default"));
        assert_eq!(config.servers.len(), 1);
        let server = engine.server("default").unwrap();
        assert_eq!(server.host, "127.0.0.1");
        assert_eq!(server.port, 1080);
        assert_eq!(server.connect_timeout_seconds, Some(10));
        assert_eq!(server.username, "user");
        assert!(server.credential_target.is_none() && config.agent.local_auth_token.is_none());
        assert!(!p.encrypted() && !p.lock_connections_view);
        assert!(p.apps().is_empty());
        assert_eq!(config.rules.len(), 1);
        assert_eq!(config.rules[0].name, "Localhost");
        for host in ["localhost", "127.0.0.1", "::1", "example.com"] {
            let target = crate::Target::parse(host, 443).unwrap();
            let decision = engine.decide(&crate::MatchContext::for_target(&target, None));
            assert_eq!(
                decision.action,
                if host == "example.com" {
                    Action::Proxy
                } else {
                    Action::Direct
                }
            );
        }
        let copy = Profile::decode(&p.encode(&KEY).unwrap(), "", &KEY).unwrap();
        assert_eq!(copy.id, p.id);
        assert_eq!(copy.name, "新建配置");
    }

    #[test]
    fn legacy_and_open_round_trip() {
        assert!(!sample().config().agent.transparent_proxy_enabled);
        assert!(sample().config().agent.block_quic_on_proxy);
        let p = sample();
        let text = p.encode(&KEY).unwrap();
        assert!(text.contains("[config]") && !text.contains("alice"));
        let copy = Profile::decode(&text, "", &KEY).unwrap();
        assert_eq!(copy.id, p.id);
        assert!(!copy.encrypted());
        assert_eq!(copy.config().rules.len(), p.config().rules.len());
    }
    #[test]
    fn export_drops_secrets_but_local_snapshot_keeps_authentication() {
        let mut p = sample();
        p.body.config.agent.local_auth_token = Some("only-for-this-machine".into());
        p.body.config.servers[0].credential_target = Some("legacy-secret-target".into());
        let local = Profile::decode(&p.local_snapshot(&KEY).unwrap(), "", &KEY).unwrap();
        assert_eq!(
            local.config().agent.local_auth_token.as_deref(),
            Some("only-for-this-machine")
        );
        let shared = p.encode(&KEY).unwrap();
        assert!(!shared.contains("only-for-this-machine"));
        assert!(!shared.contains("legacy-secret-target"));
    }
    #[test]
    fn export_changes_protection_only_on_copy() {
        let mut p = sample();
        p.body.config.agent.local_auth_token = Some("local-private".into());
        p.body.config.servers[0].credential_target = Some("private-target".into());
        assert!(p.export("Office", Some(" "), true, &KEY).is_err());
        let wire = p.export("Managed", Some("test"), true, &KEY).unwrap();
        let locked = Profile::decode(&wire, "", &KEY).unwrap();
        assert!(locked.encrypted() && locked.lock_connections_view && locked.verify("test"));
        assert_eq!(locked.id, p.id);
        assert_eq!(locked.name, "Managed");
        assert!(!p.encrypted());
        assert_eq!(p.name, "Office");
        let public = Profile::decode(
            &locked.export("Public", None, true, &KEY).unwrap(),
            "",
            &KEY,
        )
        .unwrap();
        assert_ne!(public.id, locked.id);
        assert!(!public.encrypted() && !public.lock_connections_view);
        assert!(locked.encrypted());
        for copy in [&locked, &public] {
            assert!(copy.config().agent.local_auth_token.is_none());
            assert!(copy.config().servers[0].credential_target.is_none());
            assert_eq!(copy.config().servers[0].username, "user");
        }
    }
    #[test]
    fn account_endpoint_is_optional() {
        let mut server = sample().config().servers[0].clone();
        assert!(server.api_url.is_none());
        server.host = "::1".into();
        assert_eq!(server.account_url().unwrap().as_str(), "http://[::1]:8080/");
        for url in ["file:///test", "https://a:b@server", "http://server?key=x"] {
            server.api_url = Some(url.into());
            assert!(server.validate().is_err());
        }
        server.api_url = Some("https://example.org/base".into());
        let text = toml::to_string(&server).unwrap();
        assert_eq!(
            toml::from_str::<ServerConfig>(&text).unwrap().api_url,
            server.api_url
        );
    }
    #[test]
    fn sealed_round_trip_and_password() {
        let mut p = sample();
        p.body.config.servers[0].api_url = Some("https://example.org/base".into());
        p.protect("test-admin", true).unwrap();
        let text = p.encode(&KEY).unwrap();
        assert!(!text.contains("203.0.113.10") && !text.contains("test-admin"));
        assert_ne!(text, p.encode(&KEY).unwrap());
        let copy = Profile::decode(&text, "", &KEY).unwrap();
        assert_eq!(
            copy.config().servers[0].api_url,
            p.config().servers[0].api_url
        );
        assert!(copy.encrypted() && copy.verify("test-admin"));
        assert!(!copy.verify("other"));
        assert_eq!(copy.config().servers[0].host, p.config().servers[0].host);
    }
    #[test]
    fn rejects_header_payload_and_mode_changes() {
        let mut p = sample();
        p.protect("test-admin", true).unwrap();
        let text = p.encode(&KEY).unwrap();
        assert!(Profile::decode(&text, "", &[0; 32]).is_err());
        for (a, b) in [
            ("Office", "Altered"),
            ("encrypted = true", "encrypted = false"),
            (
                "lock_connections_view = true",
                "lock_connections_view = false",
            ),
        ] {
            assert!(Profile::decode(&text.replace(a, b), "", &KEY).is_err());
        }
        let mut env: Envelope = toml::from_str(&text).unwrap();
        let mut bytes = STANDARD.decode(env.ciphertext.unwrap()).unwrap();
        bytes[0] ^= 1;
        env.ciphertext = Some(STANDARD.encode(bytes));
        assert!(Profile::decode(&toml::to_string(&env).unwrap(), "", &KEY).is_err());
    }
}
