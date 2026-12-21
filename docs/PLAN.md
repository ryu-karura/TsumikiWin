# TsuminiWin 実装計画とチェックリスト

設計書 0.2 / 検討書 0.2 に基づく。各段階の終わりに検証コマンドで確認してから次へ進む。

検証環境の制約：開発コンテナは Linux。Windows 固有コードは `cargo check --target x86_64-pc-windows-msvc` で型検査、実機動作は Windows 11 + WSL 3.x が必要（設計書 12 章 V-01〜V-09）。

## 段階

| # | 段階 | 内容 | 検証 | 状態 |
|---|---|---|---|---|
| 0 | 計画 | 本書 | ― | [x] |
| 1 | ワークスペース | `Cargo.toml`、`rust-toolchain.toml`、`deny.toml`、`about.toml`、README、LICENSE 確認 | `cargo metadata` | [x] |
| 2 | wslc-model | JSON Lines / inspect 配列の serde 型、`<none>` → None | 単体テスト | [x] |
| 3 | wslc-commands | 画面操作 → 引数ビルダー（7.6 節の全コマンド） | 単体テスト（インジェクション含む） | [x] |
| 4 | wslc-runner | 戻り値判定表（7.4）、エラー分類（7.5）、一部失敗の ID 突合、Windows 実行（CreateProcessAsUserW・Job Object）、開発用の通常実行 | 単体＋偽 wslc での結合テスト、Windows 型検査 | [x] |
| 5 | winauth | LogonUserW、許可グループ、トークン、プロファイル（Windows）。非 Windows はスタブ | Windows 型検査 | [x] |
| 6 | tsuminiwin-api | axum：認証、Cookie、CSRF、Host 検査、ロックアウト、コンテナ／イメージ／ボリューム／ネットワーク API、セキュリティヘッダー | 結合テスト（偽 wslc ＋ 偽認証） | [x] |
| 7 | tsuminiwin-svc | 設定読込、TLS（rustls + ring、rcgen）、SCM 連携、コンソール実行モード | 起動して API 疎通、Windows 型検査 | [x] |
| 8 | web-ui | Leptos CSR（ログイン、コンテナ一覧・操作、イメージ、ボリューム、ネットワーク） | `cargo check --target wasm32-unknown-unknown` | [x] |
| 9 | desktop | Tauri 2 シェル、トレイ | Windows 型検査（可能な範囲） | [x] |
| 10 | setup | 単一 EXE の `install` / `uninstall`（サービス登録・回復設定・グループ・証明書）。旧 NSIS インストーラーは廃止 | Windows 実機（未確認） | [x] |
| 11 | GitHub Actions | CI（fmt・clippy・test・Windows check・wasm・deny）、リリース、依存更新 | YAML 構文検査 | [x] |
| 12 | 総点検 | 設計書との対応表、未実装一覧 | 全検証再実行 | [x] |

## 実装しない／後回し（設計書 13 章）

- フェーズ 2 以降：Files タブ、ボリューム Clone/Export、名前付きパイプ SSO、Compose
- 実機が必要な検証 V-01〜V-09：実装は設計書の仮定で書き、未確認として記録する

## 実装状況メモ（最新）

- 完了：段階 0〜11。Linux で単体・結合テスト、HTTPS サービスの実起動、Web UI（Playwright）でログイン→一覧→停止まで確認済み
- Windows 固有コード（`CreateProcessAsUserW`・`LogonUserW`・SCM・イベントログ）は GitHub Actions（windows-latest）で型検査・clippy・テスト。**実機での動作は未確認**（V-01〜V-09）
- 実機採取で確認済み：V-01（昇格トークンは別セッション `wslc-cli-admin-<user>`）、V-03、V-04、V-05、V-06、V-07。詳細は `docs/FACTS.md`。未確認：V-02、V-08、V-09、`--session` の指定規則、UI でのセッション名表示。
- 未実装：Exec（ConPTY）、Files、`settings.yaml` 編集、名前付きパイプ SSO、証明書ピン留め、Compose、英語 UI
- 実装中に判明：HTTP/2 には Host ヘッダーが無い（`:authority` で判定するよう修正）、trunk のインライン初期化スクリプトは CSP でブロックされる（SHA-256 ハッシュを CSP に自動追加）、trunk の `wasm-opt` は最新 rustc の出力で失敗するため無効化
- GitHub Actions（5 ジョブ＋インストーラー検証）が全て成功。配布は単一 EXE の ZIP に変更（`install` / `uninstall` は実機未確認）
- 保存先を「EXE と同じフォルダ」（書き込めなければ従来の場所）に変更し、アプリログ（`logs\app\`）と wslc コマンドログ（`logs\wslc\`）を分けた（`docs/STORAGE.md`）。画面アプリもログを残す。初期仕様は `docs/SPEC.md` にまとめ、AI エージェント向けの指示を `AGENTS.md`（各フォルダ）に置いた
- イメージ・ボリュームのエクスポート・インポートと、エクスポート先の履歴を追加。偽 wslc で確認済み。**実機で未確認**：`container run` の Windows パスのボリューム指定と `:ro`、補助コンテナの `tar`、`image save` / `load`、サービスからのファイル有無の確認
- 起動コマンドなどの入力欄、作り直し、実行テンプレート、自動起動の待ち時間を追加。**実機で未確認**：作り直しが読む `container inspect` の項目名（`HostConfig` の `PortBindings`・`RestartPolicy`・`NanoCpus`・`Memory`・`Binds`、`Mounts`、`Config.Cmd`）
- 画面下のコンソール（実行した wslc コマンドと結果。表示・非表示を切替）を追加
- サービス管理画面（登録・解除・開始・停止・起動方法）を追加し、0.3.0 を先行版として公開（コンソールは 0.3.1）。UAC 経由の操作とサービス自身による停止・解除は実機で未確認
- コンテナの自動起動（自動 / 手動）を追加し、設定ページを作り直した（`docs/SPEC.md` 5.3 節）。サービスからの自動起動（`WTSQueryUserToken`・サインイン通知）は実機で未確認
- 認証の仕様を確定（`docs/SPEC.md` 5 章）：実行は本人のトークンだけ、管理者モードは同一ユーザーの昇格に限る、`--console --no-auth`（ループバックのみ・現在のユーザー）を追加。サービスの許可は案A（グループ）のまま
- ログイン画面を全起動方法の最初の画面にし、「現在のユーザー」（パスワードなし）と「別のユーザー」（ユーザー名・パスワード）を選ぶ形にした（`docs/SPEC.md` 5.2 節）。サービスでの「現在のユーザー」（接続元プロセスの特定、WebView2・ブラウザーからの接続）は**実機で未確認**（0.4.0）
