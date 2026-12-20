# TsuminiWin 初期仕様

0.x（先行版）時点の仕様のまとめ。詳しい設計の根拠は設計書 0.2（リポジトリ外）、実機で確かめた事実は `FACTS.md`、作業の進み具合は `PLAN.md`。

## 1. 目的

WSL 標準のコンテナ CLI `wslc.exe` を、Docker Desktop のような GUI で扱えるようにする。
`wslc` の機能を置き換えるのではなく、`wslc` を子プロセスとして実行し、その JSON 出力を画面に出す。

## 2. 動作モード

画面アプリ `tsuminiwin.exe` は引数なしで起動し、状態から動作を決める。

| モード | 条件 | 動作 |
|---|---|---|
| 単体モード | サービス未登録（または停止中） | プロセス内に HTTP サーバ（`127.0.0.1` の任意ポート）を立て、現在のユーザー権限で `wslc` を実行する。ログイン不要（起動ごとの起動トークン付き URL で入る） |
| サービス連携モード | サービス `TsuminiWinSvc` が登録・稼働中 | サービスが配信する `https://localhost:47800/` を表示する。Windows アカウントでログインし、そのユーザーのトークンで `wslc` を実行する |

- 3 秒ごとにサービスの状態を見て、モードを自動で切り替える（通知を出す）。
- 閉じる・最小化でタスクトレイに格納する。トレイから再表示・サービス登録／解除（UAC）・ログオン時の自動起動・終了。
- 二重起動は既存のウィンドウを前面に出す。

サービス `tsuminiwin-svc.exe` は LocalSystem で動き、`LogonUserW` で認証、`CreateProcessAsUserW` + Job Object でユーザー権限の `wslc` を起動する（SYSTEM のまま `wslc` を実行しない）。

## 3. 機能

- コンテナ・イメージ・ボリューム・ネットワークの一覧と操作（起動・停止・再起動・削除・実行・ログ）
- pull / push / build をジョブとして実行し、進捗の表示と取消
- 画面下のコンソール：画面操作で実行した `wslc` コマンド（`--env` などの値は伏せる）・結果・終了コード・所要時間・出力の先頭（4000 文字）を表示する。トップバーで表示・非表示（ブラウザーに保存）。wslc は並行して動くため、実行 1 回ごとにタブを分けて出力を混ぜない。タブの再利用は、同じ画面（要求の `X-TSW-Screen`）の実行が終わったタブに限る。実行中のジョブは WebSocket で出力を流す。「一覧」タブに全実行の 1 行要約。既定は操作・ジョブ・自動起動だけで、一覧取得は切り替えで出す。記録はユーザーと権限ごとにメモリ上に 300 件まで（他のユーザーからは見えない。再起動で消える。リソース使用量の定期収集は記録しない）
- サービス管理画面：サービスの登録・登録解除・開始・停止、起動方法（自動（遅延開始）・自動・手動・無効）の変更。単体モードは UAC で `tsuminiwin-svc` を昇格実行する。サービスの画面からは管理者モード（昇格）のセッションだけが操作でき、サービス自身（LocalSystem）が `sc` を実行する（停止・解除は応答の後に別プロセスで行う）。`wslc` は実行しない
- コンテナごとの起動方法（自動 / 手動）。「自動」のコンテナを設定ページで決めた順に起動する（5.3 節）。設定はユーザー（SID）ごとに DB に保存し、管理者モード（昇格）のコンテナは対象外
- ホームでコンテナのリソース使用量（CPU・メモリ・ネットワーク）を 10 秒ごとに収集してグラフ表示（直近 1 時間、メモリ上のみ。再起動で消える。ログイン中のみ収集）
- 通常権限と管理者権限（昇格トークン）は wslc の別セッション・別ストレージになるため、画面に現在のセッション名を表示
- 設定・データ・ログは既定で EXE と同じフォルダ。アプリログと wslc コマンドログを分けて残す（`STORAGE.md`）

## 4. 構成（Cargo ワークスペース）

