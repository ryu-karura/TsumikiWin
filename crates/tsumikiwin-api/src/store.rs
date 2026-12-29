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

/// スケジュールの実行記録を残す件数（スケジュールごと）。
pub const SCHEDULE_RUN_MAX: i64 = 30;

/// スケジュール 1 件。内容（`schedule::Spec`）は JSON で持つ。
#[derive(Debug, Clone)]
pub struct ScheduleRow {
    pub id: i64,
    pub json: String,
    /// 次回の予定（UNIX 秒）。無効・1 回だけの実行が済んだものは `None`
    pub next_run: Option<i64>,
}

/// スケジュールの実行記録 1 件。時刻は UNIX 秒。
#[derive(Debug, Clone, Serialize)]
pub struct ScheduleRun {
    pub started_at: i64,
    /// 実行中は 0
    pub finished_at: i64,
    pub trigger: String,
    /// `running` / `success` / `failure` / `cancelled` / `skipped` / `interrupted`
    pub outcome: String,
    pub message: String,
    /// 手順ごとの結果（`schedule::Item` の配列）
    pub items: serde_json::Value,
}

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
CREATE TABLE IF NOT EXISTS schedule (
  id INTEGER PRIMARY KEY AUTOINCREMENT, sid TEXT NOT NULL, json TEXT NOT NULL, next_run INTEGER);
