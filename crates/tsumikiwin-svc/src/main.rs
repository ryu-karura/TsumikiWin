//! `tsumikiwin-svc.exe`：Windows サービス本体と、導入・撤去の入口。
//!
//! - `service`：サービスとして起動（SCM が `binPath` の引数で呼ぶ）
//! - `install` / `uninstall`：サービスの導入・撤去（管理者権限）
//! - `service-start` / `service-stop` / `service-start-type <値>`：開始・停止・起動方法の変更（管理者権限。画面のサービス管理から UAC で呼ぶ）
//! - `update-apply <展開先>` / `update-fetch <版>`：更新の入れ替え（内部用。`update.rs`）
//! - `--console`：フォアグラウンド実行（開発・診断用。Ctrl+C で停止）
//! - `pty-host` / `ssh-client`：対話端末と SSH の補助プロセス（自分自身を呼ぶ内部用。`wslc_runner::run_host_if_requested`）
//! - `standalone`：単体モード（現在のユーザーで動く。開発・診断用）

use anyhow::Result;
use tsumikiwin_svc::{parse_args, run, run_host_if_requested, setup, standalone};

fn main() -> Result<()> {
    // 対話端末の補助プロセス（ユーザー本人の権限で起動される）のときは、ここで終わる
    run_host_if_requested();
    let o = parse_args()?;
    match o.command.as_deref() {
        Some("standalone") => return standalone::run_foreground(o),
        Some(_) => {
            setup::dispatch(&o)?;
            return Ok(());
        }
        None => {}
    }
    #[cfg(windows)]
    if o.service {
        return tsumikiwin_svc::winsvc::run_as_service();
    }
    if !o.console {
        eprintln!("引数がありません。サービスとして起動するには `service`、導入するには `install`、診断用の前面実行は `--console` を指定してください。\n詳細: tsumikiwin-svc --help");
        std::process::exit(2);
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(run(
        o,
        async {
            let _ = tokio::signal::ctrl_c().await;
        },
        || {},
        None,
    ))
}
