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
| `tsuminiwin-svc` | サービス本体（SCM、TLS = rustls + ring、設定、Web UI 埋め込み、イベントログ）。`install` / `uninstall` で導入・撤去でき、これ 1 本で配布する |
| `tsuminiwin-ui` | Web UI（Leptos CSR / wasm32） |
| `tsuminiwin-desktop` | デスクトップシェル（Tauri 2。トレイ、自動起動）。配布物には含めない（ブラウザーで利用） |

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

## 配布と導入

配布物は **単一の EXE（`tsuminiwin-svc.exe`、Web UI 埋め込み）を ZIP にしたもの** です（インストーラーはありません）。
GitHub Releases の `TsuminiWin-v<版>-windows-x64.zip` を展開し、管理者権限で次を実行します。

```bash
.\tsuminiwin-svc.exe install
```

サービス登録・許可グループ `TsuminiWinUsers`（実行ユーザーを追加）・データフォルダの権限・イベントログ・証明書の信頼登録まで行います。
その後 https://localhost:47800/ を開きます。撤去は `.\tsuminiwin-svc.exe uninstall`（設定とデータは残します）。

ビルドとリリースは `.github/workflows/release.yml`（main の `Cargo.toml` のバージョンに対応するタグが無ければ、ビルドしてタグと Release を作成）と
`.github/workflows/build-binaries.yml`（MSVC のランナーで ZIP を成果物として作成）です。

## 機能

- コンテナ・イメージ・ボリューム・ネットワークの一覧と操作（起動・停止・再起動・削除・実行・ログ）、pull / push / build のジョブ表示
- ホームでコンテナのリソース使用量（CPU・メモリ・ネットワーク）を 10 秒ごとに収集してグラフ表示（直近 1 時間、メモリ上に保持。サービス再起動で消える。ログイン中のみ収集）
- 通常権限と管理者権限（昇格トークン）は wslc の別セッション・別ストレージになるため、画面に現在のセッション名を表示

## 既知の未実装・要実機確認

- Exec タブ（ConPTY の対話端末）、Files タブ、`settings.yaml` 編集、名前付きパイプ SSO は未実装（設計書 13 章のフェーズ 2 を含む）
- 実機（Windows 11 + wslc 3.0.5.0）で `wslc` の出力形式・終了コード・文字コード・管理者トークンの挙動は確認済み（`docs/FACTS.md`）。**サービスとしての導入（`LogonUserW` 認証、`CreateProcessAsUserW` での起動、インストーラー）は実機で未検証**（設計書 V-02・V-08・V-09）。リリースは先行版（pre-release）として公開する
- デスクトップシェルの証明書ピン留めは未実装（インストーラーが自己署名証明書をローカルの信頼ストアへ登録する方式）

## コントリビューション

Contribution は MIT ライセンスで受け入れます。
