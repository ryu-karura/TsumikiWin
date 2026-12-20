# AGENTS.md — tsuminiwin-ui（画面）

Web UI。Leptos 0.8 の CSR を wasm32 にビルドし（`trunk build`）、`tsuminiwin-svc` が `dist/` を埋め込んで配信する。
単体モード（`http://127.0.0.1:<任意>/`）とサービス連携モード（`https://localhost:47800/`）で同じ画面を使う。

## ファイル

- `src/lib.rs`：ログイン、レイアウト（サイドバー・トップバー）、ページ切替
- `src/pages.rs`：各画面（ホーム、コンテナ、イメージ、ボリューム、ネットワーク、ジョブ、サービス、設定）
- `src/charts.rs`：インライン SVG のグラフ
- `src/console.rs`：画面下のコンソール（実行した wslc コマンドと結果。実行ごとにタブ、同じ画面の終わったタブだけ再利用。トップバーで表示・非表示、ブラウザーに保存）
- 画面を切り替えるときは `api::set_screen` を先に呼ぶ（要求に `X-TSW-Screen` を付け、コンソールのタブを画面ごとに分ける）。定期処理は `pages::every`（破棄時に止まる）を使う
- `src/api.rs`：API クライアント（同一オリジン、状態を変える操作は CSRF ヘッダー付き）
- `style/app.css`：唯一のスタイルシート
- 見本：`design/mockup/`（ブラウザで開くだけで表示）、`design/screenshots/`

## デザイン指針

基準は `design/mockup/mock.css` と `index.html`。迷ったらモックに合わせる。経緯は `docs/DESIGN_COMPARISON.md`。

### 配色（`app.css` の `:root` 変数を使う。色を直書きしない）

| 変数 | 用途 |
|---|---|
| `--nav` `#172235` / `--nav2` | サイドバー（ダークネイビー）、選択中の項目 |
| `--bg` `#f3f5f8` / `--panel` `#fff` | 作業領域の背景 / パネル・表・カード |
| `--ink` / `--muted` | 本文 / 補足 |
| `--line` | 区切り線 |
| `--accent` / `--accent2` | 主操作ボタン・リンク / その淡色 |
| `--ok` / `--ng` / `--warn` | 成功・稼働中 / 失敗・削除 / 注意 |

新しい色が要るときは変数を足し、モックの `mock.css` にも同じ値を足す。

### 配置

- 左にサイドバー（224px。900px 以下は 64px のアイコンだけ）、右に作業領域。上端にトップバー（接続ランプ・セッション名）
- ページ先頭は `.heading`（`h1` と 1 行の説明、右に主操作）
- 一覧は `table`（ヘッダー `th` は淡いグレー、行ホバー、操作列 `td.act` は右寄せ）。上に `.bar`（一括操作・絞り込み）
- 数値の要約は `.stats` の `.stat` カード（4 列、狭幅は 2 列）。まとまりは `.panel`、2 段組は `.grid2`
- 狭幅（900px 以下）で横スクロールが出ないこと

### 部品と状態

- ボタン：通常、`.primary`（ページに 1 つ）、`.danger`（削除など取り消せない操作）、`.ghost`。実行中・不可は `disabled`
- 状態タグ：`.badge`（稼働中は `.badge.run`）。Running / Exited / 一部失敗 / dangling を色と文字の両方で示す
- 結果：`.msg.ok` / `.msg.ng`。失敗は wslc のエラー文をそのまま見せ、何をすればよいかを添える
- 確認：取り消せない操作（削除・prune）は `.dialog` で対象を列挙して確認する
- 空：`.empty` に「何も無い理由と次の操作」を書く
- ログ・出力：`pre.log`（等幅、暗背景）。実行するコマンドの表示は `code.cmd`

### 文言

- 日本語。ボタンは動詞（「起動」「停止」「削除」）、見出しは名詞
- wslc の用語（container / image / volume / network）は画面ではカタカナ（コンテナ・イメージ・ボリューム・ネットワーク）
- 管理者モードでは、どのセッション（`wslc-cli-admin-<user>` など）を操作中かを常に見えるようにする

### 制約

- 外部資産（CDN・Web フォント・アイコンフォント）を使わない。アイコンは文字記号、グラフはインライン SVG
- CSP（`script-src 'self' 'wasm-unsafe-eval'`）に従う。インラインスクリプトを足さない
- 一覧の更新は 10 秒ごとのポーリング。ログ・イベントは WebSocket。画面下のコンソールは表示中だけ 2 秒ごとに差分（`after`）を取る

## 確認

```bash
cargo clippy -p tsuminiwin-ui --target wasm32-unknown-unknown
(cd crates/tsuminiwin-ui && trunk build)   # dist/ を作り直してから tsuminiwin-svc をビルドする
```

見た目を変えたら、`tests/e2e/` の Playwright で崩れ・横はみ出し・コンソールエラーが無いことを確かめ、必要なら `design/screenshots/` を撮り直す。