CREATE TABLE IF NOT EXISTS schedule_run (
  id INTEGER PRIMARY KEY AUTOINCREMENT, schedule_id INTEGER NOT NULL, started_at INTEGER NOT NULL, finished_at INTEGER NOT NULL,
  trigger TEXT NOT NULL, outcome TEXT NOT NULL, message TEXT NOT NULL, items TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS schedule_seen (schedule_id INTEGER NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (schedule_id, key));
CREATE INDEX IF NOT EXISTS schedule_run_schedule ON schedule_run (schedule_id, id DESC);
-- 前回の終了時に実行中だったもの（結果は分からない）
UPDATE schedule_run SET outcome = 'interrupted', message = 'TsumikiWin が終了したため、結果を確認できません' WHERE outcome = 'running';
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
    /// 渡した項目だけを変える（値が null の項目は消す）。1 つの SQL で行い、同時に保存したほかの項目を消さない。
    pub fn patch_settings(&self, sid: &str, json: &str) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT INTO user_settings (sid, json) VALUES (?1, json_patch('{}', ?2)) ON CONFLICT(sid) DO UPDATE SET json = json_patch(json, ?2)",
            params![sid, json],
        )?;
        Ok(())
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

    /// 自動起動の 1 件を追加（末尾に置く）か削除する。読み取りと書き込みを同じロックで行い、同時の切り替えを失わない。
    /// 追加すると `max` 件を超える場合は、何も変えずに `None`。
    pub fn set_autostart_one(&self, sid: &str, name: &str, enabled: bool, max: usize) -> rusqlite::Result<Option<Vec<String>>> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM container_autostart WHERE sid = ?1 AND name = ?2", params![sid, name])?;
        if enabled {
            tx.execute(
                "INSERT INTO container_autostart (sid, name, position) \
                 SELECT ?1, ?2, COALESCE(MAX(position) + 1, 0) FROM container_autostart WHERE sid = ?1",
                params![sid, name],
            )?;
        }
        let names = tx
            .prepare("SELECT name FROM container_autostart WHERE sid = ?1 ORDER BY position, name")?
            .query_map(params![sid], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        if enabled && names.len() > max {
            return Ok(None);
        }
        tx.commit()?;
        Ok(Some(names))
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

    pub fn schedules(&self, sid: &str) -> Vec<ScheduleRow> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT id, json, next_run FROM schedule WHERE sid = ?1 ORDER BY id") else {
            return vec![];
        };
        st.query_map(params![sid], |r| Ok(ScheduleRow { id: r.get(0)?, json: r.get(1)?, next_run: r.get(2)? }))
            .map(|it| it.flatten().collect())
            .unwrap_or_default()
    }
    pub fn add_schedule(&self, sid: &str, json: &str, next_run: Option<i64>) -> rusqlite::Result<i64> {
        let c = self.db.lock().unwrap();
        c.execute("INSERT INTO schedule (sid, json, next_run) VALUES (?1,?2,?3)", params![sid, json, next_run])?;
        Ok(c.last_insert_rowid())
    }
    /// そのユーザーのスケジュールでなければ `false`。
    pub fn set_schedule(&self, sid: &str, id: i64, json: &str, next_run: Option<i64>) -> rusqlite::Result<bool> {
        let c = self.db.lock().unwrap();
        Ok(c.execute("UPDATE schedule SET json = ?3, next_run = ?4 WHERE sid = ?1 AND id = ?2", params![sid, id, json, next_run])? > 0)
    }
    /// 実行記録も消す。
    pub fn remove_schedule(&self, sid: &str, id: i64) -> rusqlite::Result<bool> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        let found = tx.execute("DELETE FROM schedule WHERE sid = ?1 AND id = ?2", params![sid, id])? > 0;
        if found {
            tx.execute("DELETE FROM schedule_run WHERE schedule_id = ?1", params![id])?;
            tx.execute("DELETE FROM schedule_seen WHERE schedule_id = ?1", params![id])?;
        }
        tx.commit()?;
        Ok(found)
    }
    /// 予定の時刻を過ぎたスケジュールがあるか（全ユーザー）。
    pub fn schedule_due(&self, now: i64) -> bool {
        let c = self.db.lock().unwrap();
        c.query_row("SELECT EXISTS (SELECT 1 FROM schedule WHERE next_run <= ?1)", params![now], |r| r.get(0)).unwrap_or(false)
    }
    /// 予定 `due` を引き受けて次回に進める。読み取った後に変更・削除されていれば `false`（実行しない）。
    pub fn claim_schedule(&self, row: &ScheduleRow, next_run: Option<i64>) -> rusqlite::Result<bool> {
        let c = self.db.lock().unwrap();
        let n = c.execute(
            "UPDATE schedule SET next_run = ?4 WHERE id = ?1 AND json = ?2 AND next_run = ?3",
            params![row.id, row.json, row.next_run, next_run],
        )?;
        Ok(n > 0)
    }

    /// 「変化の確認」で前回見た値（出力のハッシュ）。
    pub fn schedule_seen(&self, id: i64, key: &str) -> Option<String> {
        let c = self.db.lock().unwrap();
        c.query_row("SELECT value FROM schedule_seen WHERE schedule_id = ?1 AND key = ?2", params![id, key], |r| r.get(0)).ok()
    }
    /// 実行中に削除されたスケジュールの分は残さない。
    pub fn set_schedule_seen(&self, id: i64, key: &str, value: &str) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT OR REPLACE INTO schedule_seen (schedule_id, key, value) SELECT id, ?2, ?3 FROM schedule WHERE id = ?1",
            params![id, key, value],
        )?;
        Ok(())
    }

    /// 実行記録を足して ID を返す。古いものは消す。
    pub fn add_schedule_run(&self, schedule_id: i64, r: &ScheduleRun) -> rusqlite::Result<i64> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        tx.execute(
            "INSERT INTO schedule_run (schedule_id, started_at, finished_at, trigger, outcome, message, items) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![schedule_id, r.started_at, r.finished_at, r.trigger, r.outcome, r.message, r.items.to_string()],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "DELETE FROM schedule_run WHERE schedule_id = ?1 AND id NOT IN
             (SELECT id FROM schedule_run WHERE schedule_id = ?1 ORDER BY id DESC LIMIT ?2)",
            params![schedule_id, SCHEDULE_RUN_MAX],
        )?;
        tx.commit()?;
        Ok(id)
    }
    pub fn finish_schedule_run(&self, id: i64, r: &ScheduleRun) -> rusqlite::Result<()> {
        let c = self.db.lock().unwrap();
        c.execute(
            "UPDATE schedule_run SET finished_at = ?2, outcome = ?3, message = ?4, items = ?5 WHERE id = ?1",
            params![id, r.finished_at, r.outcome, r.message, r.items.to_string()],
        )?;
        Ok(())
    }
    /// 新しい順。
    pub fn schedule_runs(&self, schedule_id: i64, limit: i64) -> Vec<ScheduleRun> {
        let c = self.db.lock().unwrap();
        let Ok(mut st) = c.prepare(
            "SELECT started_at, finished_at, trigger, outcome, message, items FROM schedule_run WHERE schedule_id = ?1 ORDER BY id DESC LIMIT ?2",
        ) else {
            return vec![];
        };
        st.query_map(params![schedule_id, limit], |r| {
            Ok(ScheduleRun {
                started_at: r.get(0)?,
                finished_at: r.get(1)?,
                trigger: r.get(2)?,
                outcome: r.get(3)?,
                message: r.get(4)?,
                items: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
            })
        })
        .map(|it| it.flatten().collect())
        .unwrap_or_default()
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

/// 接続先ごとの記録の量（`docs/STORAGE.md` 2.1 節）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub jobs: i64,
    pub runs: i64,
    pub exports: i64,
    pub links: i64,
    /// 記録の文字列の長さの合計
    pub bytes: i64,
    /// 最後に記録した時刻（UNIX 秒）。通信だけなら 0
    pub last_used: i64,
}

/// 削除する記録の種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataKind {
    Jobs,
    Runs,
    Exports,
    Links,
}

