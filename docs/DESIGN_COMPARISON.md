# デザイン提案書と現状の比較

比較対象：`rust_tauri_proposal.html`（Rust + Tauri 業務デスクトップアプリ提案書）と、`claude/peaceful-pasteur-lvx8ua` の現状実装。
モックアップは `design/mockup/index.html`（ブラウザで開くだけで表示）、撮影結果は `design/screenshots/`。

## 1. 結論

- **見た目と制作手順は採用する**。ダークネイビーのサイドバー、明るい作業領域、統計カード、グラフ、アクティビティ、テーブルの構成は、コンテナ管理（Docker Desktop 風）にそのまま使える。モックはこの方針で作成し、画面ごとの崩れ・横はみ出し・JS エラーが無いことを Playwright で確認した。
- **技術構成は採用しない部分がある**。提案書は「Tauri の IPC で Rust コマンドを呼ぶ」構成だが、本件は LocalSystem のサービスが Windows 認証（`LogonUserW`）とユーザー権限での `wslc` 起動を担うため、UI とバックエンドは HTTPS で分離する必要がある（設計書 3.1 節）。Tauri は表示用のシェルに留める。
- 現状の Web UI は機能の通し確認用の最小実装で、提案書のデザイン水準には達していない。**モックの確認後に、Leptos の UI へ反映する**のが次の作業。

## 2. 項目別の比較

| 項目 | 提案書 | 現状 | 判断 |
|---|---|---|---|
| バックエンド言語 | Rust | Rust（サービス・API・実行層すべて） | 一致 |
| デスクトップ基盤 | Tauri v2 + WebView2 | Tauri v2 のシェル（トレイ・自動起動）。ウィンドウは `https://localhost:47800/` を表示 | 一致（役割が違う） |
| UI ⇔ Rust の接続 | Tauri IPC / Commands | HTTPS REST + WebSocket（サービスが配信） | **不採用**。Session 0 のサービス・Windows 認証・ユーザー権限実行のため。ブラウザからも使える利点がある |
| フロントエンド | HTML / CSS / Vanilla JS（npm なし） | Leptos（Rust → WASM、trunk でビルド） | **現状維持を推奨**。型を API と共有でき、npm も不要。提案書の「静的ファイル＋Vanilla JS」は、Leptos の出力（静的ファイル）と同じ配布形態になる |
| npm 依存 | 最小化 | Rust 側は npm 不要。JS 資産は xterm.js のみ予定（Exec タブ、未実装） | 一致 |
| デザイン先行の手順 | モック → スクリーンショット改善 → 接続 | 先に機能を作り、後から見た目 | **採用**。今回モックを作成。今後は DESIGN.md / DESIGN_SYSTEM.md を整備 |
| 配色 | ネイビー `#172235`、スレート、ライトグレー `#f3f5f8`、ブルー `#4778c7` | 白基調の簡素な配色（ダーク対応は `prefers-color-scheme` のみ） | モックで採用済み。`mock.css` の変数をそのまま UI に移す |
| レイアウト | サイドバー、トップバー、統計カード、グラフ、アクティビティ、表 | サイドバー、表のみ | モックで採用済み |
| クイック検索 | （例には無い） | 無し | 設計書 5.1 節の要件。モックのトップバーに配置済み、UI は未実装 |
| グラフ | ECharts 等 | 無し（Stats タブ未実装） | 依存を増やさず、インライン SVG で描く案をモックで確認。`container stats` の出力形式は V-07 で確定後 |
| アイコン | Lucide | 文字記号 | モックは文字記号（外部依存なし）。Lucide を採るならライセンス（ISC）と同梱方法を決める |
| 権限（Capabilities） | 最小権限 | 外部ページに Tauri API を公開しない（権限は空） | 現状のほうが厳しく、問題なし |
| WebView2 | Runtime の導入状況を確認 | インストーラーに Evergreen ブートストラッパーを同梱 | 対応済み |
| Playwright による視覚確認 | 推奨 | 実画面で 1 回確認（ログイン → 一覧 → 停止） | 継続。モックの全画面で実施済み |
| 署名・更新配信・ロールバック | 別途設計 | **未設計**（インストーラーは未署名、自動更新なし） | **ギャップ**。社内配布方式が決まったら設計する |
| Rust 保守規約 | 非同期・所有権・エラー設計の規約を先に | `thiserror`、tracing、clippy `-D warnings`、`cargo-deny` で運用 | 一致。文書化は未実施 |
| プロジェクト構成 | `mockup/`、`frontend/`、`src-tauri/` | `design/mockup/`、`crates/*`（Cargo ワークスペース） | 提案書の構成を `design/` に取り込み済み。`src-tauri` はワークスペース内に統合 |
| 画面一覧・画面遷移 | 最初に設計 | 設計書 6 章に SCR-01〜90 | 一致。モックで 9 画面に対応 |

## 3. モックで確認したこと

撮影：`design/screenshots/{login,home,containers,images,jobs,settings,home-narrow}.png`（1440×900、狭幅 760）

- 画面切替（ハッシュ遷移）が動作し、横スクロールのはみ出しなし、コンソールエラーなし
- 狭幅（760px）ではサイドバーがアイコンだけに縮み、統計カードは 2 列、パネルは縦積みになる
- 当初のグラフはパネル幅に合わず左寄せだったため、SVG の幅を合わせて修正
- 設計書の要件のうち、一括操作バー、状態タグ（Running / Exited / 一部失敗 / dangling）、使用中・未使用の絞り込み、ログ・Inspect・Bind mounts・Exec・Stats の詳細タブ、ジョブの進捗と取消、ログイン画面の管理者モードを画面上に配置できた

## 4. 次の作業（確認後）

1. モックのレビュー（色・密度・文言）。気になる点を指示してもらう
2. `DESIGN.md` / `DESIGN_SYSTEM.md` を作成（変数、部品、状態の定義）
3. `tsuminiwin-ui` の CSS をモックのデザインへ移行し、ホームの統計・イベントを API から表示（Playwright で再確認）
4. 実機の出力（`tools/collect-wslc-facts.ps1` の結果）で、モックの仮データと JSON の形を突き合わせる

## 5. 実機で確認してほしいこと

`tools/collect-wslc-facts.ps1` を Windows 11 + WSL 3.x の PowerShell で実行し、生成された `tsuminiwin-facts-*.txt` を渡してほしい。読み取り専用のコマンドだけを実行し、コンテナの作成・削除はしない。

| 確認項目 | 取得される内容 | 影響する箇所 |
|---|---|---|
| V-01 | 通常権限と管理者権限のトークンの違い（グループ、特権） | 管理者モードの設計（設計書 8.5） |
| V-03 | 出力の先頭バイト（UTF-8 / UTF-16） | 文字コード判定 |
| V-04 | volume / network / stats / events / system info / version / inspect の JSON | 型定義、画面の列 |
| V-05 | WSL 関連サービス名 | サービスの依存関係 |
| V-06 | `settings.yaml` の場所の候補 | 設定画面 |
| V-07 | `container stats` が 1 回で終わるか、ストリームか | Stats タブの取得方式 |
| 7.4 | 存在しないコンテナの削除時の終了コード | 戻り値判定表の裏取り |

V-02（サービスからの `CreateProcessAsUserW`）と V-08（ログオフ中の動作）は、サービスのインストール後に別途確認する。
