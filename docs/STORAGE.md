# 保存先（設定・データ・ログ）

TsumikiWin が起動時に作るファイルの場所と中身。実装は `crates/tsumikiwin-svc/src/paths.rs`（場所）と `logging.rs`（ログ）。

## 1. 保存先のルート

起動のたびに、次の順でルートを決める。

1. `--data-dir <フォルダ>` の指定（`tsumikiwin-svc.exe` のみ。開発・診断用）
2. **実行ファイル（EXE）と同じフォルダ**（既定）。実際にファイルを作って消せるかを試し、書き込めるときだけ使う
3. 書き込めない場合の退避先

| 起動 | 既定のルート | 書き込めない場合 |
|---|---|---|
| `tsumikiwin.exe`（画面アプリ。単体モード・サービス連携モードとも） | `tsumikiwin.exe` のあるフォルダ | `%LOCALAPPDATA%\TsumikiWin` |
| `tsumikiwin-svc.exe service`（サービス） | `tsumikiwin-svc.exe` のあるフォルダ。`install` 後は `%ProgramFiles%\TsumikiWin` | `%ProgramData%\TsumikiWin` |
| `tsumikiwin-svc.exe standalone` / `--console` | `tsumikiwin-svc.exe` のあるフォルダ | 単体は `%LOCALAPPDATA%\TsumikiWin`、`--console` は `%ProgramData%\TsumikiWin` |

- ZIP を展開したフォルダで `tsumikiwin.exe` を起動すると、そのフォルダに設定・データ・ログができる（持ち運べる形）。
- サービスとして導入した後に `%ProgramFiles%\TsumikiWin\tsumikiwin.exe` を一般ユーザーで起動すると、`Program Files` には書き込めないため、画面アプリ自身のログは `%LOCALAPPDATA%\TsumikiWin` に出る。
- 実際に使ったルートは、アプリログの起動時の行（`保存先: ...`）に出る。
- 0.1.x の先行版はルートを `%ProgramData%\TsumikiWin`（サービス）、`%LOCALAPPDATA%\TsumikiWin`（単体）に固定していた。古いデータは自動では移さない。

## 2. ルートの下の配置

```text
<ルート>\
  config.toml                         設定（無ければ既定値で動く。自動では作らない）
  data\
    tsumikiwin.db                     データベース（ユーザー別設定（ブラウザーで開かないポート、SSH 接続先（`ssh_hosts`。パスワードとパスフレーズは含まない）、更新の自動確認）、コンテナの自動起動の対象・順番・待ち時間、ジョブ履歴、エクスポート先の履歴、実行設定の履歴、実行テンプレート、スケジュールとその実行の記録（変化の確認で見た出力はハッシュ）、接続図に登録した接続先。テンプレートの環境変数は、保存を選んだ場合だけ平文で持つ。実行設定の履歴は環境変数の名前だけを持ち、値は持たない。起動コマンドとボリュームはどちらも平文で持つため、起動コマンドにパスワードなどを書かない。スケジュールのコマンドと、記録に残る出力の末尾も平文で持つ。ジョブ履歴は出力を持つ。画面で入力したビルドのシークレットは `***` に置き換えるが、ファイルと PC の環境変数で渡したものは、Dockerfile が中身を表示すると平文で残る）
    tls\cert.pem, key.pem             自己署名証明書（サービスと --console。単体モードでは作らない。config で別の証明書を指定しなければ初回に生成）
    update-check.json                 更新の確認の結果（最後の確認の時刻と、見つけた新しい版）
    update\                           更新のダウンロードと展開（更新中だけ）
  logs\
    app\<名前>.YYYY-MM-DD.log         アプリログ
    wslc\wslc.YYYY-MM-DD.log          wslc コマンドログ
```

