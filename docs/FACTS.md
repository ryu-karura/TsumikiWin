# 実機で確かめた wslc の事実

- 環境：wslc 3.0.5.0 / Windows 11 Pro 10.0.26300（2026-12-17 採取）
- 方法：`tools/collect-wslc-facts.ps1`。通常権限（`-WithContainer` あり・なし）と管理者権限（`-WithContainer` なし）で実行
- 7 章は、wslc 3.1.0.0 を、タスク スケジューラから起動して 2026-12-31 に確かめた（1 台の PC）
- 8 章は、同じ PC の wslc 3.1.0.0 で、使い捨てのコンテナ（`alpine:3.22`）を使って 2026-12-31 に確かめた
- 未確認の項目は issue [#49](https://github.com/ryu-karura/TsumikiWin/issues/49)。採取し直して結果が変わったら、該当する行を書き換える（追記で重ねない）

## 1. 権限とセッション（V-01）

- 通常権限のトークンは、管理者アカウントでも Administrators が deny only、整合性レベルは Medium
- 昇格トークンは Administrators が有効、整合性レベルは High
- **昇格トークンの `wslc` は別セッションになる。** 通常は `wslc-cli-<user>`、昇格は `wslc-cli-admin-<user>`。`system info` の `Sessions` に両方が並ぶ
- **ストレージも別。** 通常権限で取得したイメージは管理者側の一覧に出ない。network も別の ID になる
- help の出力と JSON の形は、権限によらず同じ
- グローバルオプション `--session` でセッションを指定できる

## 2. 出力と環境

- 標準出力・標準エラーとも BOM なし UTF-8。メッセージは OS の言語に翻訳される（V-03）。エラーの分類には文言ではなくコード名（`WSLC_E_*` など）を使う
- 一覧の `--format json` は JSON Lines。空の一覧（container / image / stats）は 0 バイト
- WSL のサービス名は `WSLService`（自動起動。V-05）
- wslc の設定ファイルは `%LOCALAPPDATA%\wslc\settings.yaml`（`system info` の `Client.SettingsFile`。V-06）

## 3. JSON の形（V-04）

| コマンド | 形 |
|---|---|
| `version` | `{"Client":{"Version":"3.0.5.0"}}` |
| `system info` | 単一オブジェクト。`Client{...}` と `Server{SessionManagerVersion, Sessions[]}` |
| `container list` | `ID, Names, Image, Command, CreatedAt, RunningFor, State, Status, HealthStatus, Ports, Mounts, Networks, Labels, LocalVolumes, Size, Platform`。`Platform` だけオブジェクト（`{"architecture","os"}`）、ほかは文字列。`Labels` は `k=v,...` |
| `image list` | `Containers, CreatedAt, CreatedSince, Digest, ID, Repository, SharedSize, Size, Tag, UniqueSize`。`ID` は `sha256:...`、`Digest` は `<none>` のことがある。`Size` は `8.46MB` のような表示用の文字列 |
| `volume list` | `Driver` は `guest`、多くの項目は `N/A`。`Labels` は `k=v,k2=v2` |
| `network list` | IPv4 / IPv6 の項目はあるが、サブネットは無い |
| `container inspect` | 配列。`Config, HostConfig, Id, Image, Mounts, Name("/名前"), Ports, NetworkSettings.Networks.<net>.IPAddress, State{Running,Status,ExitCode,StartedAt,FinishedAt,Health}`。`--format json` は 1 行、指定なしは字下げつき。公開ポートは最上位の `Ports`（`{"3000/tcp":[{"HostIp":"0.0.0.0","HostPort":"3000"}]}`）にあり、`HostConfig.PortBindings` と `NetworkSettings.Ports` は無い（3.1.0.0）。`Config.ExposedPorts` も無く、`EXPOSE` は `image inspect` の `Config.ExposedPorts` で分かる |
| `container stats` | 1 コンテナ 1 行。`BlockIO, CPUPerc("0.00%"), ID, MemPerc, MemUsage("2.492MiB / 14.02GiB"), Name, NetIO, PIDs`。`PIDs` だけ数値 |

`container list`・`image list`・`container stats` の実データは `wslc-model` などの回帰テストに入れてある。

## 4. 動作と終了コード

- 存在しない対象の `stop` / `logs` / `remove`（`--force` なし）は終了コード 1。標準エラーに `WSLC_E_CONTAINER_NOT_FOUND`
- `remove --force` は、存在しない対象でも終了コード 0。存在する対象と混ぜると、存在したほうの名前だけを出力する（**一部失敗が終了コードに現れない**）
- `inspect` の対象が無いときは、標準出力が `[]`、終了コード 1。`WSLC_E_*` のコードは出ない
- `container run --detach` は標準出力に 64 桁の ID だけを出す
- `stop` / `remove` は、指定した文字列（名前など）をそのまま出力する（CRLF 付き）
- `container stats` は 1 回分を出して終了する（V-07）
- `system events` は出力が無くても終了しない（ストリーム）
- `image pull` は標準出力に `latest: Pulling from library/alpine` などを出し、成功すると終了コード 0

## 5. オプション（help で確認）

| コマンド | オプション |
|---|---|
| `container list` | `--all --filter --format --last --latest --no-trunc --quiet --size` |
| `container stop` / `restart` | `--time` / `--timeout`（名前が異なる） |
| `container remove` | `--force --volumes` |
| `container logs` | `--follow --tail --timestamps --since --until` |
| `container stats` | `--all --format --no-trunc`（`--no-stream` は無い） |
| `container cp <source> <target>` | `-a -L -q` |
| `image pull` | `--all-tags --quiet`（`--progress` は無い） |
| `image build` | `--progress auto\|tty\|plain\|quiet`、`--secret`、`--output` |
| `image save` / `load` | `-o` / `-i` |
| `image import <file> [<image>]` | 位置引数 |
| `network prune` | `--force --filter` |
| `network connect <network> <container>` | 位置引数 |
| `registry login` | `--password-stdin` |
| `system session list` | `--format` は無い（付けると終了コード 1）。出力は翻訳された表 |
| `settings reset` | `--force` は無い |

`container run` / `create` に `--gpus` がある。`volume`・`network` に create / remove / inspect / prune がある。`system prune` は無い。

## 6. 既知の環境問題：セキュリティソフトの TLS 検査

- 症状：`wslc image pull` が `Get "https://registry-1.docker.io/v2/": net/http: TLS handshake timeout`（`E_FAIL`）で失敗する。Windows の `curl.exe` と通常の WSL（`wsl -e curl`）は成功する
- 原因：Norton Safe Web が wslc セッションの VM の通信を妨害していた（利用者の報告）
- 対処：Safe Web の一時無効化か、例外登録。Docker Hub では `registry-1.docker.io`、`auth.docker.io`、`production.cloudfront.docker.com`（利用者の報告）が必要

## 7. サインインしていないユーザーでの動作

- 一度もサインインしていない標準ユーザーの権限で、`image pull` に当たる取得と `container run --detach` ができる。起動したタスクが終わっても、コンテナは動き続ける（約 4 分後まで確認）。`127.0.0.1` に公開したポートにも接続できる
- パスワードを保存しない方式（S4U）と、保存する方式で、結果は同じ
- このとき `wslcsession.exe` と `wslrelay.exe` は、Windows セッション 0 で、そのユーザーの権限で動く。サインイン中の画面から使ったときは、そのユーザーの Windows セッションで動く
- 管理者のユーザーの S4U のトークンは昇格している（`RunLevel` が `Limited` でも）。`TokenElevationType` は既定（1）で、UAC の対のトークンは無い。このままでは、普段のコンテナが一覧に出ない
- そのトークンから `CreateRestrictedToken` の `LUA_TOKEN` で複製を作り、整合性レベルを「中」にすると、普段のコンテナが一覧に出る（サインイン中に、セッション 0 から確認）
- ユーザーのプロセスがすべて終わっても、プロファイルは 1 時間以上読み込まれたままだった（原因は未特定）

## 8. 再起動ポリシー

- `container run --restart` のポリシーは、`wslc` 自身が実行する。TsumikiWin や `wslc.exe` が動いていなくてよい
- `on-failure:3` で終了コード 3 のコンテナは、3 回再起動した後、`exited` のまま止まる。`RestartCount` は 3
- `always` は、終了コード 0 で終わっても再起動を繰り返す（17 秒で 5 回）
- `no` は、異常終了しても再起動しない
- `unless-stopped` のコンテナへの `stop` と、`on-failure`（回数の指定なし）のコンテナへの `kill` では、再起動しない
- `stop` で止めたコンテナの終了コードは、時間内に終わらなければ 137、終了の合図を受けて自分で終われば 0 など。終了コードだけでは、異常終了と見分けられない
- `inspect` の `RestartCount` は、`start` と `restart` で 0 に戻る。`HostConfig.RestartPolicy` は `{"MaximumRetryCount", "Name"}`
- `container update` は無い。ポリシーを変えるには、作り直しが要る
- `system events --since --until --format json` は、過去のイベントも出す。`die` には `exitCode`、`stop` と `kill` で止めたときは `die` の前に `kill` が付く

## 9. コンテナの間の接続

3.1.0.0 で、同じネットワークの 2 つのコンテナで確かめた。

- `container exec <ID> cat /proc/net/tcp /proc/net/tcp6` で、待ち受け（状態 `0A`）と接続中（`01`）が読める。1 コンテナで約 0.2 秒
- 接続中は、接続を始めた側にも受けた側にも出る。相手の IP アドレスは、相手の `inspect` の `IPAddress` と同じ。受けた側は `tcp6` に IPv4 射影アドレスで出ることがある
- 切断すると `01` から消える。始めた側には、しばらく `06`（終了待ち）が残る
- 利用者が作ったネットワークのコンテナには、`127.0.0.11` の待ち受けが 1 つある（名前解決用とみられる）
- 同じネットワークのコンテナには、コンテナ名で接続できる
