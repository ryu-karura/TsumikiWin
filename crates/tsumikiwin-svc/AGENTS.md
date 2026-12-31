# AGENTS.md — tsumikiwin-svc（サーバー本体）

`tsumikiwin-svc.exe`（サービス・`install` / `uninstall`・単体サーバ）の本体。画面アプリ `tsumikiwin-desktop` からも lib として使う。
利用者向けの説明は `docs/STORAGE.md`（保存先・ログ・設定）と `docs/SPEC.md`（モード・配布）。

## ファイル

- `lib.rs`：引数、サービス本体の起動 `run`（HTTPS・認証・監査・コンテナの自動起動とスケジュールの起動契機）
- `standalone.rs`：単体モード（現在のユーザー、`127.0.0.1` の HTTP、起動トークン）
- `paths.rs`：保存先（ルートの決め方、`config.toml` / `data\` / `logs\app\` / `logs\wslc\`）
- `logging.rs`：アプリログと wslc コマンドログの初期化
- `config.rs`：`config.toml` の型・既定値・検査
- `setup.rs`：`install` / `uninstall` / `service-start` / `service-stop` / `service-start-type`
- `service_ctl.rs`：サービスの状態・起動方法の確認（`sc query` / `sc qc`）と操作（単体モードは UAC 昇格で `tsumikiwin-svc <サブコマンド>`、サービス自身は `sc` を直接・停止と解除は別プロセス）
- `winsvc.rs`・`eventlog.rs`：SCM とイベントログ（Windows のみ）
- `update.rs`：TsumikiWin 自身の更新（GitHub のリリースの確認、ダウンロードと検証、EXE の入れ替え、サービスの再起動）
- `tls.rs`：証明書（rustls + ring。aws-lc-rs は入れない）

## 対話端末の補助プロセス

- `main` の最初で `run_host_if_requested()` を呼ぶ（画面アプリも同じ）。引数が `pty-host` なら、ユーザー本人の権限で ConPTY を作って `wslc` を中継し、戻らない。`ssh-client` なら、SSH で接続先のコマンドを実行する補助プロセスになる（`wslc-runner` の `ssh/`、仕様は `docs/REMOTE.md` 2 章）。これより前にログの初期化や引数の解釈を置かない
- ConPTY をサービス（LocalSystem）の中で作らない。理由は `wslc-runner` の `pty.rs`

## 認証（`lib.rs`）

- `build_backends`：Windows は `WindowsAuthenticator`、`--no-auth` は `LocalOnlyAuth`（`--dev-auth` は Linux 限定）
- `local_user`：「現在のユーザーで接続」。サービスは `PeerUser`（`winauth::windows::peer_user`）、`--no-auth` は `LocalOnlyAuth`、単体モードは起動トークンの Cookie（`tsumikiwin-api`）
- `check_no_auth`：`--no-auth` の起動条件（サービス・`--dev-auth` 併用・非ループバックで拒否）。条件を緩めない
- `LocalOnlyAuth`：パスワード認証を拒否し、現在のユーザー（非昇格）だけを返す。実行は `StdSpawner`。`Identity.token` は 0
- 仕様は `docs/SPEC.md` 5 章
- コンテナの自動起動（`spawn_autostart`）は本人のトークンだけで行う：サービスは `winauth::windows::session_user`（`WTSQueryUserToken`、非昇格）、単体・`--no-auth` は現在のユーザー。サービスで「サインインしていない間も動かす」を有効にした人は `winauth::unattended::s4u_user`（S4U、昇格を外す。`docs/RUNTIME.md` 5 章）。スケジュール実行（`spawn_schedule`）も同じ。経路を変えたら `docs/SPEC.md` 5.3 節と `docs/RUNTIME.md` 5 章を直す

## 保存先

- ルートは `paths::resolve(--data-dir, 退避先)`：指定 > EXE と同じフォルダ（書き込めるとき）> 退避先（サービス `%ProgramData%`、単体 `%LOCALAPPDATA%`）
- ファイルの場所は `Paths` のメソッドから取る。`join("…")` でパスを組み立てない。新しい種類のファイルは `Paths` にメソッドを足す
- `install` 後のサービスのルートは `%ProgramFiles%\TsumikiWin`。秘密を置くフォルダ（`data\`・`logs\`）は `setup.rs` で SYSTEM と Administrators だけに絞る。新しいフォルダを足したら権限設定も足す
- 既定の保存先を変えると既存の利用者のデータが見えなくなる。変えるなら `docs/STORAGE.md` に移行方法を書く

## 更新（`update.rs`）

- 仕様は `docs/SPEC.md` 8 章。配布 ZIP の名前・中身・`SHA256SUMS.txt` の形式（`release.yml`）に依存する。変えると、前の版から更新できなくなる
- 外部コマンドは `system_command`（`System32` の絶対パス）で呼ぶ。ハッシュの照合を外さない
- LocalSystem が実行・コピーするファイルは、権限を絞った `data\` の下に置く（サービスの保存先が EXE と同じフォルダでないときは更新しない）
- UAC で昇格した側（`update-fetch`）には版だけを渡す。昇格の前に用意したファイルやフォルダを渡さない
- 入れ替えと復元は一時フォルダのテストで確かめる。動いている EXE の入れ替えのテストは Windows だけで動く

## ログ

- `logging::init(&paths, &cfg, <プレフィックス>, console)` をプロセスの最初に 1 回呼び、戻り値をプロセス終了まで保持する（drop すると書き込まれない分が残る）
- プレフィックスはプロセスごと：`tsumikiwin`（画面アプリ）、`tsumikiwin-update`（更新の入れ替え）、`tsumikiwin-svc`、`tsumikiwin-standalone`
- `standalone` の標準出力は URL の 1 行だけ（CI の E2E が 1 行目を読む）。ログを標準出力に出さない
- wslc コマンドログはターゲット `wslc`（`wslc_runner::LOG_TARGET`）。アプリログ側のフィルターから除外している

## 設定

- 項目を足したら：`config.rs` の型と `Default`、必要なら `validate`、`docs/STORAGE.md` の例
- 解析失敗・不正値は既定値で起動して警告する（起動を止めない）

## 確認

```bash
cargo test -p tsumikiwin-svc --features dev-auth
cargo run -p tsumikiwin-svc -- standalone --data-dir ./.dev-data --wslc target/debug/fake-wslc
```

`setup.rs`・`winsvc.rs`・`eventlog.rs` と、`update.rs` のサービスの再起動・UAC・画面アプリの再起動は実機で未検証。変更したら実機確認が要ることを明記する。
