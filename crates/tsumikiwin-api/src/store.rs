//! 設定と記録の保存（SQLite）。共通のデータベースと、接続ごとのデータベースに分ける（`docs/STORAGE.md` 2 章）。
//!
//! 接続ごとの関数の `scope` は `Session::scope` の値。この PC なら SID、SSH 接続先なら `<SID>|<接続の ID>|<コマンド>`。

use crate::map::Link;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tsumikiwin_shared::JOB_HISTORY_MAX;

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

/// 実行設定の履歴を残す件数（接続とコマンドの組ごと）。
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

/// 台帳の 1 行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRow {
    pub id: i64,
    /// この PC か（そうでなければ SSH 接続先）
    pub local: bool,
    /// `user@host:port`。この PC は空
    pub label: String,
    /// 登録の内容（JSON）。この PC と、移行した「登録なし」の接続は空
    pub json: String,
    /// 「接続先」に登録があるか
    pub registered: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Db(#[from] rusqlite::Error),
    #[error("{path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
    #[error("接続が見つかりません。削除された可能性があります")]
    NotFound,
    #[error("使用中のため削除できません。少し待ってからやり直してください")]
    Busy,
    #[error("{0} は、新しい版の TsumikiWin で作られています。TsumikiWin を更新してください")]
    Newer(PathBuf),
    #[error("記録の件数が合いません（{table}：元 {from} 件、移した後 {to} 件）")]
    Mismatch { table: &'static str, from: i64, to: i64 },
}

pub type Result<T> = std::result::Result<T, StoreError>;

type Db = Arc<Mutex<Connection>>;

pub struct Store {
    common: Mutex<Connection>,
    /// 接続ごとのフォルダを置く場所。`None` はメモリだけ（テスト）
    dir: Option<PathBuf>,
    open: Mutex<HashMap<i64, Db>>,
    /// 開けないことを記録した接続（同じ警告を繰り返さない）
    failed: Mutex<HashSet<i64>>,
}

/// `scope` を、SID・SSH 接続先の ID・コマンドに分ける。
fn parse_scope(scope: &str) -> (&str, Option<i64>, &str) {
    let mut it = scope.splitn(3, '|');
    let sid = it.next().unwrap_or("");
    match (it.next(), it.next()) {
        // 数字でなければ、どの接続とも一致しない ID にする（この PC の記録に混ぜない）
        (Some(id), Some(engine)) => (sid, Some(id.parse().unwrap_or(-1)), engine),
        (Some(_), None) => (sid, Some(-1), ""),
        _ => (sid, None, "wslc"),
    }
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

/// データベースの形の版（`PRAGMA user_version`）。0 は、分ける前の形か、作ったばかりのもの。
pub(crate) const VERSION: i64 = 1;

pub(crate) const COMMON_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS user_settings (sid TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS run_template (sid TEXT NOT NULL, name TEXT NOT NULL, json TEXT NOT NULL, PRIMARY KEY (sid, name));
CREATE TABLE IF NOT EXISTS connection (
  id INTEGER PRIMARY KEY AUTOINCREMENT, sid TEXT NOT NULL, kind TEXT NOT NULL CHECK (kind IN ('local', 'ssh')),
  label TEXT NOT NULL, json TEXT NOT NULL, registered INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS unattended (sid TEXT PRIMARY KEY, enabled_at INTEGER NOT NULL);
CREATE UNIQUE INDEX IF NOT EXISTS connection_local ON connection (sid) WHERE kind = 'local';
CREATE INDEX IF NOT EXISTS connection_sid ON connection (sid, id);
PRAGMA user_version = 1;
";

pub(crate) const DATA_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS job_history (
  id TEXT PRIMARY KEY, engine TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
  started_at INTEGER NOT NULL, finished_at INTEGER NOT NULL, exit_code INTEGER,
  outcome TEXT NOT NULL, log TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS job_history_engine ON job_history (engine, finished_at DESC);
CREATE TABLE IF NOT EXISTS run_history (
  id INTEGER PRIMARY KEY AUTOINCREMENT, engine TEXT NOT NULL, json TEXT NOT NULL, used_at INTEGER NOT NULL, UNIQUE (engine, json));
CREATE TABLE IF NOT EXISTS export_history (
  engine TEXT NOT NULL, kind TEXT NOT NULL, path TEXT NOT NULL, target TEXT NOT NULL, created_at INTEGER NOT NULL,
  PRIMARY KEY (engine, kind, path));
CREATE TABLE IF NOT EXISTS container_link (
  engine TEXT NOT NULL, elevated INTEGER NOT NULL, source TEXT NOT NULL, target TEXT NOT NULL, port INTEGER NOT NULL,
  PRIMARY KEY (engine, elevated, source, target, port));
CREATE TABLE IF NOT EXISTS container_autostart (name TEXT PRIMARY KEY, position INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS autostart_delay (name TEXT PRIMARY KEY, sec INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS schedule (id INTEGER PRIMARY KEY AUTOINCREMENT, json TEXT NOT NULL, next_run INTEGER);
CREATE TABLE IF NOT EXISTS schedule_run (
  id INTEGER PRIMARY KEY AUTOINCREMENT, schedule_id INTEGER NOT NULL, started_at INTEGER NOT NULL, finished_at INTEGER NOT NULL,
  trigger TEXT NOT NULL, outcome TEXT NOT NULL, message TEXT NOT NULL, items TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS schedule_seen (schedule_id INTEGER NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY (schedule_id, key));
CREATE INDEX IF NOT EXISTS schedule_run_schedule ON schedule_run (schedule_id, id DESC);
-- 前回の終了時に実行中だったもの（結果は分からない）
UPDATE schedule_run SET outcome = 'interrupted', message = 'TsumikiWin が終了したため、結果を確認できません' WHERE outcome = 'running';
PRAGMA user_version = 1;
";

pub(crate) fn version(c: &Connection) -> rusqlite::Result<i64> {
    c.query_row("PRAGMA user_version", [], |r| r.get(0))
}

pub(crate) fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> StoreError + '_ {
    |source| StoreError::Io { path: path.into(), source }
}

fn pragma(c: &Connection, name: &str) -> i64 {
    c.query_row(&format!("PRAGMA {name}"), [], |r| r.get(0)).unwrap_or(0)
}

fn size(c: &Connection) -> i64 {
    pragma(c, "page_count") * pragma(c, "page_size")
}

/// データベースを詰め直し、ファイルを小さくする。失敗しても記録は使えるため、警告だけにする。
fn vacuum(c: &Connection) {
    if let Err(e) = c.execute_batch("VACUUM") {
        tracing::warn!("データベースを詰め直せません: {e}");
    }
}

/// 空きがこの大きさ（バイト）以上で、全体の 4 分の 1 以上なら詰め直す。
const VACUUM_MIN_FREE: i64 = 1024 * 1024;

fn vacuum_if_sparse(c: &Connection) {
    let free = pragma(c, "freelist_count");
    if free * pragma(c, "page_size") >= VACUUM_MIN_FREE && free * 4 >= pragma(c, "page_count") {
        vacuum(c);
    }
}

/// 上限を超えた古いジョブの履歴を、コマンドごとに消す。消した件数を返す。
fn trim_jobs(c: &Connection) -> rusqlite::Result<usize> {
    c.execute(
        "DELETE FROM job_history WHERE rowid IN (SELECT id FROM
         (SELECT rowid AS id, ROW_NUMBER() OVER (PARTITION BY engine ORDER BY finished_at DESC, rowid DESC) AS n FROM job_history) WHERE n > ?1)",
        params![JOB_HISTORY_MAX as i64],
    )
}

impl Store {
    /// `db` は共通のデータベース、`dir` は接続ごとのフォルダを置く場所。以前の形なら、先に移す。
    pub fn open(db: &Path, dir: &Path) -> Result<Self> {
        crate::migrate::run(db, dir)?;
        Self::init(Connection::open(db)?, Some(dir.into()))
    }
    pub fn memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }
    fn init(c: Connection, dir: Option<PathBuf>) -> Result<Self> {
        c.execute_batch(COMMON_SCHEMA)?;
        Ok(Self { common: Mutex::new(c), dir, open: Default::default(), failed: Default::default() })
    }

    // ---------- 接続の台帳 ----------

    /// `sid` のユーザーの接続（この PC を含む）。登録した順。
    pub fn connections(&self, sid: &str) -> Result<Vec<ConnectionRow>> {
        self.local_id(sid)?;
        let c = self.common.lock().unwrap();
        let mut st =
            c.prepare("SELECT id, kind = 'local', label, json, registered FROM connection WHERE sid = ?1 ORDER BY kind <> 'local', id")?;
        let rows = st.query_map(params![sid], |r| {
            Ok(ConnectionRow { id: r.get(0)?, local: r.get(1)?, label: r.get(2)?, json: r.get(3)?, registered: r.get(4)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    /// この PC の接続。無ければ作る。
    fn local_id(&self, sid: &str) -> Result<i64> {
        let c = self.common.lock().unwrap();
        let find = || c.query_row("SELECT id FROM connection WHERE sid = ?1 AND kind = 'local'", params![sid], |r| r.get(0)).optional();
        if let Some(id) = find()? {
            return Ok(id);
        }
        c.execute("INSERT INTO connection (sid, kind, label, json, registered) VALUES (?1, 'local', '', '', 1)", params![sid])?;
        Ok(c.last_insert_rowid())
    }
    pub fn add_connection(&self, sid: &str, label: &str, json: &str) -> Result<i64> {
        let c = self.common.lock().unwrap();
        c.execute("INSERT INTO connection (sid, kind, label, json, registered) VALUES (?1, 'ssh', ?2, ?3, 1)", params![sid, label, json])?;
        Ok(c.last_insert_rowid())
    }
    /// 登録の内容を変える。そのユーザーの登録でなければ `false`。
    pub fn set_connection(&self, sid: &str, id: i64, label: &str, json: &str) -> Result<bool> {
        let c = self.common.lock().unwrap();
        let sql = "UPDATE connection SET label = ?3, json = ?4 WHERE sid = ?1 AND id = ?2 AND kind = 'ssh' AND registered";
        Ok(c.execute(sql, params![sid, id, label, json])? > 0)
    }
    /// 登録だけを消し、記録は「登録なし」として残す。
    pub fn unregister_connection(&self, sid: &str, id: i64) -> Result<bool> {
        let c = self.common.lock().unwrap();
        Ok(c.execute("UPDATE connection SET registered = 0 WHERE sid = ?1 AND id = ?2 AND kind = 'ssh' AND registered", params![sid, id])?
            > 0)
    }
    /// SSH 接続先を、記録のフォルダごと消す。
    pub fn delete_connection(&self, sid: &str, id: i64) -> Result<()> {
        // 消し終わるまで `open` を持ち、ほかの処理が開き直すのを防ぐ
        let mut open = self.open.lock().unwrap();
        self.owned(sid, id)?;
        if let Some(db) = open.remove(&id) {
            match Arc::try_unwrap(db) {
                Ok(db) => drop(db),
                Err(db) => {
                    open.insert(id, db);
                    return Err(StoreError::Busy);
                }
            }
        }
        if let Some(dir) = self.dir.as_ref().map(|d| d.join(id.to_string())).filter(|d| d.exists()) {
            std::fs::remove_dir_all(&dir).map_err(io_error(&dir))?;
        }
        self.common.lock().unwrap().execute("DELETE FROM connection WHERE sid = ?1 AND id = ?2 AND kind = 'ssh'", params![sid, id])?;
        Ok(())
    }
    /// `sid` のユーザーの SSH 接続先か。
    fn owned(&self, sid: &str, id: i64) -> Result<()> {
        let c = self.common.lock().unwrap();
        let found =
            c.query_row("SELECT 1 FROM connection WHERE sid = ?1 AND id = ?2 AND kind = 'ssh'", params![sid, id], |_| Ok(())).optional()?;
        found.ok_or(StoreError::NotFound)
    }

    // ---------- サインインしていない間の動作 ----------

    pub fn unattended(&self, sid: &str) -> bool {
        self.common
            .lock()
            .unwrap()
            .query_row("SELECT EXISTS (SELECT 1 FROM unattended WHERE sid = ?1)", params![sid], |r| r.get(0))
            .unwrap_or(false)
    }
    /// 有効にしたユーザーの SID（有効にした順）。
    pub fn unattended_users(&self) -> Vec<String> {
        let c = self.common.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT sid FROM unattended ORDER BY enabled_at, sid") else { return vec![] };
        st.query_map([], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
    }
    /// `enabled_at` は有効にした時刻。`None` で無効にする。
    pub fn set_unattended(&self, sid: &str, enabled_at: Option<i64>) -> Result<()> {
        let c = self.common.lock().unwrap();
        match enabled_at {
            Some(t) => c.execute("INSERT OR REPLACE INTO unattended (sid, enabled_at) VALUES (?1, ?2)", params![sid, t])?,
            None => c.execute("DELETE FROM unattended WHERE sid = ?1", params![sid])?,
        };
        Ok(())
    }

    // ---------- 接続ごとのデータベース ----------

    fn db(&self, sid: &str, id: Option<i64>) -> Result<Db> {
        let key = match id {
            Some(id) => id,
            None => self.local_id(sid)?,
        };
        let mut open = self.open.lock().unwrap();
        if id.is_some() {
            self.owned(sid, key)?;
        }
        if let Some(db) = open.get(&key) {
            return Ok(db.clone());
        }
        let db = self.open_file(key).inspect_err(|e| {
            if self.failed.lock().unwrap().insert(key) {
                tracing::error!("接続 {key} のデータベースを開けません: {e}");
            }
        })?;
        self.failed.lock().unwrap().remove(&key);
        let db = Arc::new(Mutex::new(db));
        open.insert(key, db.clone());
        Ok(db)
    }
    fn open_file(&self, id: i64) -> Result<Connection> {
        let Some(dir) = self.dir.as_ref().map(|d| d.join(id.to_string())) else {
            let c = Connection::open_in_memory()?;
            c.execute_batch(DATA_SCHEMA)?;
            return Ok(c);
        };
        std::fs::create_dir_all(&dir).map_err(io_error(&dir))?;
        let c = open_data(&dir.join(DATA_FILE))?;
        // 上限を設ける前の版でたまった分を消す。消せなくても、記録は使える
        match trim_jobs(&c) {
            Ok(0) => {}
            Ok(n) => {
                tracing::info!("接続 {id} の古いジョブの履歴を {n} 件削除しました");
                vacuum_if_sparse(&c);
            }
            Err(e) => tracing::warn!("接続 {id} の古いジョブの履歴を削除できません: {e}"),
        }
        Ok(c)
    }
    /// `scope` のデータベースを使う。`f` の 2 つ目の引数はコマンド。
    fn with<T>(&self, scope: &str, f: impl FnOnce(&mut Connection, &str) -> rusqlite::Result<T>) -> Result<T> {
        let (sid, id, engine) = parse_scope(scope);
        let db = self.db(sid, id)?;
        let mut c = db.lock().unwrap();
        Ok(f(&mut c, engine)?)
    }
    /// 読めなければ空にする。画面に出す一覧は、先に [`Store::ready`] で確かめる。
    fn read<T: Default>(&self, scope: &str, f: impl FnOnce(&mut Connection, &str) -> rusqlite::Result<T>) -> T {
        self.with(scope, f).unwrap_or_default()
    }
    /// `scope` のデータベースを開けるか。開けないときに、記録が無いように見せないため。
    pub fn ready(&self, scope: &str) -> Result<()> {
        self.with(scope, |_, _| Ok(()))
    }

    // ---------- 共通 ----------

    pub fn get_settings(&self, sid: &str) -> Option<String> {
        let c = self.common.lock().unwrap();
        c.query_row("SELECT json FROM user_settings WHERE sid = ?1", params![sid], |r| r.get(0)).ok()
    }
    /// 渡した項目だけを変える（値が null の項目は消す）。1 つの SQL で行い、同時に保存したほかの項目を消さない。
    pub fn patch_settings(&self, sid: &str, json: &str) -> Result<()> {
        let c = self.common.lock().unwrap();
        c.execute(
            "INSERT INTO user_settings (sid, json) VALUES (?1, json_patch('{}', ?2)) ON CONFLICT(sid) DO UPDATE SET json = json_patch(json, ?2)",
            params![sid, json],
        )?;
        Ok(())
    }
    pub fn put_settings(&self, sid: &str, json: &str) -> Result<()> {
        let c = self.common.lock().unwrap();
        c.execute(
            "INSERT INTO user_settings (sid, json) VALUES (?1, ?2) ON CONFLICT(sid) DO UPDATE SET json = excluded.json",
            params![sid, json],
        )?;
        Ok(())
    }

    /// 実行テンプレート `(名前, RunSpec の JSON)`。名前順。
    pub fn templates(&self, sid: &str) -> Vec<(String, String)> {
        let c = self.common.lock().unwrap();
        let Ok(mut st) = c.prepare("SELECT name, json FROM run_template WHERE sid = ?1 ORDER BY name") else {
            return vec![];
        };
        st.query_map(params![sid], |r| Ok((r.get(0)?, r.get(1)?))).map(|it| it.flatten().collect()).unwrap_or_default()
    }
    pub fn put_template(&self, sid: &str, name: &str, json: &str) -> Result<()> {
        let c = self.common.lock().unwrap();
        c.execute("INSERT OR REPLACE INTO run_template (sid, name, json) VALUES (?1,?2,?3)", params![sid, name, json])?;
        Ok(())
    }
    pub fn remove_template(&self, sid: &str, name: &str) -> Result<()> {
        let c = self.common.lock().unwrap();
        c.execute("DELETE FROM run_template WHERE sid = ?1 AND name = ?2", params![sid, name])?;
        Ok(())
    }

    // ---------- 自動起動（この PC だけ。`scope` は SID） ----------

    /// 自動起動するコンテナ名（起動順）。載っていないコンテナは手動起動。
    pub fn autostart(&self, scope: &str) -> Vec<String> {
        self.read(scope, |c, _| autostart_names(c))
    }
    /// 自動起動の一覧を置き換える（並びが起動順）。
    pub fn set_autostart(&self, scope: &str, names: &[String]) -> Result<()> {
        self.with(scope, |c, _| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM container_autostart", [])?;
            for (i, n) in names.iter().enumerate() {
                tx.execute("INSERT OR IGNORE INTO container_autostart (name, position) VALUES (?1, ?2)", params![n, i as i64])?;
            }
            tx.commit()
        })
    }
    /// 自動起動の 1 件を追加（末尾に置く）か削除する。読み取りと書き込みを同じロックで行い、同時の切り替えを失わない。
    /// 追加すると `max` 件を超える場合は、何も変えずに `None`。
    pub fn set_autostart_one(&self, scope: &str, name: &str, enabled: bool, max: usize) -> Result<Option<Vec<String>>> {
        self.with(scope, |c, _| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM container_autostart WHERE name = ?1", params![name])?;
            if enabled {
                tx.execute(
                    "INSERT INTO container_autostart (name, position) SELECT ?1, COALESCE(MAX(position) + 1, 0) FROM container_autostart",
                    params![name],
                )?;
            }
            let names = autostart_names(&tx)?;
            if enabled && names.len() > max {
                return Ok(None);
            }
            tx.commit()?;
            Ok(Some(names))
        })
    }
    /// 自動起動で、起動する前に待つ秒数（0 は載せない）。
    pub fn autostart_delays(&self, scope: &str) -> HashMap<String, u32> {
        self.read(scope, |c, _| {
            c.prepare("SELECT name, sec FROM autostart_delay")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect()
        })
    }
    pub fn set_autostart_delays(&self, scope: &str, delays: &HashMap<String, u32>) -> Result<()> {
        self.with(scope, |c, _| {
            let tx = c.transaction()?;
            tx.execute("DELETE FROM autostart_delay", [])?;
            for (n, sec) in delays.iter().filter(|(_, s)| **s > 0) {
                tx.execute("INSERT INTO autostart_delay (name, sec) VALUES (?1,?2)", params![n, sec])?;
            }
            tx.commit()
        })
    }

    // ---------- スケジュール（この PC だけ。`scope` は SID） ----------

    pub fn schedules(&self, scope: &str) -> Vec<ScheduleRow> {
        self.read(scope, |c, _| {
            c.prepare("SELECT id, json, next_run FROM schedule ORDER BY id")?
                .query_map([], |r| Ok(ScheduleRow { id: r.get(0)?, json: r.get(1)?, next_run: r.get(2)? }))?
                .collect()
        })
    }
    pub fn add_schedule(&self, scope: &str, json: &str, next_run: Option<i64>) -> Result<i64> {
        self.with(scope, |c, _| {
            c.execute("INSERT INTO schedule (json, next_run) VALUES (?1,?2)", params![json, next_run])?;
            Ok(c.last_insert_rowid())
        })
    }
    /// 無ければ `false`。
    pub fn set_schedule(&self, scope: &str, id: i64, json: &str, next_run: Option<i64>) -> Result<bool> {
        self.with(scope, |c, _| {
            Ok(c.execute("UPDATE schedule SET json = ?2, next_run = ?3 WHERE id = ?1", params![id, json, next_run])? > 0)
        })
    }
    /// 実行記録も消す。
    pub fn remove_schedule(&self, scope: &str, id: i64) -> Result<bool> {
        self.with(scope, |c, _| {
            let tx = c.transaction()?;
            let found = tx.execute("DELETE FROM schedule WHERE id = ?1", params![id])? > 0;
            tx.execute("DELETE FROM schedule_run WHERE schedule_id = ?1", params![id])?;
            tx.execute("DELETE FROM schedule_seen WHERE schedule_id = ?1", params![id])?;
            tx.commit()?;
            Ok(found)
        })
    }
    /// 予定の時刻を過ぎたスケジュールがあるユーザーの SID。開けないデータベースは飛ばす。
    pub fn schedule_due(&self, now: i64) -> Vec<String> {
        let sids: Vec<String> = {
            let c = self.common.lock().unwrap();
            let Ok(mut st) = c.prepare("SELECT sid FROM connection WHERE kind = 'local'") else { return vec![] };
            st.query_map([], |r| r.get(0)).map(|it| it.flatten().collect()).unwrap_or_default()
        };
        let due = |sid: &String| {
            self.read(sid, |c, _| c.query_row("SELECT EXISTS (SELECT 1 FROM schedule WHERE next_run <= ?1)", params![now], |r| r.get(0)))
        };
        sids.into_iter().filter(due).collect()
    }
    /// 予定 `due` を引き受けて次回に進める。読み取った後に変更・削除されていれば `false`（実行しない）。
    pub fn claim_schedule(&self, scope: &str, row: &ScheduleRow, next_run: Option<i64>) -> Result<bool> {
        self.with(scope, |c, _| {
            let sql = "UPDATE schedule SET next_run = ?4 WHERE id = ?1 AND json = ?2 AND next_run = ?3";
            Ok(c.execute(sql, params![row.id, row.json, row.next_run, next_run])? > 0)
        })
    }
    /// 「変化の確認」で前回見た値（出力のハッシュ）。
    pub fn schedule_seen(&self, scope: &str, id: i64, key: &str) -> Option<String> {
        self.read(scope, |c, _| {
            c.query_row("SELECT value FROM schedule_seen WHERE schedule_id = ?1 AND key = ?2", params![id, key], |r| r.get(0)).optional()
        })
    }
    /// 実行中に削除されたスケジュールの分は残さない。
    pub fn set_schedule_seen(&self, scope: &str, id: i64, key: &str, value: &str) -> Result<()> {
        self.with(scope, |c, _| {
            c.execute(
                "INSERT OR REPLACE INTO schedule_seen (schedule_id, key, value) SELECT id, ?2, ?3 FROM schedule WHERE id = ?1",
                params![id, key, value],
            )
            .map(drop)
        })
    }
    /// 実行記録を足して ID を返す。古いものは消す。
    pub fn add_schedule_run(&self, scope: &str, schedule_id: i64, r: &ScheduleRun) -> Result<i64> {
        self.with(scope, |c, _| {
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
        })
    }
    pub fn finish_schedule_run(&self, scope: &str, id: i64, r: &ScheduleRun) -> Result<()> {
        self.with(scope, |c, _| {
            c.execute(
                "UPDATE schedule_run SET finished_at = ?2, outcome = ?3, message = ?4, items = ?5 WHERE id = ?1",
                params![id, r.finished_at, r.outcome, r.message, r.items.to_string()],
            )
            .map(drop)
        })
    }
    /// 新しい順。
    pub fn schedule_runs(&self, scope: &str, schedule_id: i64, limit: i64) -> Vec<ScheduleRun> {
        self.read(scope, |c, _| {
            c.prepare(
                "SELECT started_at, finished_at, trigger, outcome, message, items FROM schedule_run WHERE schedule_id = ?1 ORDER BY id DESC LIMIT ?2",
            )?
            .query_map(params![schedule_id, limit], |r| {
                Ok(ScheduleRun {
                    started_at: r.get(0)?,
                    finished_at: r.get(1)?,
                    trigger: r.get(2)?,
                    outcome: r.get(3)?,
                    message: r.get(4)?,
                    items: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                })
            })?
            .collect()
        })
    }

    // ---------- 接続ごとの記録 ----------

    /// 接続図に利用者が登録した通信（コンテナ名 → 接続先）。管理者モードは別のコンテナのため、`elevated` で分ける。
    pub fn links(&self, scope: &str, elevated: bool) -> HashMap<String, Vec<Link>> {
        self.read(scope, |c, engine| {
            let mut out: HashMap<String, Vec<Link>> = HashMap::new();
            let sql = "SELECT source, target, port FROM container_link WHERE engine = ?1 AND elevated = ?2 ORDER BY source, target, port";
            let mut st = c.prepare(sql)?;
            let rows = st.query_map(params![engine, elevated], |r| {
                Ok((r.get::<_, String>(0)?, Link { to: r.get(1)?, port: r.get(2)?, by: String::new() }))
            })?;
            for row in rows {
                let (source, link) = row?;
                out.entry(source).or_default().push(link);
            }
            Ok(out)
        })
    }
    /// 1 つのコンテナの登録を置き換える。
    pub fn set_links(&self, scope: &str, elevated: bool, source: &str, links: &[Link]) -> Result<()> {
        self.with(scope, |c, engine| {
            let tx = c.transaction()?;
            tx.execute(
                "DELETE FROM container_link WHERE engine = ?1 AND elevated = ?2 AND source = ?3",
                params![engine, elevated, source],
            )?;
            for l in links {
                tx.execute(
                    "INSERT OR IGNORE INTO container_link (engine, elevated, source, target, port) VALUES (?1,?2,?3,?4,?5)",
                    params![engine, elevated, source, l.to, l.port],
                )?;
            }
            tx.commit()
        })
    }

    /// 実行設定の履歴に足す。同じ内容は 1 件にまとめて日時だけ更新し、古いものは消す。
    pub fn add_run(&self, scope: &str, json: &str, used_at: i64) -> Result<()> {
        self.with(scope, |c, engine| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT INTO run_history (engine, json, used_at) VALUES (?1,?2,?3) ON CONFLICT(engine, json) DO UPDATE SET used_at = excluded.used_at",
                params![engine, json, used_at],
            )?;
            tx.execute(
                "DELETE FROM run_history WHERE engine = ?1 AND id NOT IN
                 (SELECT id FROM run_history WHERE engine = ?1 ORDER BY used_at DESC, id DESC LIMIT ?2)",
                params![engine, RUN_HISTORY_MAX],
            )?;
            tx.commit()
        })
    }
    /// 新しい順。
    pub fn runs(&self, scope: &str) -> Vec<RunRecord> {
        self.read(scope, |c, engine| {
            c.prepare("SELECT id, used_at, json FROM run_history WHERE engine = ?1 ORDER BY used_at DESC, id DESC")?
                .query_map(params![engine], |r| Ok(RunRecord { id: r.get(0)?, used_at: r.get(1)?, json: r.get(2)? }))?
                .collect()
        })
    }
    /// `id` が無ければ、その接続先の履歴をすべて消す。
    pub fn remove_runs(&self, scope: &str, id: Option<i64>) -> Result<()> {
        self.with(scope, |c, engine| {
            c.execute("DELETE FROM run_history WHERE engine = ?1 AND (?2 IS NULL OR id = ?2)", params![engine, id]).map(drop)
        })
    }

    /// 同じパスへの再エクスポートは上書き。
    pub fn add_export(&self, scope: &str, kind: &str, r: &ExportRecord) -> Result<()> {
        self.with(scope, |c, engine| {
            c.execute(
                "INSERT OR REPLACE INTO export_history (engine, kind, path, target, created_at) VALUES (?1,?2,?3,?4,?5)",
                params![engine, kind, r.path, r.target, r.created_at],
            )
            .map(drop)
        })
    }
    /// 新しい順。
    pub fn exports(&self, scope: &str, kind: &str) -> Vec<ExportRecord> {
        self.read(scope, |c, engine| {
            c.prepare("SELECT path, target, created_at FROM export_history WHERE engine = ?1 AND kind = ?2 ORDER BY created_at DESC, path")?
                .query_map(params![engine, kind], |r| Ok(ExportRecord { path: r.get(0)?, target: r.get(1)?, created_at: r.get(2)? }))?
                .collect()
        })
    }
    /// 読み取ったときの記録のままなら消す。その後に同じパスへ再エクスポートされた記録は残す。
    pub fn remove_export(&self, scope: &str, kind: &str, r: &ExportRecord) -> Result<()> {
        self.with(scope, |c, engine| {
            c.execute(
                "DELETE FROM export_history WHERE engine = ?1 AND kind = ?2 AND path = ?3 AND created_at = ?4",
                params![engine, kind, r.path, r.created_at],
            )
            .map(drop)
        })
    }

    /// ジョブの履歴に足し、上限を超えた古いものは消す。
    pub fn add_job(&self, scope: &str, r: &JobRecord) -> Result<()> {
        self.with(scope, |c, engine| {
            let tx = c.transaction()?;
            tx.execute(
                "INSERT OR REPLACE INTO job_history (id, engine, kind, title, started_at, finished_at, exit_code, outcome, log)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![r.id, engine, r.kind, r.title, r.started_at, r.finished_at, r.exit_code, r.outcome, r.log],
            )?;
            let removed = trim_jobs(&tx)?;
            tx.commit()?;
            if removed > 0 {
                vacuum_if_sparse(c);
            }
            Ok(())
        })
    }
    /// 新しい順。
    pub fn jobs(&self, scope: &str) -> Vec<JobRecord> {
        self.read(scope, |c, engine| {
            c.prepare(
                "SELECT id, kind, title, started_at, finished_at, exit_code, outcome, log FROM job_history
                 WHERE engine = ?1 ORDER BY finished_at DESC, rowid DESC LIMIT ?2",
            )?
            .query_map(params![engine, JOB_HISTORY_MAX as i64], |r| {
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
            })?
            .collect()
        })
    }

    // ---------- 保存データ（docs/STORAGE.md 2.2 節） ----------

    /// 1 つの接続の記録の量（docker と podman の合計）。`id` は台帳の ID。
    pub fn usage(&self, sid: &str, conn: &ConnectionRow) -> Result<Usage> {
        // 見るだけでは、まだ使っていない接続のファイルを作らない
        if self.dir.as_ref().is_some_and(|d| !d.join(conn.id.to_string()).join(DATA_FILE).exists()) {
            return Ok(Usage::default());
        }
        self.with_connection(sid, conn, |c| {
            let one = |sql: &str| c.query_row(sql, [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)));
            // 時刻の単位は、ジョブだけが秒で、ほかはミリ秒
            let (jobs, t1) = one("SELECT COUNT(*), COALESCE(MAX(finished_at), 0) FROM job_history")?;
            let (runs, t2) = one("SELECT COUNT(*), COALESCE(MAX(used_at), 0) / 1000 FROM run_history")?;
            let (exports, t3) = one("SELECT COUNT(*), COALESCE(MAX(created_at), 0) / 1000 FROM export_history")?;
            let (links, _) = one("SELECT COUNT(*), 0 FROM container_link")?;
            Ok(Usage { jobs, runs, exports, links, file_bytes: size(c), last_used: t1.max(t2).max(t3) })
        })
    }
    /// 記録を種類ごとに消し、ファイルを小さくする。消した件数を返す。
    pub fn remove_data(&self, sid: &str, conn: &ConnectionRow, kinds: &[DataKind]) -> Result<usize> {
        self.with_connection(sid, conn, |c| {
            let tx = c.transaction()?;
            let mut n = 0;
            for k in kinds {
                n += match k {
                    DataKind::Jobs => tx.execute("DELETE FROM job_history", [])?,
                    DataKind::Runs => tx.execute("DELETE FROM run_history", [])?,
                    DataKind::Exports => tx.execute("DELETE FROM export_history", [])?,
                    DataKind::Links => tx.execute("DELETE FROM container_link", [])?,
                };
            }
            tx.commit()?;
            vacuum(c);
            Ok(n)
        })
    }
    fn with_connection<T>(&self, sid: &str, conn: &ConnectionRow, f: impl FnOnce(&mut Connection) -> rusqlite::Result<T>) -> Result<T> {
        let db = self.db(sid, (!conn.local).then_some(conn.id))?;
        let mut c = db.lock().unwrap();
        Ok(f(&mut c)?)
    }
    /// 共通のデータベースの大きさ（バイト）。
    pub fn common_bytes(&self) -> i64 {
        size(&self.common.lock().unwrap())
    }
    /// 移行前のバックアップ。
    pub fn backups(&self) -> Vec<crate::migrate::Backup> {
        self.dir.as_deref().and_then(Path::parent).map(crate::migrate::backups).unwrap_or_default()
    }
}

/// 接続ごとのフォルダに置くファイル。
pub(crate) const DATA_FILE: &str = "data.db";

/// 接続のデータベースを開く。無ければ作る。
pub(crate) fn open_data(file: &Path) -> Result<Connection> {
    let c = Connection::open(file)?;
    if version(&c)? > VERSION {
        return Err(StoreError::Newer(file.into()));
    }
    c.execute_batch(DATA_SCHEMA)?;
    Ok(c)
}

fn autostart_names(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare("SELECT name FROM container_autostart ORDER BY position, name")?.query_map([], |r| r.get(0))?.collect()
}

/// 1 つの接続の記録の量。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Usage {
    pub jobs: i64,
    pub runs: i64,
    pub exports: i64,
    pub links: i64,
    pub file_bytes: i64,
    /// 最後に記録した時刻（UNIX 秒）。通信だけなら 0
    pub last_used: i64,
}

impl Usage {
    pub fn is_empty(&self) -> bool {
        self.jobs + self.runs + self.exports + self.links == 0
    }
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
        s.add_job("a", &job(1, "ok")).unwrap();
        assert_eq!(s.jobs("a").len(), 1);
        assert!(s.jobs("b").is_empty());
    }

    fn job(n: usize, log: &str) -> JobRecord {
        JobRecord {
            id: format!("j{n}"),
            kind: "pull".into(),
            title: "nginx".into(),
            started_at: 1,
            finished_at: n as i64,
            exit_code: Some(0),
            outcome: "success".into(),
            log: log.into(),
        }
    }

    #[test]
    fn old_jobs_are_removed_per_connection_and_engine() {
        let s = Store::memory().unwrap();
        let id = s.add_connection("a", "me@srv", "{}").unwrap();
        let (docker, podman) = (format!("a|{id}|docker"), format!("a|{id}|podman"));
        for scope in ["a", &podman] {
            s.add_job(scope, &job(0, "")).unwrap();
        }
        for n in 1..=JOB_HISTORY_MAX + 5 {
            s.add_job(&docker, &job(n, "")).unwrap();
        }
        let list = s.jobs(&docker);
        assert_eq!((list.len(), list[0].id.as_str()), (JOB_HISTORY_MAX, "j105"));
        assert_eq!(list.last().unwrap().id, "j6");
        // ほかの接続と、同じ接続の別のコマンドの履歴は押し出さない
        assert_eq!((s.jobs("a").len(), s.jobs(&podman).len()), (1, 1));
        assert_eq!(s.usage("a", &s.connections("a").unwrap()[1]).unwrap().jobs, JOB_HISTORY_MAX as i64 + 1);
    }

    /// 上限を設ける前にたまった分は、開いたときに消えて、ファイルも小さくなる。
    #[test]
    fn piled_up_jobs_are_removed_when_opened() {
        let root = std::env::temp_dir().join(format!("tsw-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let open = || Store::open(&root.join("tsumikiwin.db"), &root.join("connections")).unwrap();
        let s = open();
        s.add_job("a", &job(0, "")).unwrap();
        let conn = s.connections("a").unwrap().remove(0);
        let log = "x".repeat(20_000);
        s.with("a", |c, engine| {
            let tx = c.transaction()?;
            for n in 1..=JOB_HISTORY_MAX * 3 {
                let r = job(n, &log);
                tx.execute(
                    "INSERT INTO job_history (id, engine, kind, title, started_at, finished_at, exit_code, outcome, log)
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                    params![r.id, engine, r.kind, r.title, r.started_at, r.finished_at, r.exit_code, r.outcome, r.log],
                )?;
            }
            tx.commit()
        })
        .unwrap();
        let before = s.usage("a", &conn).unwrap();
        assert_eq!(before.jobs, JOB_HISTORY_MAX as i64 * 3 + 1);
        drop(s);
        let s = open();
        let after = s.usage("a", &conn).unwrap();
        assert_eq!((after.jobs, s.jobs("a")[0].id.as_str()), (JOB_HISTORY_MAX as i64, "j300"));
        assert!(after.file_bytes * 2 < before.file_bytes, "{} -> {}", before.file_bytes, after.file_bytes);
        drop(s);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn data_is_counted_and_removed_per_connection() {
        let s = Store::memory().unwrap();
        let link = Link { to: "db".into(), port: 5432, by: String::new() };
        let id = s.add_connection("S-1", "me@srv", "{}").unwrap();
        let (docker, podman) = (format!("S-1|{id}|docker"), format!("S-1|{id}|podman"));
        s.add_run("S-1", "{}", 5000).unwrap();
        s.add_run(&docker, "{}", 6000).unwrap();
        s.add_run(&podman, "{}", 7000).unwrap();
        s.add_export(&podman, "volume", &ExportRecord { path: "/a".into(), target: "b".into(), created_at: 9000 }).unwrap();
        s.set_links(&podman, false, "web", std::slice::from_ref(&link)).unwrap();
        s.set_links(&podman, true, "web", std::slice::from_ref(&link)).unwrap();
        // コマンドごとに分かれ、量は接続ごとに数える
        assert_eq!((s.runs(&docker).len(), s.runs(&podman).len(), s.links(&docker, false).len()), (1, 1, 0));
        let list = s.connections("S-1").unwrap();
        let u = s.usage("S-1", &list[1]).unwrap();
        assert_eq!((u.jobs, u.runs, u.exports, u.links, u.last_used), (0, 2, 1, 2, 9));
        assert_eq!(s.remove_data("S-1", &list[1], &[DataKind::Runs, DataKind::Links]).unwrap(), 4);
        let u = s.usage("S-1", &list[1]).unwrap();
        assert_eq!((u.runs, u.links, u.exports), (0, 0, 1));
        assert_eq!(s.usage("S-1", &list[0]).unwrap().runs, 1);
        // 似た SID のユーザーや、知らない接続では使えない
        assert!(s.ready(&format!("S-10|{id}|docker")).is_err() && s.ready("S-1|999|docker").is_err() && s.ready("S-1|x|docker").is_err());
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
