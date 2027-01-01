# AGENTS.md — TsumikiWin

AI エージェント（Claude Code・GitHub Copilot など）向けの作業指示。人向けの説明は `README.md` と `docs/`。
フォルダ固有の指示は、そのフォルダの `AGENTS.md` にある（下の一覧）。ここには全体に共通することだけを書く。

## プロジェクト

`wslc.exe`（WSL のコンテナ CLI）を GUI で操作する Windows 向けツール。Rust の Cargo ワークスペース。
仕様の全体像は `docs/SPEC.md`、プロセスとアカウントの構成は `docs/RUNTIME.md`、画面のデザイン方針は `docs/DESIGN_FRONTEND.md`、保存先とログは `docs/STORAGE.md`、実機で確かめた wslc の挙動は `docs/FACTS.md`。

```text
crates/wslc-model        wslc の JSON 出力の型と解釈
crates/wslc-commands     画面操作 → wslc 引数、SSH 接続先の docker・podman への変換（AGENTS.md あり）
crates/wslc-runner       wslc の実行と SSH の通信・判定・wslc コマンドログ
crates/tsumikiwin-shared Web UI とサーバーで共有する型・計算・文言（wasm32 でもビルドする）
crates/winauth           Windows 認証・トークン
crates/tsumikiwin-api    REST / WebSocket（axum）
crates/tsumikiwin-svc    サーバー本体・保存先・ログ・install（AGENTS.md あり）
crates/tsumikiwin-ui     Web UI（Leptos / wasm32）（AGENTS.md あり）
crates/tsumikiwin-desktop 画面アプリ tsumikiwin.exe（Tauri 2）
CHANGELOG.md             変更履歴（アプリに埋め込み、リリースの説明にも使う）
templates/               コンテナのテンプレート（JSON。配布物に入れない）
design/                  モックアップとスクリーンショット
docs/                    仕様・デザイン方針・事実・未実装の一覧
tests/e2e/               Playwright の E2E
tools/                   実機で wslc の事実を採取する PowerShell
```

## コマンド（CI と同じ）

```bash
cargo fmt --all -- --check
cargo clippy --workspace --exclude tsumikiwin-ui --exclude tsumikiwin-desktop --all-targets --features tsumikiwin-svc/dev-auth
cargo test  --workspace --exclude tsumikiwin-ui --exclude tsumikiwin-desktop --features tsumikiwin-svc/dev-auth
cargo clippy -p tsumikiwin-ui --target wasm32-unknown-unknown
cargo test  -p tsumikiwin-ui
```

- `tsumikiwin-desktop` は Linux では GTK と WebKitGTK が無いとビルドできない。desktop と Windows 固有のコード（`#[cfg(windows)]`）は、Windows か GitHub Actions の Windows ジョブで確認する
- GitHub Actions の CI（`ci.yml`）・配布物ビルド（`build-binaries.yml`）・脆弱性検査（`advisories.yml`）は手動実行だけ。自動では動かない
- `wslc` は Linux に無い。テストは偽物 `fake-wslc`（`crates/wslc-runner/src/bin/fake-wslc.rs`）を使う。SSH 接続先のテストは、テストの中で動かす偽の SSH サーバー（`crates/wslc-runner/tests/sshd/mod.rs`）
- `--dev-auth` は任意の `dev` パスワードを通す開発専用。Windows 本番ビルドでは使えない

## 規約

- 言語：コメント・doc コメント・ユーザー向けメッセージ・ドキュメント・コミットメッセージは日本語。識別子は英語
- 書式：`rustfmt.toml`（`max_width = 140`）。clippy の警告は残さない
- wslc の出力の解釈はサーバー側（`wslc-model` / `tsumikiwin-api`）で行い、画面は API の値を使う。Web UI とサーバーの両方で使う処理は `tsumikiwin-shared` に置き、片方に書き写さない
- エラーは `anyhow`（アプリ側）と `thiserror`（ライブラリ側）。ユーザーに見える文言は「何が・どうすればよいか」を書く
- ログは `tracing`。`println!` / `eprintln!` はコマンドラインの出力（`install` の進捗など）に限る
- 新しい依存は最小限に。追加したら `cargo deny check`（`deny.toml`）に通るライセンスか確かめる

## 守ること（セキュリティ）

- `wslc` はシェルを通さず `WslcCommand`（`Vec<OsString>`）で実行する。文字列を連結してコマンドを作らない。例外は、SSH の接続先に渡す 1 本の文字列だけ（`wslc-commands` の `ssh.rs` が、すべての引数を引用して作る）
- パスワード・トークンを引数・ログ・エラーメッセージに出さない。秘密は標準入力で渡し `zeroize` する
- サービス（LocalSystem）のまま `wslc` を実行しない。必ずログインユーザーのトークンで起動する
- 状態を変える API には CSRF 検査を付ける。Host / Origin 検査を外さない
- 実行権限は **ログイン中の本人のトークン** だけ。別アカウント・SYSTEM・NetworkService で `wslc` を実行しない。管理者モードは同じユーザーの昇格トークンに限る（`docs/SPEC.md` 5 章）
- 認証の経路（サービス・単体・`--console`・`--no-auth`）を変えるときは `docs/SPEC.md` 5.2 節の表（自動起動とスケジュールの実行者は 5.3 節）を同じコミットで直す
- `--no-auth` は開発専用。サービスやループバック以外で起動できないこと、管理者モードを受け付けないこと、別アカウントを拒否することを外さない

## 保存先とログ

