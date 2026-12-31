//! 1 つのデータベースにすべてを入れていた形（0.12.0 まで）から、接続ごとに分けた形への移行。
//! 手順と、途中で終わったときの扱いは `docs/STORAGE.md` 2.3 節。

use crate::store::{io_error, open_data, version, Result, StoreError, COMMON_SCHEMA, DATA_FILE, VERSION};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wslc_commands::ssh::SshHost;

const BACKUP: &str = "tsumikiwin-0.12.bak";
/// バックアップを残す期間。
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

/// 以前の表。古い版で作ったデータベースには、無いものがある。
const OLD_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS user_settings (sid TEXT PRIMARY KEY, json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS job_history (
  id TEXT PRIMARY KEY, sid TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
  started_at INTEGER NOT NULL, finished_at INTEGER NOT NULL, exit_code INTEGER,
  outcome TEXT NOT NULL, log TEXT NOT NULL);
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
";

/// 移す表と、1 つの以前のキー（`?1`）の分を写す SQL。`?2` はコマンド。スケジュールの記録は、元のスケジュールがあるものだけ。
const COPIES: [(&str, &str); 6] = [
    (
        "job_history",
        "INSERT INTO t.job_history (id, engine, kind, title, started_at, finished_at, exit_code, outcome, log)
         SELECT id, ?2, kind, title, started_at, finished_at, exit_code, outcome, log FROM main.job_history WHERE sid = ?1",
    ),
    (
        "run_history",
        "INSERT INTO t.run_history (id, engine, json, used_at) SELECT id, ?2, json, used_at FROM main.run_history WHERE sid = ?1",
    ),
    (
        "export_history",
        "INSERT INTO t.export_history (engine, kind, path, target, created_at)
         SELECT ?2, kind, path, target, created_at FROM main.export_history WHERE sid = ?1",
    ),
    (
        "container_link",
        "INSERT INTO t.container_link (engine, elevated, source, target, port)
         SELECT ?2, owner = ?1 || '|true', source, target, port FROM main.container_link WHERE owner IN (?1 || '|true', ?1 || '|false')",
    ),
    (
        "container_autostart",
        "INSERT INTO t.container_autostart (name, position) SELECT name, position FROM main.container_autostart WHERE sid = ?1 AND ?2 = 'wslc'",
    ),
    ("autostart_delay", "INSERT INTO t.autostart_delay (name, sec) SELECT name, sec FROM main.autostart_delay WHERE sid = ?1 AND ?2 = 'wslc'"),
];
const COPY_SCHEDULES: (&str, &str) =
    ("schedule", "INSERT INTO t.schedule (id, json, next_run) SELECT id, json, next_run FROM main.schedule WHERE sid = ?1 AND ?2 = 'wslc'");
const COPY_RUNS: &str = "
INSERT INTO t.schedule_run SELECT * FROM main.schedule_run WHERE schedule_id IN (SELECT id FROM t.schedule);
INSERT INTO t.schedule_seen SELECT * FROM main.schedule_seen WHERE schedule_id IN (SELECT id FROM t.schedule);
";

/// 移した後の接続。ID は `Vec` の順に 1 から付ける。
struct Target {
    sid: String,
    local: bool,
    label: String,
    json: String,
    registered: bool,
    /// この接続に移す、以前のキーとコマンド
    keys: Vec<(String, &'static str)>,
}

/// 以前のキーを、SID・ラベル・コマンドに分ける。
fn parse_key(key: &str) -> (&str, Option<&str>, &'static str) {
    let Some((sid, rest)) = key.split_once('|') else { return (key, None, "wslc") };
    let rest = rest.strip_prefix("ssh:").unwrap_or(rest);
    match rest.strip_suffix("|podman") {
        Some(label) => (sid, Some(label), "podman"),
        None => (sid, Some(rest), "docker"),
    }
}

/// 必要なら移行する。新しい形なら、期限の過ぎたバックアップだけを消す。
pub(crate) fn run(db: &Path, dir: &Path) -> Result<()> {
    let data = db.parent().unwrap_or(Path::new("."));
    if !db.exists() {
        // 共通のデータベースだけが無いときに、残っている別の接続のフォルダを使わない
        return set_aside(dir);
    }
    let c = Connection::open(db)?;
    c.busy_timeout(Duration::from_secs(10))?;
    // 閉じるまでほかのプロセスに開かせない
    c.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE; COMMIT;")?;
    match version(&c)? {
        VERSION => {
            remove_old_backups(data);
            return Ok(());
        }
        v if v > VERSION => return Err(StoreError::Newer(db.into())),
        _ => {}
    }
    let old: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE name = 'job_history')", [], |r| r.get(0))?;
    if !old {
        return set_aside(dir);
    }
    tracing::info!("記録を接続ごとのデータベースに移します: {}", db.display());
    let backup = free_name(data, |n| if n == 0 { format!("{BACKUP}.db") } else { format!("{BACKUP}.{n}.db") });
    let work = dir.with_extension("new");
    let result = migrate(&c, dir, &work, &backup);
    match &result {
        Ok(n) => tracing::info!("{n} 件の接続に分けました。元の記録: {}", backup.display()),
        // 元のデータベースは変わっていないため、作りかけのものは残さない
        Err(_) => {
            let _ = c.execute_batch("DETACH t");
            let _ = std::fs::remove_file(&backup);
            let _ = std::fs::remove_dir_all(&work);
        }
    }
    result.map(drop)
}

fn migrate(c: &Connection, dir: &Path, work: &Path, backup: &Path) -> Result<usize> {
    // 書きかけのものをバックアップと取り違えないように、別の名前で作ってから改名する
    let part = backup.with_extension("part");
    if part.exists() {
        std::fs::remove_file(&part).map_err(io_error(&part))?;
    }
    c.execute("VACUUM INTO ?1", params![part.to_string_lossy()])?;
    std::fs::rename(&part, backup).map_err(io_error(backup))?;

    c.execute_batch(OLD_SCHEMA)?;
    let targets = targets(c)?;
    if work.exists() {
        std::fs::remove_dir_all(work).map_err(io_error(work))?;
    }
    std::fs::create_dir_all(work).map_err(io_error(work))?;
    let mut moved = [0i64; COPIES.len() + 1];
    for (i, t) in targets.iter().enumerate().filter(|(_, t)| !t.keys.is_empty()) {
        let folder = work.join((i + 1).to_string());
        std::fs::create_dir_all(&folder).map_err(io_error(&folder))?;
        let file = folder.join(DATA_FILE);
        drop(open_data(&file)?);
        c.execute("ATTACH ?1 AS t", params![file.to_string_lossy()])?;
        c.execute_batch("BEGIN")?;
        for (key, engine) in &t.keys {
            for (_, sql) in COPIES.iter().chain([&COPY_SCHEDULES]) {
                c.execute(sql, params![key, engine])?;
            }
        }
        c.execute_batch(COPY_RUNS)?;
        c.execute_batch("COMMIT")?;
        // 書いた後のファイルから数える
        for (n, (table, _)) in COPIES.iter().chain([&COPY_SCHEDULES]).enumerate() {
            moved[n] += c.query_row(&format!("SELECT COUNT(*) FROM t.{table}"), [], |r| r.get::<_, i64>(0))?;
        }
        c.execute_batch("DETACH t")?;
    }
    for (n, (table, _)) in COPIES.iter().chain([&COPY_SCHEDULES]).enumerate() {
        let from: i64 = c.query_row(&format!("SELECT COUNT(*) FROM main.{table}"), [], |r| r.get(0))?;
        if from != moved[n] {
            return Err(StoreError::Mismatch { table, from, to: moved[n] });
        }
    }
    set_aside(dir)?;
    rename(work, dir)?;
    if let Err(e) = switch(c, &targets) {
        // 元のデータベースのまま。次の起動でやり直せるように、作ったものを戻す
        let _ = c.execute_batch("ROLLBACK");
        let _ = std::fs::rename(dir, work);
        return Err(e);
    }
    if let Err(e) = c.execute_batch("VACUUM") {
        tracing::warn!("共通のデータベースを詰め直せません: {e}");
    }
    Ok(targets.len())
}

/// 台帳を書き、移した表を消す。ここが終わると、移行が済んだことになる。
fn switch(c: &Connection, targets: &[Target]) -> Result<()> {
    c.execute_batch("BEGIN")?;
    for (table, _) in COPIES.iter().chain([&COPY_SCHEDULES]) {
        c.execute_batch(&format!("DROP TABLE main.{table}"))?;
    }
    c.execute_batch("DROP TABLE schedule_run; DROP TABLE schedule_seen;")?;
    c.execute_batch(COMMON_SCHEMA)?;
    for (i, t) in targets.iter().enumerate() {
        c.execute(
            "INSERT INTO connection (id, sid, kind, label, json, registered) VALUES (?1,?2,?3,?4,?5,?6)",
            params![i as i64 + 1, t.sid, if t.local { "local" } else { "ssh" }, t.label, t.json, t.registered],
        )?;
    }
    c.execute("UPDATE user_settings SET json = json_remove(json, '$.ssh_hosts') WHERE json_valid(json)", [])?;
    c.execute_batch("COMMIT")?;
    Ok(())
}

/// 登録と、残っている記録のキーから、作る接続を決める。
fn targets(c: &Connection) -> Result<Vec<Target>> {
    let mut out: Vec<Target> = vec![];
    let mut st = c.prepare("SELECT sid, json FROM user_settings ORDER BY sid")?;
    for row in st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (sid, json) = row?;
        let v: Value = serde_json::from_str(&json).unwrap_or_default();
        for h in v["ssh_hosts"].as_array().into_iter().flatten() {
            match serde_json::from_value::<SshHost>(h.clone()) {
                Ok(host) => out.push(Target {
                    sid: sid.clone(),
                    local: false,
                    label: host.label(),
                    json: h.to_string(),
                    registered: true,
                    keys: vec![],
                }),
                Err(e) => tracing::warn!("読めない接続先の登録を飛ばします: {e}"),
            }
        }
    }
    let mut st = c.prepare(
        "SELECT sid FROM job_history UNION SELECT sid FROM run_history UNION SELECT sid FROM export_history
         UNION SELECT sid FROM container_autostart UNION SELECT sid FROM autostart_delay UNION SELECT sid FROM schedule",
    )?;
    let mut keys = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<BTreeSet<String>>>()?;
    let mut st = c.prepare("SELECT DISTINCT owner FROM container_link")?;
    for owner in st.query_map([], |r| r.get::<_, String>(0))? {
        // 末尾は権限（管理者モードか）
        let owner = owner?;
        keys.insert(owner.rsplit_once('|').map_or(owner.clone(), |(k, _)| k.to_string()));
    }
    for key in keys {
        let (sid, label, engine) = parse_key(&key);
        let same = |t: &Target| t.sid == sid && t.local == label.is_none() && t.label == label.unwrap_or("");
        let i = out.iter().position(same).unwrap_or_else(|| {
            out.push(Target {
                sid: sid.into(),
                local: label.is_none(),
                label: label.unwrap_or("").into(),
                json: String::new(),
                registered: label.is_none(),
                keys: vec![],
            });
            out.len() - 1
        });
        out[i].keys.push((key.clone(), engine));
    }
    Ok(out)
}

