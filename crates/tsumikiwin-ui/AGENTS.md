# AGENTS.md — tsumikiwin-ui（画面）

Web UI。Leptos 0.8 の CSR を wasm32 にビルドし（`trunk build`）、`tsumikiwin-svc` が `dist/` を埋め込んで配信する。
単体モード（`http://127.0.0.1:<任意>/`）とサービス連携モード（`https://localhost:47800/`）で同じ画面を使う。

## ファイル

- `src/lib.rs`：ログイン、レイアウト（サイドバー・トップバー）、ページ切替
- `src/pages.rs`：各画面（ホーム、コンテナ、イメージ、ボリューム、ネットワーク、ジョブ、サービス、設定）
- `src/image_build.rs`：イメージのビルドのダイアログ（シークレットの入力）
- `src/secrets.rs`：共通のシークレットの画面と、コンテナの作成での選択（接頭辞と置き場所は `tsumikiwin-shared` から使う）
- `src/ports.rs`：公開ポートをブラウザーで開くリンクと、除外リストの設定ページのパネル（URL と除外の判定は `tsumikiwin-shared`）
- `src/remote.rs`：接続先（SSH 接続先の登録と切り替え）。操作の対象と、対象で変わる文言は `tsumikiwin-shared` の `remote`
- `src/data.rs`：設定ページの「保存データ」（接続先ごとの記録の量と削除）
- `src/worker.rs`：設定ページの「常駐処理」（状態、停止と開始）
- `src/unattended.rs`：設定ページの「サインインしていない間も動かす」（切替、確認、最後の結果）
- `src/update.rs`：更新（設定ページのパネル、トップバーの「更新あり」、変更履歴の表示）
- `src/map.rs`：接続図（データ、設定の変更、線の図）。線の図の線は描画の後に要素の位置を測って SVG で描く。入力欄は行の増減のときだけ作り直す
- `src/map/blocks.rs`：積み木の図の描画（配置と線の通り道の計算は `tsumikiwin-shared` の `map`）
- 画面に触れない型・計算・文言は `crates/tsumikiwin-shared` に置く（サーバーと共有し、wasm32 なしでテストできる）
- `src/schedule.rs`：スケジュール（一覧、編集、実行の記録）
- `src/terminal.rs`：コンテナのターミナル（同梱の xterm.js を `wasm_bindgen` で呼ぶ。通信の形式は `tsumikiwin-api` の `ws::container_exec`）
- `vendor/`：同梱している xterm.js。編集しない。更新の手順は `vendor/README.md`
- `src/charts.rs`：インライン SVG のグラフ
- `src/console.rs`：画面下のコンソール（実行した wslc コマンドと結果。実行ごとにタブ、同じ画面の終わったタブだけ再利用。トップバーで表示・非表示、ブラウザーに保存）
- 画面を切り替えるときは `api::set_screen` を先に呼ぶ（要求に `X-TSW-Screen` を付け、コンソールのタブを画面ごとに分ける）。定期処理は `pages::every`（破棄時に止まる）を使う
- `src/api.rs`：API クライアント（同一オリジン、状態を変える操作は CSRF ヘッダー付き）
- `style/app.css`：唯一のスタイルシート
- 見本：`design/mockup/`（ブラウザで開くだけで表示）、`design/screenshots/`

## デザイン

配色・配置・部品・文言は `docs/DESIGN_FRONTEND.md` に従う。見た目を変えたら同じコミットで直す。

- 色は `app.css` の `:root` の変数を使う。変数を足したら `design/mockup/mock.css` にも同じ値を足す（変数名は一部異なる）
- 取り消せない操作の前には必ず確認を出す。操作中のセッション名は常に見えるようにする
- 狭幅（900px 以下）で横スクロールを出さない

## 制約

- 外部資産（CDN・Web フォント・アイコンフォント）を使わない。アイコンは文字記号、グラフはインライン SVG
- JavaScript のライブラリは npm の配布物を `vendor/` に置いて `index.html` から読む。足すときは `about.hbs` に版とライセンス文を書く
- CSP（`script-src 'self' 'wasm-unsafe-eval'`）に従う。インラインスクリプトを足さない
- `index.html` の `data-wasm-opt="0"` は外さない（trunk の `wasm-opt` が最新の rustc の出力で失敗したため）

## 確認

```bash
cargo clippy -p tsumikiwin-ui --target wasm32-unknown-unknown
cargo test -p tsumikiwin-ui                # 画面に触れない部分のテスト
(cd crates/tsumikiwin-ui && trunk build)   # dist/ を作り直してから tsumikiwin-svc をビルドする
```

見た目を変えたら、`tests/e2e/` の Playwright で崩れ・横はみ出し・コンソールエラーが無いことを確かめ、必要なら `design/screenshots/` を撮り直す。