- 設定・データ・ログの場所は `tsumikiwin_svc::paths::Paths` だけで決める。既定は EXE と同じフォルダ。パスを直書きしない
- アプリログは通常の `tracing`。wslc の実行記録は `wslc_runner` がターゲット `wslc` に出し、`logs\wslc\` に分けて保存する。ほかのコードでターゲット `wslc` を使わない
- 場所・ファイル名・ログ項目を変えたら `docs/STORAGE.md` と `docs/dist-readme.txt` を直す

## ドキュメントの分担

| 置き場所 | 書くこと |
|---|---|
| `README.md` | 概要、使い方、保存先の要約、開発の始め方、文書の索引。短く保つ |
| `docs/SPEC.md` | 現在の仕様（モード、機能、構成、セキュリティ、配布） |
| `docs/COMMANDS.md` | 画面・API ごとに使うコマンドと、`wslc`・`docker`・`podman` の違い（テストがコードと照合する） |
| `docs/REMOTE.md` | SSH 接続先の `docker`・`podman` の操作の仕様 |
| `docs/RUNTIME.md` | プロセス・スレッド・アカウント・ファイルの構成（種別ごと）と、サインインしていない間の動作 |
| `docs/DESIGN_FRONTEND.md` | 現在の画面デザイン方針（配色、配置、部品、文言） |
| `docs/STORAGE.md` | 保存先・ログ・`config.toml` |
| `docs/FACTS.md` | 実機で確かめた事実だけ（推測は書かない） |
| `docs/PLAN.md` | 未実装の一覧だけ（済んだら消す）。実機で未確認の項目は issue #49 にまとめ、ここには書かない |
| `docs/dist-readme.txt` | 配布 ZIP に `README.txt` として同梱する利用者向けの説明（開発者向けのことは書かない） |
| `templates/README.md` | テンプレートの一覧・使い方・形式 |
| フォルダの `AGENTS.md` | そのフォルダで作業するときの指示（設計の全文は書かず、docs を参照させる） |
| `CHANGELOG.md` | 変更履歴（下の「変更履歴」の決まり）。アプリとリリースの説明に表示される |

### 変更履歴（`CHANGELOG.md`）

コードを変えたら、**同じコミットで** `CHANGELOG.md` の「未リリース」に追記する。

- `.md` ファイルだけの修正は書かない
- 節は「追加」「変更」「修正」「削除」「セキュリティ」から選ぶ。1 項目 1〜2 文で、利用者から見て何が変わったかを書く（ファイル名や内部の構造は書かない）。利用者に見えない変更（整理・テスト・CI）は、まとめて短く書く
- まだリリースしていない変更を直したときは、項目を増やさず、元の項目を書き換える
- アプリは見出し・箇条書き・`` `コード` `` だけを表示する。リンク・表・太字は使わない
- 版を上げるとき（`Cargo.toml` の `version`）は、「未リリース」の内容を `## <版> - <YYYY-MM-DD>` の節に移し、空の「未リリース」を残す。この節が無いと、テストとリリースのワークフローが失敗する

### 文書の直し漏れを防ぐ

文書には **現在の事実だけ** を書く。検討の経緯・完了した作業・古い状態は残さず書き換える（履歴は git で見る）。
挙動を変えたら、次の文書を **同じコミットで** 直す。

| 変えたもの | 直す文書 |
|---|---|
| コード全般（`.md` だけの修正は除く） | `CHANGELOG.md` |
| 機能・動作モード・API・コマンドライン引数 | `docs/SPEC.md`、`docs/PLAN.md`（実装が済んだ項目を消す）。実機で未確認のことは issue #49 に足す |
| API のルート、`wslc` / `docker` / `podman` の引数 | `docs/COMMANDS.md`（コードより先に直す） |
| SSH 接続先の動作 | `docs/REMOTE.md`（コードより先に直す） |
| 起動・ログイン・サービス登録など利用者の操作 | `README.md`、`docs/SPEC.md`、`docs/dist-readme.txt` の 3 つとも |
| 認証・実行権限 | `docs/SPEC.md` 5 章と、2 章のモードの表、`docs/RUNTIME.md` |
| プロセス・スレッド・定期の処理の追加や変更 | `docs/RUNTIME.md` |
| 保存先・ログ・`config.toml` | `docs/STORAGE.md`、`README.md`、`docs/dist-readme.txt` |
| 画面の見た目・配置・部品 | `docs/DESIGN_FRONTEND.md`。接続図を変えたら、`README.md` に載せた `design/screenshots/real-map-blocks.png`（積み木）と `real-map.png`（線の図）を、スケジュールの編集画面を変えたら `real-schedule-backup.png` と `real-schedule-cert.png` も撮り直す |
| wslc の実機での確認結果 | `docs/FACTS.md`（該当する行を書き換える）。issue #49 のチェックを付ける |
| リリース・配布物・CI（`.github/workflows/`） | `README.md`、`docs/SPEC.md` 7 章 |
| 文書の追加・改名・削除 | `README.md` の文書一覧、上の分担表、各 `AGENTS.md`、`.github/copilot-instructions.md` |

コミットの前に、変えた機能名・ファイル名・設定名・画面の文言を `git grep` で探し、古い記述がほかの文書に残っていないことを確かめる。

## 実機で未確認のこと

サービスとしての導入（`LogonUserW`、`CreateProcessAsUserW`、`install` / `uninstall`）は実機で未検証。未確認の項目の一覧は issue [#49](https://github.com/ryu-karura/TsumikiWin/issues/49)。これらを変えるときは、実機確認が要ることをコミットや PR の説明に書く。
