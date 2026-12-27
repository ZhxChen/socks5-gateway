//! 客户端账号 API。同步 WinHTTP 仅在 Tokio 阻塞线程上运行。
use client_core::ServerConfig;
use secrecy::{ExposeSecret, SecretString};
use serde::{de::DeserializeOwned, Deserialize};
use serde_json::json;
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::Win32::Networking::WinHttp::*;

#[derive(Clone)]
pub struct Account {
    host: String,
    port: u16,
    secure: bool,
    base: String,
    token: Option<SecretString>,
}

#[derive(Deserialize)]
pub struct Status {
    pub today_total_bytes: u64,
    pub history_total_bytes: u64,
    pub active_conns: u64,
    pub duration_limit_enabled: bool,
    pub remaining_duration_seconds: Option<u64>,
    pub expire_enabled: bool,
    pub expires_at: Option<String>,
}

#[derive(Deserialize)]
struct Session {
    client_token: String,
}
#[derive(Deserialize)]
struct Response<T> {
    data: T,
}

#[derive(thiserror::Error, Debug)]
pub enum Error {
    #[error("账号服务不可达，请检查服务地址和证书")]
    Network,
    #[error("账号服务返回的数据无效")]
    Invalid,
    #[error("登录失败或会话已失效")]
    Unauthorized,
    #[error("原密码错误或新密码不符合要求")]
    Password,
    #[error("尝试过于频繁，请稍后重试")]
    Limited,
}

impl Account {
    pub fn new(server: &ServerConfig) -> Result<Self, Error> {
        let url = server.account_url().map_err(|_| Error::Invalid)?;
        Ok(Self {
            host: url
                .host_str()
                .ok_or(Error::Invalid)?
                .trim_matches(['[', ']'])
                .to_string(),
            port: url.port_or_known_default().ok_or(Error::Invalid)?,
            secure: url.scheme() == "https",
            base: format!("{}/api/client/v1", url.path().trim_end_matches('/')),
            token: None,
        })
    }

    pub async fn login(&mut self, username: &str, password: &str) -> Result<(), Error> {
        self.token = None;
        let session: Session = self
            .request(
                "/auth/login",
                json!({"username":username,"password":password}).to_string(),
            )
            .await?;
        self.set_token(session)
    }
    pub async fn status(&self) -> Result<Status, Error> {
        self.request("/me/status", String::new()).await
    }
    pub async fn password(&mut self, old: &str, new: &str) -> Result<(), Error> {
        let session: Session = self
            .request(
                "/me/password",
                json!({"old_password":old,"new_password":new}).to_string(),
            )
            .await?;
        self.set_token(session)
    }
    fn set_token(&mut self, session: Session) -> Result<(), Error> {
        let token = session.client_token;
        if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Invalid);
        }
        self.token = Some(token.into());
        Ok(())
    }
    async fn request<T: DeserializeOwned>(
        &self,
        path: &'static str,
        body: String,
    ) -> Result<T, Error> {
        let account = self.clone();
        let data = tokio::task::spawn_blocking(move || account.send(path, &body))
            .await
            .map_err(|_| Error::Network)??;
        Ok(serde_json::from_slice::<Response<T>>(&data)
            .map_err(|_| Error::Invalid)?
            .data)
    }

    fn send(&self, path: &str, body: &str) -> Result<Vec<u8>, Error> {
        let wide = |v: &str| v.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
        let method = if body.is_empty() { "GET" } else { "POST" };
        let mut headers = "Content-Type: application/json\r\n".to_string();
        if let Some(token) = &self.token {
            headers.push_str(&format!(
                "Authorization: Bearer {}\r\n",
                token.expose_secret()
            ));
        }
        let flags = if self.secure { WINHTTP_FLAG_SECURE } else { 0 };
        // 所有缓冲区在同步调用期间有效。句柄按请求、连接、会话的逆创建顺序释放。
        unsafe {
            let session = Handle::new(WinHttpOpen(
                wide("S5/1").as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                null(),
                null(),
                0,
            ))?;
            check(WinHttpSetTimeouts(session.0, 4000, 4000, 5000, 5000))?;
            let conn = Handle::new(WinHttpConnect(
                session.0,
                wide(&self.host).as_ptr(),
                self.port,
                0,
            ))?;
            let request = Handle::new(WinHttpOpenRequest(
                conn.0,
                wide(method).as_ptr(),
                wide(&format!("{}{path}", self.base)).as_ptr(),
                null(),
                null(),
                null(),
                flags,
            ))?;
            let disable = WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES;
            check(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&raw const disable).cast(),
                4,
            ))?;
            let bytes = body.len() as u32;
            check(WinHttpSendRequest(
                request.0,
                wide(&headers).as_ptr(),
                u32::MAX,
                if bytes == 0 {
                    null()
                } else {
                    body.as_ptr().cast()
                },
                bytes,
                bytes,
                0,
            ))?;
            check(WinHttpReceiveResponse(request.0, null_mut()))?;
            let mut status = 0u32;
            let mut size = 4;
            check(WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_FLAG_NUMBER | WINHTTP_QUERY_STATUS_CODE,
                null(),
                (&raw mut status).cast(),
                &mut size,
                null_mut(),
            ))?;
            match status {
                200 => {}
                401 => return Err(Error::Unauthorized),
                429 => return Err(Error::Limited),
                400 if path == "/me/password" => return Err(Error::Password),
                _ => return Err(Error::Invalid),
            }
            let mut data = Vec::new();
            let mut buffer = [0u8; 4096];
            loop {
                let mut n = 0;
                check(WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut n,
                ))?;
                if n == 0 {
                    return Ok(data);
                }
                if data.len() + n as usize > 65536 {
                    return Err(Error::Invalid);
                }
                data.extend_from_slice(&buffer[..n as usize]);
            }
        }
    }
}

