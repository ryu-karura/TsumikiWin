# TsuminiWin

WSL 標準のコンテナ CLI `wslc.exe` を、Docker Desktop のような GUI で扱う Windows 向け管理ツールです。
Windows サービスとして常駐し、Windows アカウントで認証して、ログインユーザーの権限で `wslc` を実行します。実装言語は Rust です。

- 設計：`docs/` と設計書 0.2（構成・画面・wslc 連携・認証）
- ライセンス：MIT（`LICENSE`）。依存ライブラリの表記は `THIRD-PARTY-NOTICES.html`（リリース物に同梱）
- 実装状況：`docs/PLAN.md`

> 「WSL」「Windows」は Microsoft Corporation、「Docker」は Docker, Inc. の商標です。TsuminiWin はこれらの会社とは無関係の独立したソフトウェアです。

## 構成

| クレート | 役割 |
|---|---|
| `wslc-model` | wslc の JSON 出力（JSON Lines / inspect 配列）の型とパーサ |
| `wslc-commands` | 画面操作 → wslc 引数（シェル文字列を作らない引数ビルダー、引数インジェクション検証） |
| `wslc-runner` | wslc 子プロセス実行。終了コード判定、一部失敗の突合、タイムアウト、ストリーム。Windows は `CreateProcessAsUserW` + Job Object |
| `winauth` | `LogonUserW` 認証、許可グループ、UAC トークン選択、プロファイルのロード |
| `tsuminiwin-api` | axum の REST / WebSocket。CSRF、Host/Origin 検査、ロックアウト、監査、ジョブ |
| `tsuminiwin-svc` | サービス本体（SCM、TLS = rustls + ring、設定、Web UI 埋め込み、イベントログ） |
| `tsuminiwin-ui` | Web UI（Leptos CSR / wasm32） |
| `tsuminiwin-desktop` | デスクトップシェル（Tauri 2。トレイ、自動起動） |
| `installer/` | Tauri NSIS のインストールフック（サービス登録・回復設定・証明書の信頼登録） |

## 開発

Rust 1.97 以降（`rust-toolchain.toml`）。

```bash
# 試験（Linux でも可。wslc は偽物 fake-wslc で代替）
cargo test --workspace --exclude tsuminiwin-ui --exclude tsuminiwin-desktop --features tsuminiwin-svc/dev-auth
```

開発用にサービスを前面で動かす例（Linux・Windows 共通。**dev-auth は任意の `dev` パスワードを受理するため本番では使わない**）：

```bash
cargo install trunk wasm-bindgen-cli --locked
(cd crates/tsuminiwin-ui && trunk build)
cargo run -p tsuminiwin-svc --features dev-auth -- --console --dev-auth \
  --data-dir ./.dev-data --wslc target/debug/fake-wslc
# https://localhost:47800/  アカウント: 任意 / パスワード: dev
```

Windows の本番ビルドとインストーラーは `.github/workflows/release.yml` と `installer/build.ps1` を参照してください。

## 既知の未実装・要実機確認

- Exec タブ（ConPTY の対話端末）、Files タブ、`settings.yaml` 編集、名前付きパイプ SSO は未実装（設計書 13 章のフェーズ 2 を含む）
- 設計書 12 章の検証項目（V-01〜V-09）は Windows 11 + WSL 3.x の実機が必要。実装は設計書の仮定に基づく
- デスクトップシェルの証明書ピン留めは未実装（インストーラーが自己署名証明書をローカルの信頼ストアへ登録する方式）

## コントリビューション

Contribution は MIT ライセンスで受け入れます。