| クレート | 役割 |
|---|---|
| `wslc-model` | wslc の JSON 出力（JSON Lines / inspect 配列）の型とパーサ |
| `wslc-commands` | 画面操作 → wslc 引数（シェル文字列を作らない引数ビルダー、引数インジェクション検証、ログ用の伏せ字表示） |
| `wslc-runner` | wslc 子プロセス実行。終了コード判定、一部失敗の突合、タイムアウト、ストリーム、wslc コマンドログ。Windows は `CreateProcessAsUserW` + Job Object |
| `winauth` | `LogonUserW` 認証、許可グループ、UAC トークン選択、プロファイルのロード |
| `tsuminiwin-api` | axum の REST / WebSocket。CSRF、Host/Origin 検査、ロックアウト、監査、ジョブ、リソース収集 |
| `tsuminiwin-svc` | サーバー本体（SCM、TLS = rustls + ring、設定、保存先、ログ、Web UI 埋め込み、イベントログ、`install` / `uninstall`、単体モード）。画面アプリからも lib として使う |
| `tsuminiwin-ui` | Web UI（Leptos CSR / wasm32、trunk でビルドし `tsuminiwin-svc` に埋め込む） |
| `tsuminiwin-desktop` | 画面アプリ `tsuminiwin.exe`（Tauri 2）。モード判定、トレイ、サービス登録・解除、自動起動 |

UI とバックエンドは HTTP(S) で分ける（Tauri IPC は使わない）。サービス連携時は Session 0 のサービスが認証と実行を担うため。理由は `DESIGN_COMPARISON.md`。

## 5. 認証と実行権限

### 5.1 実行権限（原則）

- `wslc` は **ログインしている本人のトークン** でだけ実行する。別のアカウント・SYSTEM・NetworkService・ネットワークユーザーのトークンで `wslc` を実行しない（禁止）。
- サービス本体（`TsuminiWinSvc`、LocalSystem）は接続の受付と認証だけを行い、`wslc` は実行しない。
- 管理者モードは **同じユーザーの昇格トークン** に限って許す（別ユーザーの権限は使わない）。wslc の別セッション（`wslc-cli-admin-<user>`）で実行し、画面に表示する。
- LocalSystem・NetworkService はパスワードでログインできないため、ログインの対象にならない。

### 5.2 認証の方式

| 起動 | 認証 | 接続先 | 実行者 |
|---|---|---|---|
| サービス（`service`、`install` 後） | Windows アカウント（`LogonUserW`）。許可グループ `TsuminiWinUsers` のメンバーだけ | `https://localhost:47800/`（ループバック既定） | ログインしたユーザー本人（`CreateProcessAsUserW`） |
| 単体モード（画面アプリ） | なし（起動ごとの起動トークン付き URL） | `127.0.0.1` の任意ポート（HTTP） | 現在のユーザー |
| 開発用 `--console` | Windows アカウント（サービスと同じ） | 設定どおり | ログインしたユーザー本人 |
| 開発用 `--console --no-auth` | なし。ログイン画面のアカウントが現在のユーザーと一致するときだけ通す | **ループバックのみ**（違えば起動しない） | 現在のユーザー（`StdSpawner`） |
| 開発用 `--dev-auth`（Linux・テスト専用） | 任意の `dev` パスワード | 設定どおり | 現在のユーザー |

- `--no-auth` は次の場合に起動を拒否する：サービスとして動くとき、`--dev-auth` と併用したとき、`server.bind` がループバック以外のとき。
- `--no-auth` では管理者モードを受け付けない（昇格しない）。別のアカウント名は拒否する。
- `--no-auth` の起動時は警告をアプリログに出す。本番（サービス）では使えないため、利用者の配布物（ZIP の説明）には載せない。
- `--dev-auth` は Windows の本番ビルドでは使えない（既存の制約）。

### 5.3 コンテナの自動起動の実行者

自動起動はログイン画面を通らずに `wslc` を実行するため、実行者を次に限る（5.1 節の原則どおり本人のトークンだけ）。

| 起動 | いつ | 実行者 |
|---|---|---|
| サービス | サービスの起動時（その時点で Windows にサインインしているユーザー）、以後は Windows へのサインインごと（SCM の `SESSION_CHANGE` / `WTS_SESSION_LOGON`） | そのサインインのトークン（`WTSQueryUserToken`）。許可グループ `TsuminiWinUsers` のメンバーだけ。昇格トークンは使わない。パスワードは保存しない |
| 単体モード（画面アプリ） | アプリの起動時 | 現在のユーザー |
| 開発用 `--console --no-auth` | 起動時 | 現在のユーザー |
| 開発用 `--console`（Windows 認証）・`--dev-auth` | 自動では行わない（設定ページの「今すぐ実行」だけ） | ログインしたユーザー本人 |

