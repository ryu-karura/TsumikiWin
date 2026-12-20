# AGENTS.md — TsuminiWin

AI エージェント（Claude Code・GitHub Copilot など）向けの作業指示。人向けの説明は `README.md` と `docs/`。
フォルダ固有の指示は、そのフォルダの `AGENTS.md` にある（下の一覧）。ここには全体に共通することだけを書く。

## プロジェクト

`wslc.exe`（WSL のコンテナ CLI）を GUI で操作する Windows 向けツール。Rust の Cargo ワークスペース。
仕様の全体像は `docs/SPEC.md`、保存先とログは `docs/STORAGE.md`、実機で確かめた wslc の挙動は `docs/FACTS.md`。

```text
crates/wslc-model        wslc の JSON 出力の型
crates/wslc-commands     画面操作 → wslc 引数（AGENTS.md あり）
crates/wslc-runner       wslc の実行・判定・wslc コマンドログ
crates/winauth           Windows 認証・トークン
crates/tsuminiwin-api    REST / WebSocket（axum）
crates/tsuminiwin-svc    サーバー本体・保存先・ログ・install（AGENTS.md あり）
crates/tsuminiwin-ui     Web UI（Leptos / wasm32）（AGENTS.md あり：デザイン指針）
crates/tsuminiwin-desktop 画面アプリ tsuminiwin.exe（Tauri 2）
design/                  モックアップとスクリーンショット
docs/                    仕様・事実・計画
tests/e2e/               Playwright の E2E
tools/                   実機で wslc の事実を採取する PowerShell
```

## コマンド（CI と同じ）

```bash
cargo fmt --all -- --check
cargo clippy --workspace --exclude tsuminiwin-ui --exclude tsuminiwin-desktop --all-targets --features tsuminiwin-svc/dev-auth
cargo test  --workspace --exclude tsuminiwin-ui --exclude tsuminiwin-desktop --features tsuminiwin-svc/dev-auth
cargo clippy -p tsuminiwin-ui --target wasm32-unknown-unknown
```

- Linux で `tsuminiwin-desktop` はビルドできない（Tauri が GTK を要求する）。Windows 固有のコード（`#[cfg(windows)]`）と desktop は GitHub Actions の Windows ジョブで確認する
- `wslc` は Linux に無い。テストは偽物 `fake-wslc`（`crates/wslc-runner/src/bin/fake-wslc.rs`）を使う
- `--dev-auth` は任意の `dev` パスワードを通す開発専用。Windows 本番ビルドでは使えない

## 規約

- 言語：コメント・doc コメント・ユーザー向けメッセージ・ドキュメント・コミットメッセージは日本語。識別子は英語
- 書式：`rustfmt.toml`（`max_width = 140`）。clippy の警告は残さない
- エラーは `anyhow`（アプリ側）と `thiserror`（ライブラリ側）。ユーザーに見える文言は「何が・どうすればよいか」を書く
- ログは `tracing`。`println!` / `eprintln!` はコマンドラインの出力（`install` の進捗など）に限る
- 新しい依存は最小限に。追加したら `cargo deny check`（`deny.toml`）に通るライセンスか確かめる

## 守ること（セキュリティ）

- `wslc` はシェルを通さず `WslcCommand`（`Vec<OsString>`）で実行する。文字列を連結してコマンドを作らない
- パスワード・トークンを引数・ログ・エラーメッセージに出さない。秘密は標準入力で渡し `zeroize` する
- サービス（LocalSystem）のまま `wslc` を実行しない。必ずログインユーザーのトークンで起動する
- 状態を変える API には CSRF 検査を付ける。Host / Origin 検査を外さない
- 実行権限は **ログイン中の本人のトークン** だけ。別アカウント・SYSTEM・NetworkService で `wslc` を実行しない。管理者モードは同じユーザーの昇格トークンに限る（`docs/SPEC.md` 5 章）
- 認証の経路（サービス・単体・`--console`・`--no-auth`）を変えるときは `docs/SPEC.md` 5.2 節の表（コンテナの自動起動の実行者は 5.3 節）を同じコミットで直す
- `--no-auth` は開発専用。サービスやループバック以外で起動できないこと、管理者モードを受け付けないこと、別アカウントを拒否することを外さない

## 保存先とログ

- 設定・データ・ログの場所は `tsuminiwin_svc::paths::Paths` だけで決める。既定は EXE と同じフォルダ。パスを直書きしない
- アプリログは通常の `tracing`。wslc の実行記録は `wslc_runner` がターゲット `wslc` に出し、`logs\wslc\` に分けて保存する。ほかのコードでターゲット `wslc` を使わない
- 場所・ファイル名・ログ項目を変えたら `docs/STORAGE.md` と `docs/dist-readme.txt` を直す

## ドキュメントの分担

| 置き場所 | 書くこと |
|---|---|
| `README.md` | 概要、使い方、保存先の要約、開発の始め方、文書の索引。短く保つ |
| `docs/SPEC.md` | 初期仕様（モード、機能、構成、セキュリティ、配布、未実装） |
| `docs/STORAGE.md` | 保存先・ログ・`config.toml` |
| `docs/FACTS.md` | 実機で確かめた事実だけ（推測は書かない） |
| `docs/PLAN.md` | 進み具合と未確認事項 |
| フォルダの `AGENTS.md` | そのフォルダで作業するときの指示（設計の全文は書かず、docs を参照させる） |

挙動を変えたら、対応する文書を同じコミットで直す。

## 実機で未確認のこと

サービスとしての導入（`LogonUserW`、`CreateProcessAsUserW`、`install` / `uninstall`）は実機で未検証。これらを変えるときは、実機確認が要ることをコミットや PR の説明に書く。