UAC で昇格して更新するときだけ、`data\update\` の代わりに `%ProgramFiles%\TsumikiWin-update\` を使う（終わったら消す）。更新の後は、EXE のフォルダに前の版が `<名前>.old` として残る。次の起動の 3 分後に消す。

アプリログのファイル名はプロセスごとに分かれる。

| プロセス | アプリログ |
|---|---|
| 画面アプリ `tsumikiwin.exe` | `logs\app\tsumikiwin.YYYY-MM-DD.log` |
| サービス・`--console` | `logs\app\tsumikiwin-svc.YYYY-MM-DD.log` |
| `tsumikiwin-svc.exe standalone` | `logs\app\tsumikiwin-standalone.YYYY-MM-DD.log` |
| 更新の入れ替え（管理者権限で行うとき） | EXE と同じフォルダの `logs\app\tsumikiwin-update.YYYY-MM-DD.log` |

`install` は `data\` と `logs\` の継承を切り、SYSTEM と Administrators だけに権限を絞る（DB・秘密鍵・ユーザー名を一般ユーザーから読めなくする）。`config.toml` は `Program Files` の既定の権限（一般ユーザーは読み取りのみ）のまま。

`uninstall` は `%ProgramFiles%\TsumikiWin` を消さない（設定・データ・ログが残る）。

初めての SSH 接続先のホスト鍵は、確認のうえ SSH の補助プロセスが本人の `%USERPROFILE%\.ssh\known_hosts` に加える（保存先のルートの外）。

画面アプリは、Windows の通知の送り主として表示する名前を、現在のユーザーのレジストリ `HKCU\Software\Classes\AppUserModelId\TsumikiWin` に書く。WebView2 のデータ（Cookie、画面の表示の設定など）は `%LOCALAPPDATA%\dev.tsumikiwin.desktop` に置かれる（どちらも保存先のルートの外）。

### 2.1 接続先ごとの記録と削除

記録は、フォルダではなくデータベースの中のキー（ユーザーの SID、SSH 接続先、使うコマンド）で分ける。リソース使用量（グラフ）はメモリだけに置き、ファイルには残さない。

設定画面の「保存データ」に、ログイン中のユーザーの記録を接続先ごとに出し、選んだ種類を削除できる。

| 種類（API の値） | 中身 | 上限 |
|---|---|---|
| `jobs` | ジョブの履歴と出力 | なし |
| `runs` | 実行設定の履歴 | 接続先ごとに 50 件 |
| `exports` | エクスポートの記録（書き出したファイルは含まない） | なし |
| `links` | 接続図に登録した通信（通常と管理者モードの両方） | なし |

- 登録に無い SSH 接続先の記録には「登録なし」を付ける。登録を消したか、ホスト・ユーザー・ポートを変えたもので、不要な記録の目安になる
- 容量は、記録の文字列の長さの合計（目安）。データベースのファイルの大きさは別に示す
- 削除の後にデータベースを詰め直し（`VACUUM`）、ファイルを小さくする
- 実行中のジョブは消さない。コンテナ、イメージ、ボリューム、書き出したファイル、ログは変わらない
- ほかのユーザーの記録は、見えず、消せない
- テンプレート、スケジュール、自動起動、接続先の登録は対象外。それぞれの画面で消す

| API | 動作 |
|---|---|
| `GET /api/data` | `file_bytes` と `groups`（`key`、`label`、`engine`、`name`、`registered`、`current`、種類ごとの件数、`bytes`、`last_used`）。`key` は、この PC なら空、接続先なら `ssh:<ユーザー>@<ホスト>`（podman は末尾に `|podman`） |
| `DELETE /api/data` | `key` の記録のうち `kinds` の種類を消す。監査（event_id 1100）に `data delete` を残す |

## 3. ログ

### 3.1 アプリログ（`logs\app\`）

アプリ自体の動作の記録。起動・停止、保存先と設定ファイル、待受アドレス、設定の読み込み警告、セッションの破棄、監査イベント（ログイン・操作の成否）、モードの切替、サービス登録の成否など。

- レベルは `config.toml` の `[log] level`（既定 `info`）。`tracing` の書式（`debug`、`info,tsumikiwin_api=debug` など）を使える
- `--console` で起動したときは標準エラーにも出す

監査イベントは、1 件につき 1 行で残す。

```text
2026-12-28T13:10:02.11Z  INFO audit: event_id=1100 user=DESKTOP\alice action=container remove target=web result=success (exit=Some(0))
2026-12-28T13:12:40.52Z  INFO audit: event_id=1100 user=DESKTOP\alice action=container remove target=web result=success (exit=Some(0)) host=me@srv engine=docker
```

| 項目 | 内容 |
|---|---|
| `event_id` | `1000` ログイン成功、`1001` ログイン失敗、`1002` ログアウト、`1100` 操作 |
| `user` | 操作したアカウント |
| `action`・`target`・`result` | 操作、対象、結果 |
| `host`・`engine` | SSH 接続先に対する操作のときだけ、`<ユーザー>@<ホスト>` と、使ったコマンド（`docker` か `podman`）。この PC に対する操作では、項目ごと出さない |

接続先を操作している間でも、この PC の TsumikiWin が対象の操作（接続先の登録・接続・切断、テンプレート、自動起動、スケジュール、サービス、更新）には `host` と `engine` を付けない。接続と切断の相手は `target` に出る。

### 3.2 wslc コマンドログ（`logs\wslc\`）

TsumikiWin が実行した `wslc` のコマンドを、1 回の実行につき 1 行で残す。画面の操作がどのコマンドになったか、失敗の原因が wslc 側かを後から追うためのもの。

```text
2026-12-17T22:34:26.29Z  INFO wslc container list --format json --no-trunc user=DESKTOP\alice outcome=success exit=0 ms=10
2026-12-17T22:35:02.11Z  WARN wslc container rm web user=DESKTOP\alice outcome=failure exit=1 ms=85 stderr=Error: ...
2026-12-17T22:36:10.40Z  INFO wslc container logs --follow web user=DESKTOP\alice outcome=stream_start
2026-12-17T22:37:15.02Z  INFO wslc container logs --follow web user=DESKTOP\alice outcome=stream_end exit=0 ms=64620
```

| 項目 | 内容 |
|---|---|
| コマンド | 実行した引数（シェル引用つきの表示用文字列） |
| `user` | 実行したアカウント |
| `host` | SSH 接続先で実行したときだけ、`<ユーザー>@<ホスト>`。コマンドは `docker` か `podman` で始まる |
| `outcome` | `success` / `failure` / `partial_failure` / `cancelled` / `timeout` / `launch_error`。ストリーム（logs・events）とターミナル（`container exec --interactive --tty`。打った内容と出力は残さない）は `stream_start` と `stream_end` |
| `exit` | 終了コード（取れなければ `-1`） |
| `ms` | 所要時間（ミリ秒） |
| `stderr` | 失敗時だけ、標準エラーの先頭 500 文字（改行は空白に置換） |

残さないもの：

- 標準出力（量が多く、コンテナのログなど機密を含み得る）。スケジュールの出力の末尾だけは、ログではなくデータベースに残す
- `--env` / `-e` / `--build-arg` の値（`KEY=***` に伏せる）
- ビルドのシークレットの値（子プロセスの環境変数で渡すため、引数には ID と変数名・ファイルのパスだけが現れる）
- 共通のシークレットの値（標準入力で渡すため、引数にはボリューム名だけが現れる）。値は TsumikiWin のフォルダには保存せず、`wslc` のボリューム `tsw-secret-<名前>` に平文で置く
- SSH のパスワードとパスフレーズ（標準入力で渡すため、引数に現れない）
- パスワード（`registry login` は標準入力で渡すため、引数に現れない）

レベル設定に関係なく、常に `info` 以上を記録する。

### 3.3 保存期間

どちらのログも日ごとにファイルを切り替え、`[log] retain_days`（既定 14）を超えた古いファイルを消す。

### 3.4 Windows イベントログ（サービスのみ）

監査イベントは、ファイルに加えて Windows イベントログ（アプリケーション、ソース `TsumikiWin`）にも書く。項目は 3.1 節と同じ。ソースは `install` が登録する。

## 4. 設定ファイル（`config.toml`）

無い項目は既定値。解析できない・値が不正なときは、全体を既定値にして起動し、アプリログに警告を出す。廃止した `[auth] allowed_group`（0.10.0 まで）は、書いてあっても無視し、アプリログに警告を出す。

```toml
[server]                       # サービスと --console
bind = "127.0.0.1:47800"       # ループバック以外で待ち受けるには tls_cert / tls_key が必須
allowed_hosts = ["localhost", "127.0.0.1"]
tls_cert = ""                  # 空なら data\tls\ に自己署名を生成
tls_key = ""

