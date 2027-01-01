# TsumikiWin

[![CI（ビルド・テスト）](https://github.com/ryu-karura/TsumikiWin/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/ryu-karura/TsumikiWin/actions/workflows/ci.yml?query=branch%3Amain)
[![配布物ビルド（MSVC）](https://github.com/ryu-karura/TsumikiWin/actions/workflows/build-binaries.yml/badge.svg?branch=main)](https://github.com/ryu-karura/TsumikiWin/actions/workflows/build-binaries.yml?query=branch%3Amain)
[![脆弱性検査](https://github.com/ryu-karura/TsumikiWin/actions/workflows/advisories.yml/badge.svg?branch=main)](https://github.com/ryu-karura/TsumikiWin/actions/workflows/advisories.yml?query=branch%3Amain)

　WSL 標準のコンテナ CLI `wslc.exe` を画面で操作する、Windows 向けの管理ツールです。
コンテナを積み木に見立て、どのネットワークの上にあり、どのコンテナのどのポートへつながり、どこに保存しているかを 1 枚の図で示します。図の中のコンテナを選ぶと、そのまま設定を変えられます。

- ライセンス：MIT（`LICENSE`）。依存ライブラリの表記は `THIRD-PARTY-NOTICES.html`（リリース物に同梱）
- 0.x は先行版（pre-release）です。サービスとしての導入は実機で検証中です

> 「WSL」「Windows」は Microsoft Corporation、「Docker」は Docker, Inc. の商標です。TsumikiWin はこれらの会社とは無関係の独立したソフトウェアです。

## 画面

### 接続図：積み木

![積み木の接続図。ネットワークの板の上にコンテナの積み木が並び、紫の矢印が今つながっている相手のポートを指している](design/screenshots/real-map-blocks.png)

- 積み木がコンテナ（色と形がイメージ）、板がネットワーク、丸太がボリューム、平たい木が PC のフォルダです
- コンテナごとに、PC に公開しているポートと、ネットワーク内だけのポートを分けて示します
- 紫の矢印は、今つながっている接続です。相手のポート番号が付きます。図を更新した時点の接続だけを示します
- タブはネットワークごとに分かれます。同じコンテナが参加してつながっているネットワークは、1 つのタブにまとまります
- 使っていないイメージ・ボリューム・ネットワークは「おもちゃ箱」に入ります

### 接続図：線の図

![線の図の接続図。左のイメージ、中央のネットワークの枠とコンテナ、右の保存先が線で結ばれている](design/screenshots/real-map.png)

- 左上のボタンで切り替えます。すべてのネットワークを 1 画面で見渡せるので、コンテナが多いときに向きます

### スケジュール：見本の手順

決めた日時に、並べた手順を上から順に実行します。追加の画面にある 2 つの見本に、コンテナ名などを入れて使えます。

**DB を止めてバックアップ**：コンテナを止め、停止を確かめてからボリュームを書き出し、起動し直します。最後の起動は「必ず」なので、バックアップに失敗しても実行します。

<img src="design/screenshots/real-schedule-backup.png" width="560" alt="「DB を止めてバックアップ」の見本。db の停止、停止の確認、ボリュームのバックアップ、db の起動の 4 つの手順と、毎日 3 時 30 分の予定が並んでいる">

**証明書が変わったらリロード**：Web サーバーのコンテナの中の証明書を前回と比べ、変わっていたときだけリロードします（証明書の更新そのものは行いません）。

<img src="design/screenshots/real-schedule-cert.png" width="560" alt="「証明書が変わったらリロード」の見本。web の証明書の変化の確認と、変化があったときの nginx のリロードの 2 つの手順と、毎日 4 時の予定が並んでいる">

画像のデータは見本です。このほかに、ホーム、コンテナ・イメージ・ボリューム・シークレット・ネットワークの一覧、ジョブ・操作ログ、サービス、設定の画面があります。

## 使い方

GitHub Releases の `TsumikiWin-v<版>-windows-x64.zip` を展開し、`tsumikiwin.exe` を起動します（インストーラーはありません）。

- **すぐ使う（単体モード）**：サービス未登録ならアプリだけで動きます。起動するとログイン画面が出るので「現在のユーザー」を選んで接続します（ユーザー名・パスワードは不要）。今の Windows ユーザーの権限で `wslc` を操作します
- **サービスとして使う（サービス連携モード）**：画面の「サービス」またはトレイメニューから登録します（UAC の確認が出る）。管理者の `tsumikiwin-svc.exe install` でも同じです。以後は `https://localhost:47800/` を開き、「現在のユーザー」（パスワード不要）か「別のユーザー」（Windows アカウントとパスワード）で接続して使います
- **別のパソコンを操作する**：ログイン画面で「別のパソコン」を選ぶと、SSH でつないだ先の docker / podman を操作できます
- **コンテナの中でコマンドを打つ**：「コンテナ」画面で、起動中のコンテナの「ターミナル」を押すとシェルが開きます（`/bin/sh` か `/bin/bash`）。停止中のコンテナでは使えません
- **決まった時刻に動かす**：「スケジュール」画面で、コンテナの操作・コマンド・ボリュームのバックアップなどを並べた手順を予約できます（例：DB を止めてバックアップし、起動し直す。証明書が変わっていたら Web サーバーをリロードする）。単体モードではアプリの起動中、サービスでは Windows にサインインしている間だけ動きます（設定の「サインインしていない間も動かす」を有効にすると、サインアウト中も動きます）
- **イメージをビルドする**：「イメージ」画面の「ビルド」で、フォルダとタグを指定します。API キーなどビルド中だけ要る秘密は「シークレット」で渡すと、イメージに残りません（Dockerfile 側は `RUN --mount=type=secret,id=…` で受け取ります）
- **公開ポートをブラウザーで開く**：起動中のコンテナの公開ポートは、「コンテナ」画面の「ポート」列から既定のブラウザーで開けます。FTP・SMTP・POP3・IMAP・データベースなどのポートはリンクになりません（除外するポートは「設定」画面で変えられます）
- **複数のコンテナで同じ秘密を使う**：「シークレット」画面でパスワードなどを登録し、コンテナの作成で選びます。コンテナの中では `/run/secrets/<名前>/value` から読めます（例：`POSTGRES_PASSWORD_FILE` にこのパスを指定）。値は wslc のボリュームに暗号化せずに置かれます
- **テンプレートのファイルから作る**：「コンテナ実行」の「テンプレートのファイルを読み込む」で JSON を選ぶと、設定と手順が入ります。Apache・Mailpit・Redmine の見本が [templates/](templates/README.md) にあります（配布 ZIP には入っていません）
- **更新する**：「設定」画面の「更新」で GitHub のリリースを確認し、変更履歴を見てから更新できます。1 日に 1 回自動で確認し、新しい版があると画面の上に「更新あり」と出ます（オフにできます。自動では更新しません）。サービスの稼働中は、停止してよいかを確認してから更新し、開始し直します（サービスの画面からは、この PC の管理者が「現在のユーザー」で接続するか、「別のユーザー」の管理者モードでログインする）
- **SSH 先の docker / podman を操作する**：「接続先」画面でホストを登録して接続すると、接続先の docker か podman（4.0 以降）を同じ画面で操作できます。接続先に要るのは SSH サーバーと、`docker` か `podman` を実行できることだけです（[`docs/REMOTE.md`](docs/REMOTE.md)）
- 閉じる・最小化でタスクトレイに格納します。撤去はトレイの「サービスの登録を解除…」または管理者の `tsumikiwin-svc.exe uninstall`

## 設定・データ・ログの保存先

既定は **EXE と同じフォルダ** です（書き込めない場合だけ `%LOCALAPPDATA%\TsumikiWin`、サービスは `%ProgramData%\TsumikiWin`）。

```text
<EXE のフォルダ>\config.toml        設定（任意）
<EXE のフォルダ>\data\              データベース・証明書
<EXE のフォルダ>\logs\app\          アプリのログ
<EXE のフォルダ>\logs\wslc\         実行した wslc コマンドのログ
```

サービスとして導入すると `%ProgramFiles%\TsumikiWin` が EXE のフォルダになります。詳細と設定項目は [`docs/STORAGE.md`](docs/STORAGE.md)。

## ドキュメント

| 文書 | 内容 |
|---|---|
| [`docs/SPEC.md`](docs/SPEC.md) | 仕様（動作モード、機能、構成、セキュリティ、配布） |
| [`docs/COMMANDS.md`](docs/COMMANDS.md) | 画面・API ごとに使うコマンドと、`wslc`・`docker`・`podman` の違い |
| [`docs/REMOTE.md`](docs/REMOTE.md) | SSH 接続先の docker / podman の操作の仕様 |
| [`docs/RUNTIME.md`](docs/RUNTIME.md) | 実行の構成（`wslc`・`docker`・`podman` ごとの、プロセス、スレッド、アカウント、ファイル）と、サインインしていない間の動作 |
| [`docs/STORAGE.md`](docs/STORAGE.md) | 保存先、ログ（アプリ・wslc コマンド）、`config.toml` |
| [`docs/FACTS.md`](docs/FACTS.md) | 実機の `wslc` で確かめた事実 |
| [`docs/PLAN.md`](docs/PLAN.md) | 未実装の一覧（実機で未確認の項目は issue [#49](https://github.com/ryu-karura/TsumikiWin/issues/49)） |
| [`docs/DESIGN_FRONTEND.md`](docs/DESIGN_FRONTEND.md) | 画面のデザイン方針（配色、配置、部品、文言） |
| [`docs/dist-readme.txt`](docs/dist-readme.txt) | 配布 ZIP に入れる `README.txt` |
| [`CHANGELOG.md`](CHANGELOG.md) | 変更履歴（アプリとリリースの説明にも表示） |
| [`AGENTS.md`](AGENTS.md) | AI エージェント（Claude Code・GitHub Copilot）向けの作業指示 |

## 開発

Rust 1.100 以降（`rust-toolchain.toml`）。

```bash
# 試験（Linux でも可。wslc は偽物 fake-wslc で代替）
cargo test --workspace --exclude tsumikiwin-ui --exclude tsumikiwin-desktop --features tsumikiwin-svc/dev-auth
```

開発用にサービスを前面で動かす例（Linux・Windows 共通。**dev-auth は任意の `dev` パスワードを受理するため本番では使わない**）：

```bash
cargo install trunk wasm-bindgen-cli --locked
(cd crates/tsumikiwin-ui && trunk build)
cargo run -p tsumikiwin-svc --features dev-auth -- --console --dev-auth \
  --data-dir ./.dev-data --wslc target/debug/fake-wslc
# https://localhost:47800/  アカウント: 任意 / パスワード: dev
```

CI（`.github/workflows/ci.yml`）、配布物ビルド、脆弱性検査（`advisories.yml`）は手動実行だけです（GitHub の Actions でワークフローとブランチを選び「Run workflow」）。自動では動かないため、マージの前に必要なものを実行します。

ビルドとリリースは `.github/workflows/build-binaries.yml`（MSVC のランナーで ZIP を作成）と `.github/workflows/release.yml` です。リリースは、`main` への push で `Cargo.toml` か `release.yml` が変わり、バージョンに対応するタグが無いときに自動で作成します（`v*` タグの push と手動実行でも動きます）。リリースの説明には `CHANGELOG.md` のその版の節を使います（無ければ失敗します）。

## コントリビューション

Contribution は MIT ライセンスで受け入れます。
