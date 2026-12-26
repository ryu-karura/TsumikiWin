//! プロセス起動の抽象。

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use wslc_commands::WslcCommand;

/// 実行するユーザー。Windows ではトークンの生ハンドル値（所有は呼び出し側＝セッション）。
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub account: String,
    /// Primary トークンのハンドル値（Windows）。0 は無効
    pub token: isize,
    /// ユーザープロファイルフォルダ（カレントディレクトリ）
    pub profile_dir: Option<std::path::PathBuf>,
    /// SSH 接続先。あれば、この PC の `wslc` ではなく接続先の `docker` か `podman` を実行する
    pub remote: Option<Arc<crate::Remote>>,
}

pub struct ChildProc {
    pub stdin: Option<Box<dyn Write + Send>>,
    pub stdout: Option<Box<dyn Read + Send>>,
    pub stderr: Option<Box<dyn Read + Send>>,
    /// 子孫ごと強制終了（Windows は Job Object を閉じる）
    pub killer: Arc<dyn Fn() + Send + Sync>,
    /// 終了を待って終了コードを返す
    pub waiter: Option<Box<dyn FnOnce() -> Option<u32> + Send>>,
}

pub trait Spawner: Send + Sync + 'static {
    fn spawn(&self, id: &Identity, path: &Path, cmd: &WslcCommand) -> io::Result<ChildProc>;
}

/// 現在のユーザーで起動する開発・テスト用。シェルを介さず引数をそのまま渡す。
#[derive(Debug, Default, Clone)]
pub struct StdSpawner;

impl Spawner for StdSpawner {
    fn spawn(&self, id: &Identity, path: &Path, cmd: &WslcCommand) -> io::Result<ChildProc> {
        let mut c = Command::new(path);
        c.args(&cmd.args).env("NO_COLOR", "1").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c.envs(cmd.secret_env.iter().map(|(k, v)| (k, v.expose())));
        if let Some(d) = &id.profile_dir {
            if d.is_dir() {
                c.current_dir(d);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let child = c.spawn()?;
        let child = Arc::new(std::sync::Mutex::new(child));
        let (stdin, stdout, stderr) = {
            let mut g = child.lock().unwrap();
            (g.stdin.take(), g.stdout.take(), g.stderr.take())
        };
        let k = child.clone();
        let w = child.clone();
        Ok(ChildProc {
            stdin: stdin.map(|s| Box::new(s) as _),
            stdout: stdout.map(|s| Box::new(s) as _),
            stderr: stderr.map(|s| Box::new(s) as _),
            killer: Arc::new(move || {
                let _ = k.lock().unwrap().kill();
            }),
            waiter: Some(Box::new(move || loop {
                // kill と競合しないよう、ロックを短く保ってポーリングする
                match w.lock().unwrap().try_wait() {
                    Ok(Some(s)) => return s.code().map(|c| c as u32),
                    Ok(None) => {}
                    Err(_) => return None,
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            })),
        })
    }
}
