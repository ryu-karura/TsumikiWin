//! セッション管理・ロックアウト・乱数（設計書 8.1・8.3 節 S3・S4）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use winauth::UserContext;

/// 暗号論的乱数 256 bit の hex。
pub fn random_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("OS 乱数が使えません");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// 定数時間比較（CSRF・セッション ID）。
pub fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 1 セッションで同時に開けるターミナルの数。
pub const MAX_TERMINALS: usize = 8;

pub struct Session {
    pub id: String,
    pub csrf: String,
    pub user: Arc<UserContext>,
    pub created: Instant,
    last: Mutex<Instant>,
    /// ユーザーあたりの wslc 同時実行制御（7.3 節）
    pub limiter: Arc<Semaphore>,
    /// 開いている端末の数の制限。長く開いたままになるため、`limiter` とは別に数える（一覧や操作を止めない）
    pub terminals: Arc<Semaphore>,
}

impl Session {
    pub fn touch(&self) {
        *self.last.lock().unwrap() = Instant::now();
    }
    fn idle(&self) -> Duration {
        self.last.lock().unwrap().elapsed()
    }
}

pub struct SessionStore {
    map: Mutex<HashMap<String, Arc<Session>>>,
    idle: Duration,
    absolute: Duration,
    parallel: usize,
}

impl SessionStore {
    pub fn new(idle: Duration, absolute: Duration, parallel: usize) -> Self {
        Self { map: Default::default(), idle, absolute, parallel }
    }

    pub fn create(&self, user: UserContext) -> Arc<Session> {
        let s = Arc::new(Session {
            id: random_token(),
            csrf: random_token(),
            user: Arc::new(user),
            created: Instant::now(),
            last: Mutex::new(Instant::now()),
            limiter: Arc::new(Semaphore::new(self.parallel)),
            terminals: Arc::new(Semaphore::new(MAX_TERMINALS)),
        });
        self.map.lock().unwrap().insert(s.id.clone(), s.clone());
        s
    }

    fn expired(&self, s: &Session) -> bool {
        s.idle() > self.idle || s.created.elapsed() > self.absolute
    }

    /// 有効なら取得して最終操作時刻を更新。期限切れは破棄（トークン解放）。
    pub fn get(&self, id: &str) -> Option<Arc<Session>> {
        let mut m = self.map.lock().unwrap();
        let s = m.get(id)?.clone();
        if self.expired(&s) {
            m.remove(id);
            return None;
        }
        s.touch();
        Some(s)
    }

    /// 有効なら取得する。最終操作時刻は更新しない（バックグラウンド処理がセッションを延命しないため）。
    pub fn peek(&self, id: &str) -> Option<Arc<Session>> {
        let mut m = self.map.lock().unwrap();
        let s = m.get(id)?.clone();
        if self.expired(&s) {
            m.remove(id);
            return None;
        }
        Some(s)
    }

    pub fn remove(&self, id: &str) {
        self.map.lock().unwrap().remove(id);
    }

    /// 期限切れを一括破棄。定期的に呼ぶ。
    pub fn reap(&self) -> usize {
        let mut m = self.map.lock().unwrap();
        let before = m.len();
        m.retain(|_, s| !self.expired(s));
        before - m.len()
    }

    /// 全セッションを破棄（サービス停止時）。
    pub fn clear(&self) {
        self.map.lock().unwrap().clear();
    }

    pub fn len(&self) -> usize {
        self.map.lock().unwrap().len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// 総当たり対策。キーごとに失敗回数を数え、しきい値で一定時間ロック。
pub struct Lockout {
    threshold: u32,
    duration: Duration,
    map: Mutex<HashMap<String, (u32, Option<Instant>)>>,
}

impl Lockout {
    pub fn new(threshold: u32, duration: Duration) -> Self {
        Self { threshold, duration, map: Default::default() }
    }
    /// ロック中なら残り時間。
    pub fn locked(&self, key: &str) -> Option<Duration> {
        let mut m = self.map.lock().unwrap();
        let e = m.get_mut(key)?;
        match e.1 {
            Some(until) if until > Instant::now() => Some(until - Instant::now()),
            Some(_) => {
                *e = (0, None);
                None
            }
            None => None,
        }
    }
    pub fn fail(&self, key: &str) {
        let mut m = self.map.lock().unwrap();
        let e = m.entry(key.to_string()).or_insert((0, None));
        e.0 += 1;
        if e.0 >= self.threshold {
            e.1 = Some(Instant::now() + self.duration);
        }
        if m.len() > 10_000 {
            m.retain(|_, (_, u)| u.is_some_and(|u| u > Instant::now()));
        }
    }
    pub fn success(&self, key: &str) {
        self.map.lock().unwrap().remove(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_unique_and_long() {
        let (a, b) = (random_token(), random_token());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(ct_eq(&a, &a) && !ct_eq(&a, &b) && !ct_eq("a", "ab"));
    }

    #[test]
    fn lockout_after_threshold() {
        let l = Lockout::new(3, Duration::from_millis(80));
        for _ in 0..2 {
            l.fail("u");
        }
        assert!(l.locked("u").is_none());
        l.fail("u");
        assert!(l.locked("u").is_some());
        assert!(l.locked("other").is_none());
        std::thread::sleep(Duration::from_millis(100));
        assert!(l.locked("u").is_none());
        l.fail("u");
        l.success("u");
        l.fail("u");
        l.fail("u");
        assert!(l.locked("u").is_none());
    }
}
