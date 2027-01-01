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
    tsumikiwin.db                     共通のデータベース（接続の台帳、画面の設定、実行テンプレート、サインインしていない間の動作の登録。2.1 節）
    connections\<ID>\data.db          接続ごとのデータベース（ジョブ、履歴、自動起動、スケジュール。2.1 節）
    tsumikiwin-0.12.bak.db            以前の形から移行したときのバックアップ（移行から 30 日で消す。2.3 節）
    connections.old<番号>\            台帳と対応しない接続のフォルダ（あるときだけ。自動では消さない。2.3 節）
    tls\cert.pem, key.pem             自己署名証明書（サービスと --console。単体モードでは作らない。config で別の証明書を指定しなければ初回に生成）
    update-check.json                 更新の確認の結果（最後の確認の時刻と、見つけた新しい版）
    update\                           更新のダウンロードと展開（更新中だけ）
  logs\
    app\<名前>.YYYY-MM-DD.log         アプリログ
    wslc\wslc.YYYY-MM-DD.log          wslc コマンドログ
```

データベースは暗号化しない。平文で残るものは次のとおり。

- テンプレートの環境変数は、保存を選んだ場合だけ値を持つ。実行設定の履歴は、環境変数の名前だけを持つ
- 起動コマンドとボリュームは、テンプレートと実行設定の履歴の両方が持つ。起動コマンドにパスワードなどを書かない
- スケジュールは、コマンドと、記録に残る出力の末尾を持つ。変化の確認で見た出力はハッシュで持つ
- ジョブの履歴は出力を持つ。画面で入力したビルドのシークレットは `***` に置き換えるが、ファイルと PC の環境変数で渡したものは、Dockerfile が中身を表示すると残る
- SSH のパスワードとパスフレーズは保存しない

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

### 2.1 接続ごとのデータベース

操作する相手を **接続** と呼び、共通のデータベースの台帳で管理する。記録は、接続ごとのフォルダのデータベースに分ける。

| 接続の種類 | 作るとき | 数 |
|---|---|---|
| この PC（`wslc`） | そのユーザーが初めて使うとき（自動） | ユーザーごとに 1 つ |
| SSH 接続先（`docker`・`podman`） | 「接続先」に登録したとき | 登録 1 件につき 1 つ |

台帳の項目：

| 項目 | 内容 |
|---|---|
| ID | 自動で付ける整数。変えられず、削除しても使い回さない。フォルダ名になる |
| 所有者 | Windows ユーザーの SID |
| 種類 | この PC か SSH |
| 登録の内容 | SSH だけ。名前、ホスト、ユーザー、ポート、秘密鍵の場所、認証、コマンド（`REMOTE.md` 3 章）。パスワードとパスフレーズは含まない |
| 登録の有無 | 登録を消しても記録を残した接続は「登録なし」として台帳に残る |

どちらに何を置くか：

| 共通（`data\tsumikiwin.db`） | 接続ごと（`data\connections\<ID>\data.db`） |
|---|---|
| 接続の台帳 | ジョブの履歴と出力 |
| 画面の設定（開かないポート、更新の自動確認など） | 実行設定の履歴 |
| 実行テンプレート（接続をまたいで使うため） | エクスポートの記録 |
| サインインしていない間の動作の登録（表 `unattended`。SID と有効にした時刻だけ。`RUNTIME.md` 5.2 節） | 0.15.0 までに接続図へ登録した通信（今は使わない） |
| 常駐処理を停止した人（表 `worker_stopped`。SID と停止した時刻だけ。`RUNTIME.md` 7.2 節） | 自動起動の対象・順番・待ち時間（この PC だけ） |
| | 「自動」のコンテナの、最後に見た再起動の回数と状態（表 `restart_state`。この PC だけ。`RUNTIME.md` 6 章） |
| | スケジュールとその実行の記録（この PC だけ） |

- 表 `unattended`・`worker_stopped`・`restart_state` は、無ければ作る。ほかの表は変えず、データベースの版も上げない（以前の版は、これらの表を無視して動く）
- SSH 接続先のコマンドを「自動」にすると、同じ接続で docker と podman の両方を使うことがある。1 つのデータベースに入れ、記録ごとに使ったコマンドを持たせて分ける
- 接続のホスト・ユーザー・ポートを変えても ID は変わらず、履歴は続く。別のパソコンを操作するときは、書き換えずに新しく登録する
- ほかのユーザーの接続は、一覧に出さず、ID を指定しても「見つかりません」と返す
- 接続のデータベースは、最初に使うときに作る。開けないときは、その接続の操作だけをエラーにし、ほかの接続は使える
- リソース使用量（グラフ）はメモリだけに置き、ファイルには残さない

### 2.2 保存データの確認と削除

設定画面の「保存データ」に、ログイン中のユーザーの接続ごとに、件数、ファイルの大きさ、最後の記録を出す。

| 種類（API の値） | 中身 | 上限 |
|---|---|---|
| `jobs` | ジョブの履歴と出力 | 接続とコマンドの組ごとに 100 件 |
| `runs` | 実行設定の履歴 | 接続とコマンドの組ごとに 50 件 |
| `exports` | エクスポートの記録（書き出したファイルは含まない） | なし |
| `links` | 0.15.0 までに接続図へ登録した通信。今は使わず、増えない。利用者が削除するまで残す | なし |

- 上限を超えた古い記録は自動で消す。ジョブの履歴は、ジョブが終わったときと、起動の後にその接続のデータベースを最初に使うときに確かめる。件数は「ジョブ・操作ログ」に出る件数と同じで、設定では変えられない。実行中のジョブは履歴に入る前なので、数えず、消さない
- 自動で消した後、ファイルの空きが 1 MiB 以上で、全体の 4 分の 1 以上なら、データベースを詰め直す（`VACUUM`）。それより小さい空きは、次の記録に使う
- この PC と、登録のある接続先：種類を選んで消す。docker と podman の記録は一緒に消える。消した後にデータベースを詰め直し（`VACUUM`）、ファイルを小さくする
- 「登録なし」の接続先：フォルダごと消し、台帳からも消す
- 「接続先」画面で登録を消すときは、記録も消すかを選ぶ。既定は残す（「登録なし」になる）。記録が 1 件も無ければ、残さずに消す。同じホストを登録し直しても新しい接続になり、残した記録は引き継がない
- フォルダごと消す操作は、その接続を操作中のセッションか、実行中のジョブがあるときは断る。種類を選んで消すときは、実行中のジョブを残す
- コンテナ、イメージ、ボリューム、書き出したファイル、ログは変わらない
- テンプレート、スケジュール、自動起動は対象外。それぞれの画面で消す

| API | 動作 |
|---|---|
| `GET /api/data` | `groups`（`id`、`kind`（`local` か `ssh`）、`name`、`label`、`registered`、`current`、種類ごとの件数、`file_bytes`、`last_used`、開けないときの理由 `error`）と、共通のデータベースの大きさ `common_bytes`、移行前のバックアップ `backups`（`path`、`bytes`、自動で消す時刻 `remove_at`。2.3 節） |
| `DELETE /api/data` | `id` の記録のうち `kinds` の種類を消す。「登録なし」の接続は `kinds` を省き、フォルダごと消す。監査（event_id 1100）に `data delete` を残す |

### 2.3 以前の形からの移行

0.12.0 までは、すべての記録を `data\tsumikiwin.db` に入れていた。0.13.0 以降の最初の起動で、画面を出す前に自動で移す。

1. 共通のデータベースの版（`PRAGMA user_version`）で、移行が要るかを見分ける。0 で以前の表があれば移行する。ファイルを排他で開き、同じフォルダを使う別のプロセスと重ならないようにする
2. `data\tsumikiwin-0.12.bak.db` にバックアップを作る（`VACUUM INTO`）。同じ名前があれば上書きせず、`tsumikiwin-0.12.bak.1.db` のように番号を付ける
3. `data\connections.new\` に、接続ごとのデータベースを作る。前回の途中のものがあれば、消して作り直す
4. 表ごとの件数を、元のデータベースと照合する
5. `connections.new` を `connections` に改名する。既に `connections` があれば、消さずに `connections.old0` のように改名しておく
6. 共通のデータベースに台帳を書き、移した表と設定の `ssh_hosts` を消し、版を上げる。これらを 1 つのトランザクションで行う。ここまで終わって移行の完了とする

途中で終わっても、版は 0 のまま元の記録が残るため、次の起動で最初からやり直す（版が 0 のときの `connections` は使わず、5 の名前に改名する）。共通のデータベースだけが無いときも、残っている `connections` は同じように改名し、使わない。

失敗したとき（空き容量の不足、件数の不一致など）は、理由と元のファイルの場所を表示し、アプリログに残して **起動を中止する**。履歴が空の状態で動かして、記録を失ったように見せないため。作りかけのものとバックアップは消し、元のデータベースはそのまま残す。

以前のキーから接続への対応：

| 以前のキー | 移行先 |
|---|---|
| SID だけ | この PC の接続 |
| SSH（`<ユーザー>@<ホスト>`）で、同じ相手の登録がある | その登録の接続。同じ相手の登録が複数あれば、一覧で先のもの |
| SSH で、同じ相手の登録が無い | 「登録なし」の接続を作って移す |

- バックアップには、全ユーザーの移行前の記録が入る。「保存データ」で消しても、バックアップの中身は消えない。ファイルの更新日時から 30 日を過ぎた後の起動で自動で消す。すぐに消すには、TsumikiWin を終了してファイルを消す
- 0.12.0 以前の版に戻すときは、TsumikiWin を終了し、`data\connections` と `data\tsumikiwin.db` を別の場所に移してから、バックアップを `data\tsumikiwin.db` に改名する。移行の後に増えた記録は、以前の版では見えない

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
| `logon` | 本人のトークンを S4U で作って行った自動起動、スケジュール、再起動の確認のときだけ、`s4u`（`RUNTIME.md` 5 章） |

`container restarted` は、`wslc` が再起動ポリシーで再起動したことの記録で、TsumikiWin の操作ではない。`user` はコンテナの持ち主、`result` は `restarted 2 times (total 3)`、中止したときは `failure: gave up after 3 restarts (exit=1)`。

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
enabled = true                 # false で、サービス起動時・サインイン時・アプリ起動時の自動起動と、再起動の確認をしない
retry_sec = [10, 30]           # 失敗したときの再試行の間隔（秒）。回数は要素数（10 個まで、各 600 秒以下）

[schedule]                     # スケジュール実行（内容は画面の「スケジュール」でユーザーごとに登録する）
enabled = true                 # false で、予定の時刻になっても実行しない

[unattended]                   # サインインしていない間の動作（サービスだけ。画面の「設定」でユーザーごとに有効にする。初期値は無効）
enabled = true                 # false で、誰も有効にできず、有効にした分も動かさない
```

`[wslc] list_timeout_sec` と `long_job_timeout_min` は読み込むが、現在は使っていない（コマンドごとの既定のタイムアウトを使う）。
単体モードは `[server]` と `[auth]` を使わない（`127.0.0.1` の任意ポート、パスワード認証なし）。