fn check(ok: i32) -> Result<(), Error> {
    if ok == 0 {
        Err(Error::Network)
    } else {
        Ok(())
    }
}
struct Handle(*mut c_void);
impl Handle {
    fn new(ptr: *mut c_void) -> Result<Self, Error> {
        if ptr.is_null() {
            Err(Error::Network)
        } else {
            Ok(Self(ptr))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Handle 只接收成功创建的非空 WinHTTP 句柄，且不允许复制。
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    #[tokio::test]
    async fn login_status_and_rotate() {
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut server = client_core::profile::Profile::blank("mock".into())
            .config()
            .servers[0]
            .clone();
        server.api_url = Some(format!("http://{}/base/", socket.local_addr().unwrap()));
        let mock = std::thread::spawn(move || {
            for (path, token, response) in [
                ("auth/login", "", json!({"client_token":"first"})),
                (
                    "me/status",
                    "first",
                    json!({"today_total_bytes":12,"history_total_bytes":37,"active_conns":1,"duration_limit_enabled":true,"remaining_duration_seconds":91,"expire_enabled":false}),
                ),
                ("me/password", "first", json!({"client_token":"second"})),
                (
                    "me/status",
                    "second",
                    json!({"today_total_bytes":17,"history_total_bytes":42,"active_conns":0,"duration_limit_enabled":false,"expire_enabled":false}),
                ),
            ] {
                let (mut stream, _) = socket.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut headers).unwrap() > 0)
                }
                assert!(headers.contains(&format!("/base/api/client/v1/{path} ")));
                if !token.is_empty() {
                    assert!(headers.contains(&format!("Bearer {token}")))
                }
                let length = headers
                    .lines()
                    .find_map(|h| {
                        h.to_lowercase()
                            .strip_prefix("content-length: ")?
                            .parse::<usize>()
                            .ok()
                    })
                    .unwrap_or(0);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                if path == "me/password" {
                    assert_eq!(
                        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["new_password"],
                        "second!"
                    )
                }
                let body = json!({"data":response}).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let mut api = Account::new(&server).unwrap();
        api.login("alice", "first!").await.unwrap();
        assert_eq!(
            api.status().await.unwrap().remaining_duration_seconds,
            Some(91)
        );
        api.password("first!", "second!").await.unwrap();
        assert_eq!(api.status().await.unwrap().history_total_bytes, 42);
        mock.join().unwrap();
    }
}
