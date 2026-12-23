//! ユーザー別設定とジョブ履歴の保存（SQLite、設計書 9.1 節）。

use crate::map::Link;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

/// エクスポートしたファイル 1 件。
#[derive(Debug, Clone, Serialize)]
pub struct ExportRecord {
    pub path: String,
    /// 書き出した対象（イメージ参照・ボリューム名）
    pub target: String,
    /// UNIX ミリ秒。同じパスの記録の新旧も、これで見分ける
    pub created_at: i64,
}

/// 実行設定の履歴 1 件。
#[derive(Debug, Clone)]
pub struct RunRecord {
    pub id: i64,
    /// UNIX ミリ秒
    pub used_at: i64,
    pub json: String,
}

/// 実行設定の履歴を残す件数（ユーザーごと）。
pub const RUN_HISTORY_MAX: i64 = 50;

pub struct Store {
    db: Mutex<Connection>,
}

#[derive(Debug, Clone, Serialize)]
pub struct JobRecord {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub started_at: i64,
    pub finished_at: i64,
    pub exit_code: Option<i64>,
    pub outcome: String,
    pub log: String,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS user_settings (sid TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS job_history (
  id TEXT PRIMARY KEY, sid TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
  started_at INTEGER NOT NULL, finished_at INTEGER NOT NULL, exit_code INTEGER,
  outcome TEXT NOT NULL, log TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS job_history_sid ON job_history (sid, finished_at DESC);
CREATE TABLE IF NOT EXISTS container_autostart (
  sid TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL, PRIMARY KEY (sid, name));
CREATE TABLE IF NOT EXISTS container_link (
  owner TEXT NOT NULL, source TEXT NOT NULL, target TEXT NOT NULL, port INTEGER NOT NULL, PRIMARY KEY (owner, source, target, port));
CREATE TABLE IF NOT EXISTS export_history (
  sid TEXT NOT NULL, kind TEXT NOT NULL, path TEXT NOT NULL, target TEXT NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (sid, kind, path));
CREATE TABLE IF NOT EXISTS run_template (sid TEXT NOT NULL, name TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (sid, name));
CREATE TABLE IF NOT EXISTS run_history (
  id INTEGER PRIMARY KEY AUTOINCREMENT, sid TEXT NOT NULL, json TEXT NOT NULL, used_at INTEGER NOT NULL, UNIQUE (sid, json));
CREATE TABLE IF NOT EXISTS autostart_delay (sid TEXT NOT NULL, name TEXT NOT NULL, sec INTEGER NOT NULL, PRIMARY KEY (sid, name));
";

impl Store {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        Self::init(Connection::open(path)?)
    }
    pub fn memory() -> rusqlite::Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }
    fn init(c: Connection) -> rusqlite::Result<Self> {
        c.execute_batch(SCHEMA)?;
        Ok(Self { db: Mutex::new(c) })
    }

    pub fn get_settings(&self, sid: &str) -> Option<String> {
        let c = self.db.lock().unwrap();
        c.query_row("SELECT json FROM user_settings WHERE sid = ?1", params![sid], |r| r.get(0)).ok()
    }
    pub fn put_settings(&self, sid: &str, json: &str) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT INTO user_settings (sid, json) VALUES (?1, ?2) ON CONFLICT(sid) DO UPDATE SET json = excluded.json",
            params![sid, json],
        )?;
        Ok(())
    }

    /// 自動起動するコンテナ名（起動順）。載っていないコンテナは手動起動。
    pub fn autostart(&self, sid: &str) -> Vec<String> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT name FROM container_autostart WHERE sid = ?1 ORDER BY position, name") else {
            return vec![];
        };
        st.query_map(params![sid], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }
    /// 自動起動の一覧を置き換える（並びが起動順）。
    pub fn set_autostart(&self, sid: &str, names: &[String]) -> rusqlite::Result<()> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM container_autostart WHERE sid = ?1", params![sid])?;
        for (i, n) in names.iter().enumerate() {
            tx.execute("INSERT OR IGNORE INTO container_autostart (sid, name, position) VALUES (?1, ?2, ?3)", params![sid, n, i as i64])?;
        }
        tx.commit()
    }

    /// 接続図に利用者が登録した通信（コンテナ名 → 接続先）。`owner` はユーザーと権限（管理者モードは別のコンテナのため）。
    pub fn links(&self, owner: &str) -> HashMap<String, Vec<Link>> {
        let c = self.db.lock().unwrap();
        let mut out: HashMap<String, Vec<Link>> = HashMap::new();
        let Ok(mut st) = c.prepare("SELECT source, target, port FROM container_link WHERE owner = ?1 ORDER BY source, target, port") else {
            return out;
        };
        let rows =
            st.query_map(params![owner], |r| Ok((r.get::<_, String>(0)?, Link { to: r.get(1)?, port: r.get(2)?, by: String::new() })));
        for (source, link) in rows.into_iter().flatten().flatten() {
            out.entry(source).or_default().push(link);
        }
        out
    }
    /// 1 つのコンテナの登録を置き換える。
    pub fn set_links(&self, owner: &str, source: &str, links: &[Link]) -> rusqlite::Result<()> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM container_link WHERE owner = ?1 AND source = ?2", params![owner, source])?;
        for l in links {
            tx.execute(
                "INSERT OR IGNORE INTO container_link (owner, source, target, port) VALUES (?1,?2,?3,?4)",
                params![owner, source, l.to, l.port],
            )?;
        }
        tx.commit()
    }

    /// 実行テンプレート `(名前, RunSpec の JSON)`。名前順。
    pub fn templates(&self, sid: &str) -> Vec<(String, String)> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT name, json FROM run_template WHERE sid = ?1 ORDER BY name") else {
            return vec![];
        };
        st.query_map(params![sid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default()
    }
    pub fn put_template(&self, sid: &str, name: &str, json: &str) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute("INSERT OR REPLACE INTO run_template (sid, name, json) VALUES (?1,?2,?3)", params![sid, name, json])?;
        Ok(())
    }
    pub fn remove_template(&self, sid: &str, name: &str) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute("DELETE FROM run_template WHERE sid = ?1 AND name = ?2", params![sid, name])?;
        Ok(())
    }

    /// 実行設定の履歴に足す。同じ内容は 1 件にまとめて日時だけ更新し、古いものは消す。
    pub fn add_run(&self, sid: &str, json: &str, used_at: i64) -> rusqlite::Result<()> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO run_history (sid, json, used_at) VALUES (?1,?2,?3) ON CONFLICT(sid, json) DO UPDATE SET used_at = excluded.used_at",
            params![sid, json, used_at],
        )?;
        tx.execute(
            "DELETE FROM run_history WHERE sid = ?1 AND id NOT IN
             (SELECT id FROM run_history WHERE sid = ?1 ORDER BY used_at DESC, id DESC LIMIT ?2)",
            params![sid, RUN_HISTORY_MAX],
        )?;
        tx.commit()
    }
    /// 新しい順。
    pub fn runs(&self, sid: &str) -> Vec<RunRecord> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT id, used_at, json FROM run_history WHERE sid = ?1 ORDER BY used_at DESC, id DESC") else {
            return vec![];
        };
        st.query_map(params![sid], |r| Ok(RunRecord { id: r.get(0)?, used_at: r.get(1)?, json: r.get(2)? }))
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
    }
    /// `id` が無ければ、そのユーザーの履歴をすべて消す。
    pub fn remove_runs(&self, sid: &str, id: Option<i64>) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute("DELETE FROM run_history WHERE sid = ?1 AND (?2 IS NULL OR id = ?2)", params![sid, id])?;
        Ok(())
    }

    /// 自動起動で、起動する前に待つ秒数（0 は載せない）。
    pub fn autostart_delays(&self, sid: &str) -> HashMap<String, u32> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT name, sec FROM autostart_delay WHERE sid = ?1") else {
            return HashMap::new();
        };
        st.query_map(params![sid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default()
    }
    pub fn set_autostart_delays(&self, sid: &str, delays: &HashMap<String, u32>) -> rusqlite::Result<()> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM autostart_delay WHERE sid = ?1", params![sid])?;
        for (n, sec) in delays.iter().filter(|(_, s)| **s > 0) {
            tx.execute("INSERT INTO autostart_delay (sid, name, sec) VALUES (?1,?2,?3)", params![sid, n, sec])?;
        }
        tx.commit()
    }

    /// 同じパスへの再エクスポートは上書き。
    pub fn add_export(&self, sid: &str, kind: &str, r: &ExportRecord) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO export_history (sid, kind, path, target, created_at) VALUES (?1,?2,?3,?4,?5)",
            params![sid, kind, r.path, r.target, r.created_at],
        )?;
        Ok(())
    }
    /// 新しい順。
    pub fn exports(&self, sid: &str, kind: &str) -> Vec<ExportRecord> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) =
            c.prepare("SELECT path, target, created_at FROM export_history WHERE sid = ?1 AND kind = ?2 ORDER BY created_at DESC, path")
        else {
            return vec![];
        };
        st.query_map(params![sid, kind], |r| Ok(ExportRecord { path: r.get(0)?, target: r.get(1)?, created_at: r.get(2)? }))
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
    }
    /// 読み取ったときの記録のままなら消す。その後に同じパスへ再エクスポートされた記録は残す。
    pub fn remove_export(&self, sid: &str, kind: &str, r: &ExportRecord) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "DELETE FROM export_history WHERE sid = ?1 AND kind = ?2 AND path = ?3 AND created_at = ?4",
            params![sid, kind, r.path, r.created_at],
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_job(&self, sid: &str, r: &JobRecord) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO job_history (id, sid, kind, title, started_at, finished_at, exit_code, outcome, log)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![r.id, sid, r.kind, r.title, r.started_at, r.finished_at, r.exit_code, r.outcome, r.log],
        )?;
        Ok(())
    }
    pub fn jobs(&self, sid: &str, limit: i64) -> Vec<JobRecord> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare(
            "SELECT id, kind, title, started_at, finished_at, exit_code, outcome, log FROM job_history
             WHERE sid = ?1 ORDER BY finished_at DESC LIMIT ?2",
        ) else {
            return vec![];
        };
        st.query_map(params![sid, limit], |r| {
            Ok(JobRecord {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                started_at: r.get(3)?,
                finished_at: r.get(4)?,
                exit_code: r.get(5)?,
                outcome: r.get(6)?,
                log: r.get(7)?,
            })
        })
        .map(|it| it.flatten().collect())
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_per_user() {
        let s = Store::memory().unwrap();
        assert!(s.get_settings("a").is_none());
        s.put_settings("a", "{\"theme\":\"dark\"}").unwrap();
        s.put_settings("a", "{\"theme\":\"light\"}").unwrap();
        assert_eq!(s.get_settings("a").unwrap(), "{\"theme\":\"light\"}");
        assert!(s.get_settings("b").is_none());
    }

    #[test]
    fn autostart_keeps_order_per_user() {
        let s = Store::memory().unwrap();
        assert!(s.autostart("a").is_empty());
        s.set_autostart("a", &["web".into(), "db".into(), "web".into()]).unwrap();
        assert_eq!(s.autostart("a"), ["web", "db"]);
        s.set_autostart("a", &["db".into()]).unwrap();
        assert_eq!(s.autostart("a"), ["db"]);
        assert!(s.autostart("b").is_empty());
    }

    #[test]
    fn runs_are_merged_limited_and_per_user() {
        let s = Store::memory().unwrap();
        s.add_run("b", "x", 1).unwrap();
        for i in 0..RUN_HISTORY_MAX + 5 {
            s.add_run("a", &format!("{i}"), i).unwrap();
        }
        let list = s.runs("a");
        assert_eq!(list.len() as i64, RUN_HISTORY_MAX);
        // 同じ内容は増えず、先頭に移る
        let last = list.last().unwrap().clone();
        s.add_run("a", &last.json, 1000).unwrap();
        let list = s.runs("a");
        assert_eq!((list.len() as i64, list[0].id), (RUN_HISTORY_MAX, last.id));
        // ほかのユーザーの履歴は消せない
        s.remove_runs("b", Some(last.id)).unwrap();
        assert_eq!(s.runs("a").len() as i64, RUN_HISTORY_MAX);
        s.remove_runs("a", Some(last.id)).unwrap();
        assert_eq!(s.runs("a").len() as i64, RUN_HISTORY_MAX - 1);
        s.remove_runs("a", None).unwrap();
        assert!(s.runs("a").is_empty());
        assert_eq!(s.runs("b").len(), 1);
    }

    #[test]
    fn jobs_are_per_user() {
        let s = Store::memory().unwrap();
        let r = JobRecord {
            id: "j1".into(),
            kind: "pull".into(),
            title: "nginx".into(),
            started_at: 1,
            finished_at: 2,
            exit_code: Some(0),
            outcome: "success".into(),
            log: "ok".into(),
        };
        s.add_job("a", &r).unwrap();
        assert_eq!(s.jobs("a", 10).len(), 1);
        assert!(s.jobs("b", 10).is_empty());
    }

    #[test]
    fn stale_export_record_does_not_delete_newer_one() {
        let s = Store::memory().unwrap();
        let old = ExportRecord { path: "/a.tar".into(), target: "data".into(), created_at: 1 };
        s.add_export("a", "volume", &old).unwrap();
        s.add_export("a", "volume", &ExportRecord { created_at: 2, ..old.clone() }).unwrap();
        s.remove_export("a", "volume", &old).unwrap();
        let now = s.exports("a", "volume");
        assert_eq!(now.len(), 1);
        s.remove_export("a", "volume", &now[0]).unwrap();
        assert!(s.exports("a", "volume").is_empty());
    }
}
