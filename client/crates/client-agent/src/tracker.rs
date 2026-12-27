use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use client_core::Action;
use time::OffsetDateTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionState {
    Closed,
    Failed,
    Cancelled,
}

impl ConnectionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConnectionRecord {
    pub id: u64,
    pub started_at: OffsetDateTime,
    pub target: String,
    pub app: Option<String>,
    pub action: Action,
    pub server: Option<String>,
    pub rule: Option<String>,
    pub state: ConnectionState,
    pub error: Option<String>,
    pub bytes_up: u64,
    pub bytes_down: u64,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TrackerSnapshot {
    pub active: usize,
    pub total: u64,
    pub recent: Vec<ConnectionRecord>,
}

#[derive(Debug)]
struct TrackerInner {
    recent: VecDeque<ConnectionRecord>,
}

/// 有界的内存连接记录，不把逐个连接写入磁盘。
#[derive(Debug)]
pub struct Tracker {
    epoch: Instant,
    samples: Mutex<[(u64, u64, u64); 10]>,
    capacity: usize,
    inner: Mutex<TrackerInner>,
    next_id: AtomicU64,
    active: AtomicUsize,
    total: AtomicU64,
}

impl Tracker {
    pub fn new(capacity: usize) -> Self {
        Self {
            epoch: Instant::now(),
            samples: Mutex::new([(0, 0, 0); 10]),
            capacity: capacity.max(1),
            inner: Mutex::new(TrackerInner {
                recent: VecDeque::new(),
            }),
            next_id: AtomicU64::new(0),
            active: AtomicUsize::new(0),
            total: AtomicU64::new(0),
        }
    }

    pub fn begin(
        self: &Arc<Self>,
        target: impl Into<String>,
        app: Option<String>,
        action: Action,
        server: Option<String>,
        rule: Option<String>,
    ) -> ConnectionGuard {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.active.fetch_add(1, Ordering::Relaxed);
        self.total.fetch_add(1, Ordering::Relaxed);

        ConnectionGuard {
            tracker: Arc::clone(self),
            written: [AtomicU64::new(0), AtomicU64::new(0)],
            id,
            started_at: OffsetDateTime::now_utc(),
            start: Instant::now(),
            record: Some(ConnectionRecord {
                id,
                started_at: OffsetDateTime::now_utc(),
                target: target.into(),
                app,
                action,
                server,
                rule,
                state: ConnectionState::Cancelled,
                error: None,
                bytes_up: 0,
                bytes_down: 0,
                duration_ms: 0,
            }),
        }
    }

    /// 最近一秒成功写入的代理数据（上行、下行），每 100ms 一个桶。
    pub fn rates(&self) -> (u64, u64) {
        self.rates_at((self.epoch.elapsed().as_millis() / 100) as u64)
    }

    fn rates_at(&self, now: u64) -> (u64, u64) {
        self.samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|v| now.saturating_sub(v.0) < 10)
            .fold((0, 0), |(up, down), v| (up + v.1, down + v.2))
    }

    pub fn active(&self) -> usize {
        self.active.load(Ordering::Relaxed)
    }

    pub fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn snapshot(&self) -> TrackerSnapshot {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        TrackerSnapshot {
            active: self.active(),
            total: self.total(),
            recent: inner.recent.iter().cloned().collect(),
        }
    }

    fn push(&self, record: ConnectionRecord) {
        {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            while inner.recent.len() >= self.capacity {
                inner.recent.pop_front();
            }
            inner.recent.push_back(record);
        }
        self.active.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 连接记录守卫。正常结束时显式 `finish`；被丢弃时记录为取消。
pub struct ConnectionGuard {
    written: [AtomicU64; 2],
    tracker: Arc<Tracker>,
    id: u64,
    started_at: OffsetDateTime,
    start: Instant,
    record: Option<ConnectionRecord>,
}

impl ConnectionGuard {
    pub(crate) fn written(&self, upload: bool, n: usize) {
        self.written[usize::from(!upload)].fetch_add(n as u64, Ordering::Relaxed);
        if !self
            .record
            .as_ref()
            .is_some_and(|r| r.action == Action::Proxy)
        {
            return;
        }
        let mut samples = self
            .tracker
            .samples
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let tick = (self.tracker.epoch.elapsed().as_millis() / 100) as u64;
        let slot = &mut samples[(tick % 10) as usize];
        if slot.0 != tick {
            *slot = (tick, 0, 0)
        }
        if upload {
            slot.1 += n as u64
        } else {
            slot.2 += n as u64
        }
    }
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    pub fn finish(
        mut self,
        state: ConnectionState,
        bytes_up: u64,
        bytes_down: u64,
        error: Option<String>,
    ) {
        self.complete(state, bytes_up, bytes_down, error);
    }

    pub fn fail(self, error: impl Into<String>) {
        self.finish(ConnectionState::Failed, 0, 0, Some(error.into()));
    }

    fn complete(
        &mut self,
        state: ConnectionState,
        bytes_up: u64,
        bytes_down: u64,
        error: Option<String>,
    ) {
        let Some(mut record) = self.record.take() else {
            return;
        };
        record.started_at = self.started_at;
        record.state = state;
        record.bytes_up = bytes_up.max(self.written[0].load(Ordering::Relaxed));
        record.bytes_down = bytes_down.max(self.written[1].load(Ordering::Relaxed));
        record.error = error;
        record.duration_ms = self.start.elapsed().as_millis() as u64;
        self.tracker.push(record);
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        if self.record.is_some() {
            self.complete(
                ConnectionState::Cancelled,
                0,
                0,
                Some("连接在完成前被取消".into()),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(tracker: &Arc<Tracker>, target: &str) -> ConnectionGuard {
        tracker.begin(target, None, Action::Proxy, Some("node".into()), None)
    }

    #[test]
    fn idle_rates_expire_and_cancel_keeps_bytes() {
        let tracker = Arc::new(Tracker::new(1));
        let guard = begin(&tracker, "example");
        guard.written(true, 123);
        guard.written(false, 42);
        assert_eq!(tracker.rates(), (123, 42));
        assert_eq!(
            tracker.rates_at(10 + tracker.epoch.elapsed().as_millis() as u64 / 100),
            (0, 0)
        );
        drop(guard);
        let r = &tracker.snapshot().recent[0];
        assert_eq!((r.bytes_up, r.bytes_down), (123, 42));
    }

    #[test]
    fn records_finished_connection() {
        let tracker = Arc::new(Tracker::new(4));
        let guard = begin(&tracker, "example.com:443");
        let id = guard.id();
        guard.finish(ConnectionState::Closed, 10, 20, None);

        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.total, 1);
        assert_eq!(snapshot.recent.len(), 1);
        assert_eq!(snapshot.recent[0].id, id);
        assert_eq!(snapshot.recent[0].bytes_up, 10);
        assert_eq!(snapshot.recent[0].state, ConnectionState::Closed);
    }

    #[test]
    fn drop_records_cancelled() {
        let tracker = Arc::new(Tracker::new(4));
        drop(begin(&tracker, "example.com:443"));
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.active, 0);
        assert_eq!(snapshot.recent[0].state, ConnectionState::Cancelled);
    }

    #[test]
    fn capacity_is_bounded() {
        let tracker = Arc::new(Tracker::new(2));
        for index in 0..3 {
            begin(&tracker, &format!("example.com:{index}")).finish(
                ConnectionState::Closed,
                0,
                0,
                None,
            );
        }
        let snapshot = tracker.snapshot();
        assert_eq!(snapshot.recent.len(), 2);
        assert_eq!(snapshot.recent[1].target, "example.com:2");
    }
}