impl Store {
    /// `sid` のユーザーの記録の量。キーは `Session::scope`。
    pub fn usage(&self, sid: &str) -> rusqlite::Result<std::collections::BTreeMap<String, Usage>> {
        let c = self.db.lock().unwrap();
        let mut out = std::collections::BTreeMap::<String, Usage>::new();
        type Set = fn(&mut Usage, i64);
        let queries: [(&str, Set); 4] = [
            (
                "SELECT sid, COUNT(*), SUM(LENGTH(CAST(title AS BLOB)) + LENGTH(CAST(log AS BLOB))), MAX(finished_at) FROM job_history GROUP BY sid",
                |u, n| u.jobs += n,
            ),
            ("SELECT sid, COUNT(*), SUM(LENGTH(CAST(json AS BLOB))), MAX(used_at) FROM run_history GROUP BY sid", |u, n| u.runs += n),
            (
                "SELECT sid, COUNT(*), SUM(LENGTH(CAST(path AS BLOB)) + LENGTH(CAST(target AS BLOB))), MAX(created_at) FROM export_history GROUP BY sid",
                |u, n| u.exports += n,
            ),
            (
                "SELECT owner, COUNT(*), SUM(LENGTH(CAST(source AS BLOB)) + LENGTH(CAST(target AS BLOB))), 0 FROM container_link GROUP BY owner",
                |u, n| u.links += n,
            ),
        ];
        for (i, (sql, add)) in queries.into_iter().enumerate() {
            let mut st = c.prepare(sql)?;
            let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)))?;
            for row in rows {
                let (key, n, bytes, last) = row?;
                // 通信のキーは、末尾に権限（管理者モードか）が付く
                let scope = if i == 3 { key.rsplit_once('|').map_or(key.as_str(), |(s, _)| s) } else { &key };
                if scope != sid && !scope.strip_prefix(sid).is_some_and(|rest| rest.starts_with('|')) {
                    continue;
                }
                let u = out.entry(scope.to_string()).or_default();
                add(u, n);
                u.bytes += bytes;
                u.last_used = u.last_used.max(last);
            }
        }
        Ok(out)
    }

    /// 1 つの接続先の記録を種類ごとに消し、消した件数を返す。
    pub fn remove_data(&self, scope: &str, kinds: &[DataKind]) -> rusqlite::Result<usize> {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction()?;
        let mut n = 0;
        for k in kinds {
            n += match k {
                DataKind::Jobs => tx.execute("DELETE FROM job_history WHERE sid = ?1", params![scope])?,
                DataKind::Runs => tx.execute("DELETE FROM run_history WHERE sid = ?1", params![scope])?,
                DataKind::Exports => tx.execute("DELETE FROM export_history WHERE sid = ?1", params![scope])?,
                DataKind::Links => {
                    tx.execute("DELETE FROM container_link WHERE owner IN (?1 || '|true', ?1 || '|false')", params![scope])?
                }
            };
        }
        tx.commit()?;
        Ok(n)
    }

    /// 消した分だけファイルを小さくする。
    pub fn compact(&self) -> rusqlite::Result<()> {
        self.db.lock().unwrap().execute_batch("VACUUM")
    }

    /// データベースの大きさ（バイト）。
    pub fn file_bytes(&self) -> i64 {
        let c = self.db.lock().unwrap();
        let get = |p: &str| c.query_row(&format!("PRAGMA {p}"), [], |r| r.get::<_, i64>(0)).unwrap_or(0);
        get("page_count") * get("page_size")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autostart_switches_do_not_overwrite_each_other() {
        let store = std::sync::Arc::new(Store::memory().unwrap());
        std::thread::scope(|t| {
            for i in 0..16 {
                let store = store.clone();
                t.spawn(move || store.set_autostart_one("sid", &format!("c{i}"), true, 500).unwrap());
            }
        });
        assert_eq!(store.autostart("sid").len(), 16);
        assert_eq!(store.set_autostart_one("sid", "extra", true, 16).unwrap(), None);
        assert_eq!(store.set_autostart_one("sid", "c0", false, 16).unwrap().unwrap().len(), 15);
    }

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
    fn data_is_counted_and_removed_per_target() {
        let s = Store::memory().unwrap();
        let link = Link { to: "db".into(), port: 5432, by: String::new() };
        let remote = "S-1|ssh:me@srv|podman";
        s.add_run("S-1", "{}", 5).unwrap();
        s.add_run(remote, "{}", 7).unwrap();
        s.add_export(remote, "volume", &ExportRecord { path: "/a".into(), target: "b".into(), created_at: 9 }).unwrap();
        s.set_links(&format!("{remote}|false"), "web", std::slice::from_ref(&link)).unwrap();
        s.set_links(&format!("{remote}|true"), "web", std::slice::from_ref(&link)).unwrap();
        // SID の前方が同じだけの別のユーザー
        s.add_run("S-10", "{}", 5).unwrap();
        let u = s.usage("S-1").unwrap();
        assert_eq!(u.keys().collect::<Vec<_>>(), ["S-1", remote]);
        assert_eq!(u[remote], Usage { jobs: 0, runs: 1, exports: 1, links: 2, bytes: 15, last_used: 9 });
        assert_eq!(s.remove_data(remote, &[DataKind::Runs, DataKind::Links]).unwrap(), 3);
        s.compact().unwrap();
        let u = s.usage("S-1").unwrap();
        assert_eq!((u[remote].runs, u[remote].links, u[remote].exports, u["S-1"].runs), (0, 0, 1, 1));
        assert_eq!(s.usage("S-10").unwrap()["S-10"].runs, 1);
        assert!(s.file_bytes() > 0);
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
