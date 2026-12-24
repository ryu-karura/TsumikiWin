# コンテナのテンプレート

「コンテナの作成・実行」の「テンプレートのファイルを読み込む」で選ぶ JSON。配布物（ZIP・EXE）には含めない。使うファイルをこのフォルダから取得する。

| ファイル | 内容 | 開く場所 |
|---|---|---|
| `apache2.json` | Apache 2.4（`httpd`） | `http://localhost:8081/` |
| `mailpit.json` | 開発用のメール受信（SMTP は 1025） | `http://localhost:8025/` |
| `redmine-db.json` | [RedmineDocker](https://github.com/ryu-karura/RedmineDocker) のデータベース。先に作る | なし |
| `redmine-web.json` | RedmineDocker の Web。`compose.dev.yaml` と同じ構成 | `http://localhost:8080/redmine/` |

読み込むと設定が入力欄に入り、準備と手順が表示される。イメージのビルド、ネットワーク・ボリューム・シークレットの準備は自動では行わない。
続けて使うなら、「環境変数も保存」を選んで「保存」を押すと、次からは「テンプレートから入力」で選べる（手順は保存されない）。

どれも `wslc` の実機では未確認。

## Redmine のメールを Mailpit で受ける

1. `mailpit` を `redmine-net` に接続する
2. `redmine-web` の環境変数に `SMTP_HOST=mailpit`、`SMTP_PORT=1025`、`SMTP_USER=redmine`、`SMTP_PASSWORD=redmine` を足す（Redmine は必ず認証するため、`mailpit.json` はどの名前とパスワードも受け付ける設定にしてある）

## 形式

- `name`：テンプレート名の初期値
- `steps`：画面に出す手順（省略可）
- `spec`：実行設定。`image`（必須）、`name`、`ports`、`volumes`、`env`、`restart`、`command`、`cpus`、`memory`、`gpus`、`rm`

`ports`・`volumes`・`env`・`command`・`steps` は文字列の配列、`gpus`・`rm` は `true` か `false`、ほかは文字列で書く（`cpus` も `"1.5"` のように書く）。文字列に改行は使えない。`null` は省略と同じ。ほかの項目や型の違うものがあると、読み込まずにエラーになる。

パスワードは書かず、共通のシークレットのファイル（`/run/secrets/<名前>/value`）を指定する。
追加したファイルは `wslc-commands` のテストが検査する。