[wslc]
path = 'C:\Program Files\WSL\wslc.exe'   # 無ければ PATH から探す
max_parallel_per_user = 4

[auth]                         # サービスと --console
logon_type = "interactive"     # interactive または batch
idle_timeout_min = 30
absolute_timeout_hour = 8
lockout_threshold = 5
lockout_minutes = 15
allow_admin_mode = true        # false で、管理者モードと、サービスの画面からのサービスの操作・更新を止める

[ssh]                          # SSH 接続先の docker・podman の操作
enabled = true                 # false で、「接続先」画面から接続できなくする

[log]
level = "info"
retain_days = 14

[autostart]                    # コンテナの自動起動（対象は画面の「設定」でユーザーごとに選ぶ）
enabled = true                 # false で、サービス起動時・サインイン時・アプリ起動時の自動起動をしない
retry_sec = [10, 30]           # 失敗したときの再試行の間隔（秒）。回数は要素数（10 個まで、各 600 秒以下）

[schedule]                     # スケジュール実行（内容は画面の「スケジュール」でユーザーごとに登録する）
enabled = true                 # false で、予定の時刻になっても実行しない
```

`[wslc] list_timeout_sec` と `long_job_timeout_min` は読み込むが、現在は使っていない（コマンドごとの既定のタイムアウトを使う）。
単体モードは `[server]` と `[auth]` を使わない（`127.0.0.1` の任意ポート、パスワード認証なし）。