/// 使われていない名前。
fn free_name(dir: &Path, name: impl Fn(u32) -> String) -> PathBuf {
    (0..).map(|n| dir.join(name(n))).find(|p| !p.exists()).expect("空いている名前があります")
}

/// 台帳と対応しない `connections` を、消さずに別の名前にする。
fn set_aside(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let to = free_name(dir.parent().unwrap_or(Path::new(".")), |n| format!("connections.old{n}"));
    tracing::warn!("台帳に無い接続のフォルダを {} に移します", to.display());
    rename(dir, &to)
}

/// ウイルス対策ソフトなどが一時的に開いていることがあるため、少し待ってやり直す。
fn rename(from: &Path, to: &Path) -> Result<()> {
    for _ in 0..10 {
        if std::fs::rename(from, to).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    std::fs::rename(from, to).map_err(io_error(from))
}

/// 移行前のバックアップ。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Backup {
    pub path: String,
    pub bytes: u64,
    /// 自動で消す時刻（UNIX 秒）
    pub remove_at: u64,
}

fn backup_files(data: &Path) -> Vec<(PathBuf, std::fs::Metadata, SystemTime)> {
    let entries = std::fs::read_dir(data).into_iter().flatten().flatten();
    let mut v: Vec<_> = entries
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(BACKUP) && n.ends_with(".db")))
        .filter_map(|e| {
            let m = e.metadata().ok().filter(|m| m.is_file())?;
            let at = m.modified().ok()?;
            Some((e.path(), m, at))
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

pub(crate) fn backups(data: &Path) -> Vec<Backup> {
    let secs = |t: SystemTime| t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    backup_files(data)
        .into_iter()
        .map(|(p, m, at)| Backup { path: p.display().to_string(), bytes: m.len(), remove_at: secs(at + KEEP) })
        .collect()
}

fn remove_old_backups(data: &Path) {
    for (path, _, at) in backup_files(data) {
        if at.elapsed().is_ok_and(|d| d > KEEP) {
            match std::fs::remove_file(&path) {
                Ok(()) => tracing::info!("移行前のバックアップを消しました（{} 日経過）: {}", KEEP.as_secs() / 86400, path.display()),
                Err(e) => tracing::warn!("移行前のバックアップを消せません: {}: {e}", path.display()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{DataKind, Store};

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("tsw-migrate-{}", &crate::session::random_token()[..12]));
            std::fs::create_dir_all(&d).unwrap();
            Self(d)
        }
        fn db(&self) -> PathBuf {
            self.0.join("tsumikiwin.db")
        }
        fn conns(&self) -> PathBuf {
            self.0.join("connections")
        }
        fn open(&self) -> Result<Store> {
            Store::open(&self.db(), &self.conns())
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn old_db(path: &Path) {
        let c = Connection::open(path).unwrap();
        c.execute_batch(OLD_SCHEMA).unwrap();
        c.execute_batch(
            r#"
            INSERT INTO user_settings VALUES ('S-1', '{"theme":"x","ssh_hosts":[{"name":"dev","host":"srv","user":"me","port":null},{"name":"again","host":"srv","user":"me"},{"name":"new","host":"n"}]}');
            INSERT INTO run_template VALUES ('S-1', 'web', '{}');
            INSERT INTO job_history VALUES ('j1','S-1','pull','nginx',1,2,0,'success','log');
            INSERT INTO job_history VALUES ('j2','S-1|ssh:me@srv','pull','a',1,3,0,'success','log');
            INSERT INTO job_history VALUES ('j3','S-1|ssh:me@srv|podman','pull','b',1,4,0,'success','log');
            INSERT INTO job_history VALUES ('j4','S-1|ssh:gone@old:2222','pull','c',1,5,0,'success','log');
            INSERT INTO job_history VALUES ('j5','S-10','pull','other',1,5,0,'success','log');
            INSERT INTO run_history (sid, json, used_at) VALUES ('S-1','{}',7000);
            INSERT INTO export_history VALUES ('S-1|ssh:me@srv','volume','/a','v',9000);
            INSERT INTO container_link VALUES ('S-1|false','web','db',1), ('S-1|true','web','db',2), ('S-1|ssh:me@srv|podman|false','p','q',3);
            INSERT INTO container_autostart VALUES ('S-1','web',0);
            INSERT INTO autostart_delay VALUES ('S-1','web',5);
            INSERT INTO schedule VALUES (4,'S-10','{}',NULL), (7,'S-1','{"a":1}',100);
            INSERT INTO schedule_run VALUES (1,7,1,0,'t','running','m','[]'), (2,99,1,2,'t','success','m','[]');
            INSERT INTO schedule_seen VALUES (7,'k','v');
            "#,
        )
        .unwrap();
    }

    #[test]
    fn old_records_move_to_their_connections() {
        let d = Dir::new();
        old_db(&d.db());
        let s = d.open().unwrap();
        let list = s.connections("S-1").unwrap();
        let shown: Vec<_> = list.iter().map(|c| (c.local, c.label.as_str(), c.registered)).collect();
        assert_eq!(
            shown,
            [(true, "", true), (false, "me@srv", true), (false, "me@srv", true), (false, "n", true), (false, "gone@old:2222", false)]
        );
        // 同じ相手の登録が複数あれば、先のもの
        let (dev, orphan) = (list[1].id, list[4].id);
        assert!(list[1].json.contains("\"dev\""));
        let titles = |scope: &str| s.jobs(scope, 9).into_iter().map(|j| j.title).collect::<Vec<_>>();
        assert_eq!(titles("S-1"), ["nginx"]);
        assert_eq!(titles(&format!("S-1|{dev}|docker")), ["a"]);
        assert_eq!(titles(&format!("S-1|{dev}|podman")), ["b"]);
        assert_eq!(titles(&format!("S-1|{orphan}|docker")), ["c"]);
        assert_eq!(titles("S-10"), ["other"]);
        assert_eq!((s.runs("S-1").len(), s.exports(&format!("S-1|{dev}|docker"), "volume").len()), (1, 1));
        assert_eq!((s.links("S-1", false)["web"][0].port, s.links("S-1", true)["web"][0].port), (1, 2));
        assert_eq!(s.links(&format!("S-1|{dev}|podman"), false)["p"][0].port, 3);
        assert_eq!((s.autostart("S-1"), s.autostart_delays("S-1")["web"]), (vec!["web".to_string()], 5));
        assert_eq!((s.schedules("S-1")[0].id, s.schedules("S-10")[0].id), (7, 4));
        assert_eq!(s.schedule_runs("S-1", 7, 9)[0].outcome, "interrupted");
        assert_eq!(s.schedule_seen("S-1", 7, "k").as_deref(), Some("v"));
        // 共通に残すもの
        assert_eq!(s.templates("S-1").len(), 1);
        assert_eq!(s.get_settings("S-1").unwrap(), r#"{"theme":"x"}"#);
        // ほかのユーザーの接続は使えない
        assert!(matches!(s.ready(&format!("S-10|{dev}|docker")), Err(StoreError::NotFound)));
        assert_eq!(s.backups().len(), 1);
        drop(s);

        // 2 回目は移行しない
        let s = d.open().unwrap();
        assert_eq!((s.connections("S-1").unwrap(), s.backups().len()), (list, 1));
        // 「登録なし」はフォルダごと消える
        s.ready(&format!("S-1|{orphan}|docker")).unwrap();
        assert!(d.conns().join(orphan.to_string()).exists());
        assert!(matches!(s.delete_connection("S-10", orphan), Err(StoreError::NotFound)));
        s.delete_connection("S-1", orphan).unwrap();
        assert!(!d.conns().join(orphan.to_string()).exists());
        assert!(s.ready(&format!("S-1|{orphan}|docker")).is_err() && !d.conns().join(orphan.to_string()).exists());
        // ID は使い回さない
        assert!(s.add_connection("S-1", "x", "{}").unwrap() > orphan);
        assert_eq!(s.remove_data("S-1", &s.connections("S-1").unwrap()[0], &[DataKind::Jobs]).unwrap(), 1);
    }

    /// バックアップから以前の形に戻せる。
    #[test]
    fn backup_is_the_old_database_and_can_be_migrated_again() {
        let d = Dir::new();
        old_db(&d.db());
        let s = d.open().unwrap();
        let backup = s.backups()[0].path.clone();
        drop(s);
        std::fs::remove_file(d.db()).unwrap();
        std::fs::rename(backup, d.db()).unwrap();
        // `connections` を移し忘れても、消さない
        let s = d.open().unwrap();
        assert_eq!(s.jobs("S-1", 9).len(), 1);
        assert!(d.0.join("connections.old0").exists());
    }

    #[test]
    fn failure_keeps_the_original_and_the_next_start_retries() {
        let d = Dir::new();
        old_db(&d.db());
        // 作業フォルダを作れないようにする
        std::fs::write(d.0.join("connections.new"), "x").unwrap();
        assert!(d.open().is_err());
        assert!(!d.conns().exists() && backups(&d.0).is_empty());
        let c = Connection::open(d.db()).unwrap();
        assert_eq!(c.query_row("SELECT COUNT(*) FROM job_history", [], |r| r.get::<_, i64>(0)).unwrap(), 5);
        drop(c);
        std::fs::remove_file(d.0.join("connections.new")).unwrap();
        // 途中で終わった作業フォルダが残っていても、やり直す
        std::fs::create_dir_all(d.0.join("connections.new/1")).unwrap();
        assert_eq!(d.open().unwrap().jobs("S-10", 9).len(), 1);
    }

    #[test]
    fn unfit_files_are_not_used() {
        let d = Dir::new();
        // 共通のデータベースが無いのに残っているフォルダ
        std::fs::create_dir_all(d.conns().join("1")).unwrap();
        std::fs::write(d.conns().join("1").join(DATA_FILE), "x").unwrap();
        let s = d.open().unwrap();
        s.add_run("S-1", "{}", 1).unwrap();
        assert!(d.0.join("connections.old0").exists());
        // 1 つが壊れていても、ほかは使える
        s.add_run("S-2", "{}", 1).unwrap();
        let broken = s.connections("S-1").unwrap()[0].id;
        drop(s);
        std::fs::write(d.conns().join(broken.to_string()).join(DATA_FILE), "これは SQLite ではない".repeat(200)).unwrap();
        let s = d.open().unwrap();
        assert!(s.ready("S-1").is_err() && s.ready("S-2").is_ok());
        s.add_schedule("S-2", "{}", Some(1)).unwrap();
        assert!(!s.schedule_due(5).is_empty());
        drop(s);
        Connection::open(d.db()).unwrap().execute_batch("PRAGMA user_version = 9").unwrap();
        assert!(matches!(d.open(), Err(StoreError::Newer(_))));
    }

    #[test]
    fn backups_expire() {
        let d = Dir::new();
        for (name, days) in [("tsumikiwin-0.12.bak.db", 31), ("tsumikiwin-0.12.bak.1.db", 29)] {
            let f = std::fs::File::create(d.0.join(name)).unwrap();
            f.set_modified(SystemTime::now() - Duration::from_secs(days * 86400)).unwrap();
        }
        remove_old_backups(&d.0);
        assert!(!d.0.join("tsumikiwin-0.12.bak.db").exists() && d.0.join("tsumikiwin-0.12.bak.1.db").exists());
    }
}