- Windows にサインインしていないユーザーのコンテナは、サービスが起動しても起動しない（トークンが無いため）。サインインした時点で起動する。
- 設定ページの「今すぐ実行」は、ログイン中のセッションのトークンで実行する。
- 失敗したコンテナは間隔を空けて再試行する（既定 10 秒・30 秒。`config.toml` の `[autostart]`）。結果は監査（event_id 1100、`container autostart`）とアプリログに残し、最後の結果を設定ページに出す（メモリ上のみ）。
- `[autostart] enabled = false` で、すべての起動方法の自動起動を止める。

## 6. セキュリティの要点

- `wslc` の引数は `Vec<OsString>` で組み立て、シェルを通さない。位置引数が `-` で始まるものは拒否する
- パスワードは引数に載せず標準入力で渡し、使い終わったら消去する（`zeroize`）
- 状態を変える API は CSRF トークン必須。Host / Origin を検査する。ログイン失敗はロックアウト
- サービスはループバックで待ち受ける。LAN 公開は正規の証明書の指定が必須
- サービス連携でログインできるのは許可グループ `TsuminiWinUsers` のメンバー（案A。サービスアカウント 1 つに絞る案は採らない）
- 単体モードは `127.0.0.1` の HTTP。Cookie は `HttpOnly; SameSite=Strict`、管理者モードは使えない

## 7. 配布

GitHub Releases の `TsuminiWin-v<版>-windows-x64.zip`（`tsuminiwin.exe` と `tsuminiwin-svc.exe`、`README.txt` = `dist-readme.txt`、`LICENSE`、`THIRD-PARTY-NOTICES.html`）。インストーラーは無い。

| コマンド | 動作 |
|---|---|
| `tsuminiwin.exe` | 画面アプリ（上記のモード判定） |
| `tsuminiwin-svc.exe service` | サービスとして起動（SCM が使う） |
| `tsuminiwin-svc.exe install` | 管理者。`%ProgramFiles%\TsuminiWin` へコピー、`data\` `logs\` の権限設定、許可グループ作成、イベントログのソース登録、サービス登録（遅延自動開始、`WSLService` 依存、失敗時 1 分後に再起動）と開始、自己署名証明書を信頼ストアへ登録 |
| `tsuminiwin-svc.exe uninstall` | 管理者。サービス削除、証明書削除、イベントログのソース削除。ファイル・設定・データ・ログ・許可グループは残す |
| `tsuminiwin-svc.exe service-start` / `service-stop` | 管理者。サービスの開始・停止（画面のサービス管理が UAC で呼ぶ） |
| `tsuminiwin-svc.exe service-start-type <delayed-auto\|auto\|manual\|disabled>` | 管理者。起動方法の変更（`sc config start=`） |
| `tsuminiwin-svc.exe standalone` | 単体サーバを前面で起動し URL を表示（開発・診断・E2E） |
| `tsuminiwin-svc.exe --console` | サービス本体を前面で起動（開発・診断）。`--no-auth` を付けると認証なし（5.2 節） |

## 8. 未実装・未検証

- 未実装：Exec タブ（ConPTY の対話端末）、Files タブ、`settings.yaml` 編集、名前付きパイプ SSO、証明書ピン留め、Compose、英語 UI（設計書 13 章のフェーズ 2 を含む）
- 実機（Windows 11 + wslc 3.0.5.0）で `wslc` の出力形式・終了コード・文字コード・管理者トークンの挙動は確認済み（`FACTS.md`）
- **サービスとしての導入（`LogonUserW` 認証、`CreateProcessAsUserW` での起動、`install`）は実機で未検証**（設計書 V-02・V-08・V-09）。サービスからのコンテナの自動起動（`WTSQueryUserToken`・サインイン通知）と、画面からのサービス管理（UAC 経由の開始・停止・起動方法の変更、サービス自身による停止・解除）も実機で未検証。そのためリリースは先行版（pre-release）
