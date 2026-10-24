use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// 认证失败后的短期冷却，避免网络切换后对上游连续发起认证。
#[derive(Debug)]
pub struct AuthCooldown {
    duration: Duration,
    entries: Mutex<HashMap<String, Instant>>,
}

impl AuthCooldown {
    pub fn new(duration: Duration) -> Self {
        Self {
            duration,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn remaining(&self, server: &str) -> Option<Duration> {
        if self.duration.is_zero() {
            return None;
        }
        let now = Instant::now();
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match entries.get(server).copied() {
            Some(until) if until > now => Some(until.saturating_duration_since(now)),
            Some(_) => {
                entries.remove(server);
                None
            }
            None => None,
        }
    }

    pub fn mark_failure(&self, server: &str) {
        if self.duration.is_zero() {
            return;
        }
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries.insert(server.to_string(), Instant::now() + self.duration);
    }

    pub fn clear(&self, server: &str) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        entries.remove(server);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cooldown_blocks_and_expires() {
        let cooldown = AuthCooldown::new(Duration::from_millis(50));
        assert!(cooldown.remaining("node").is_none());
        cooldown.mark_failure("node");
        assert!(cooldown.remaining("node").is_some());
        std::thread::sleep(Duration::from_millis(60));
        assert!(cooldown.remaining("node").is_none());
    }

    #[test]
    fn zero_duration_is_disabled() {
        let cooldown = AuthCooldown::new(Duration::ZERO);
        cooldown.mark_failure("node");
        assert!(cooldown.remaining("node").is_none());
    }
}
