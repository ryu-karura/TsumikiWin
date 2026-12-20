//! `tsuminiwin-svc.exe`：Windows サービス本体と、導入・撤去の入口。
//!
//! - `service`：サービスとして起動（SCM が `binPath` の引数で呼ぶ）
//! - `install` / `uninstall`：サービスの導入・撤去（管理者権限）
//! - `service-start` / `service-stop` / `service-start-type <値>`：開始・停止・起動方法の変更（管理者権限。画面のサービス管理から UAC で呼ぶ）
//! - `--console`：フォアグラウンド実行（開発・診断用。Ctrl+C で停止）
//! - `standalone`：単体モード（現在のユーザーで動く。開発・診断用）

use anyhow::Result;
use tsuminiwin_svc::{parse_args, run, setup, standalone};

fn main() -> Result<()> {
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
        return tsuminiwin_svc::winsvc::run_as_service();
    }
    if !o.console {
        eprintln!("引数がありません。サービスとして起動するには `service`、導入するには `install`、診断用の前面実行は `--console` を指定してください。\n詳細: tsuminiwin-svc --help");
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
