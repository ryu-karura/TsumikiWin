# 画面と、使うコマンド（wslc / docker）

画面の機能ごとに使うコマンドと、`wslc` と `docker` の違いのまとめ。SSH 接続先で `docker` を使う機能の仕様は `REMOTE.md`、実機で確かめた `wslc` の挙動は `FACTS.md`。

**この文書はテストでコードと照合している。** 2 章の API は `crates/tsumikiwin-api/tests/spec.rs`、3 章の表は `crates/wslc-commands/tests/spec.rs`。コードと食い違うとテストが失敗する。直し方は 5 章。

## 1. 読み方

- 「使うコマンド」の名前は、`wslc-commands` の関数名。実際の引数は 3 章の表を見る
- API のパスは `/api` を省いて書く
- 「画面なし」は、API だけがあり画面が無いもの（`PLAN.md`）
- どの画面でも、この PC なら `wslc`、SSH 接続先なら `docker` の列のコマンドを実行する

## 2. 画面と機能ごとのコマンド

### ホーム（`home`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| コンテナ・イメージ・ボリュームの件数 | `GET /containers`、`GET /images`、`GET /volumes` | `container_list`、`image_list`、`volume_list` |
| リソース使用量のグラフ（10 秒ごとに収集） | `GET /metrics` | `container_stats` |

### 接続図（`map`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 図の表示 | `GET /map` | `container_list`、`image_list`、`network_list`、`volume_list`、コンテナごとの `container_inspect`、イメージごとの `image_inspect` |
| 通信の登録 | `PUT /map/links` | なし（データベース） |
| ネットワークの接続・切断 | `POST /containers/{id}/configure` | `container_inspect`、`network_connect` |
| 設定の変更（作り直し） | `POST /containers/{id}/configure` | `container_inspect`、`image_inspect`、`container_action`（stop → remove → start）、`container_run`（create）、`network_connect` |

### コンテナ（`containers`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧 | `GET /containers` | `container_list` |
| CPU・メモリ・PID の列 | `GET /containers/stats` | `container_stats` |
| 起動・停止・再起動・強制終了・削除 | `POST /containers/actions` | `container_action` |
| 作成・実行、置き換え | `POST /containers` | `container_run`、置き換えは先に `container_action`（remove）。シークレットを使うときは `volume_list` |
| 作り直しの設定の読み取り | `GET /containers/{id}/recreate` | `container_inspect` |
| 詳細（画面なし） | `GET /containers/{id}` | `container_inspect` |
| 停止中のコンテナの片付け（画面なし） | `POST /containers/prune` | `container_prune` |
| ログ | `GET /containers/{id}/logs` | `container_logs` |
| ターミナル | `GET /containers/{id}/exec` | `container_list`、`container_exec` |
| 実行設定の履歴 | `GET /run-history`、`DELETE /run-history` | なし（データベース） |
| テンプレート | `GET /templates`、`PUT /templates`、`DELETE /templates` | なし（データベース） |

### イメージ（`images`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧 | `GET /images` | `image_list` |
| Pull | `POST /images/pull` | `image_pull` |
| ビルド | `POST /images/build` | `image_build` |
| 削除 | `DELETE /images` | `image_remove` |
| クリーンアップ | `POST /images/prune` | `image_prune` |
| エクスポート | `POST /images/export` | `image_save` |
| インポート | `POST /images/import` | `image_load` |
| エクスポート先の履歴 | `GET /exports` | なし（データベース） |
| 詳細・push・タグ付け（画面なし） | `POST /images/inspect`、`POST /images/push`、`POST /images/tag` | `image_inspect`、`image_push`、`image_tag` |
| レジストリのログイン・ログアウト（画面なし） | `POST /registry/login`、`POST /registry/logout` | `registry_login`、`registry_logout` |

### ボリューム（`volumes`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧・作成・削除 | `GET /volumes`、`POST /volumes`、`DELETE /volumes` | `volume_list`、`volume_create`、`volume_remove` |
| エクスポート | `POST /volumes/export` | `volume_export` |
| インポート | `POST /volumes/import` | `volume_create`、`volume_list`、`volume_import` |
| 片付け（画面なし） | `POST /volumes/prune` | `volume_prune` |

### シークレット（`secrets`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧と使用中のコンテナ | `GET /secrets` | `volume_list`、`container_list`、`container_inspect` |
| 登録 | `POST /secrets` | `volume_list`、`volume_create`、`secret_write`、失敗したら `volume_remove` |
| 値の変更 | `PUT /secrets` | `volume_list`、`secret_write` |
| 削除 | `DELETE /secrets` | `volume_remove` |

### ネットワーク（`networks`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧・作成・削除 | `GET /networks`、`POST /networks`、`DELETE /networks` | `network_list`、`network_create`、`network_remove` |
| 片付け・接続（画面なし） | `POST /networks/prune`、`POST /networks/connect` | `network_prune`、`network_connect` |

### スケジュール（`schedule`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧・登録・変更・削除 | `GET /schedules`、`POST /schedules`、`PUT /schedules/{id}`、`DELETE /schedules/{id}` | なし（データベース） |
| 今すぐ実行と、予定の時刻の実行 | `POST /schedules/{id}/run` | 手順により `container_list`、`container_action`、`container_exec_line`、`volume_list`、`volume_backup` |
| 取消・記録 | `POST /schedules/{id}/cancel`、`GET /schedules/{id}/runs` | なし |

### ジョブ・操作ログ（`jobs`）と、画面下のコンソール
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| ジョブの一覧・取消・進捗 | `GET /jobs`、`DELETE /jobs/{id}`、`GET /jobs/{id}/stream` | なし（実行中のコマンドの出力） |
| コンソール | `GET /console`、`DELETE /console` | なし（記録） |
| イベント（画面なし） | `GET /events` | `system_events` |

### 接続先（`remote`）
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| 一覧・登録・変更・削除 | `GET /remotes`、`PUT /remotes`、`DELETE /remotes` | なし（データベース） |
| 接続・切断 | `POST /remotes/connect`、`POST /remotes/disconnect` | `version`（接続先の Docker Engine の確認） |

### サービス（`service`）・設定（`settings`）・全画面共通
| 表示・操作 | API | 使うコマンド |
|---|---|---|
| ログイン・ログアウト | `POST /auth/login`、`POST /auth/current`、`GET /auth/options`、`POST /auth/logout`、`GET /auth/me` | なし |
| 稼働状態のランプと版（30 秒ごと） | `GET /system/info`、`GET /system/version` | `system_info`、`version` |
| 自動起動の設定 | `GET /autostart`、`PUT /autostart`、`PUT /autostart/container` | なし（データベース） |
| 自動起動（今すぐ実行と、起動時の実行） | `POST /autostart/run` | `container_action`（start） |
| 画面の設定 | `GET /settings/user`、`PUT /settings/user`、`PATCH /settings/user` | なし（データベース） |
| wslc の設定ファイルの編集 | `GET /settings/wslc`、`PUT /settings/wslc` | なし（未実装。501 を返す） |
| サービスの管理 | `GET /service/status`、`PUT /service/start-type`、`POST /service/{op}` | なし（`sc`） |
| 更新 | `GET /update`、`POST /update/check`、`POST /update/apply` | なし（`curl`・`tar`） |
| wslc セッションの一覧・終了（画面なし。管理者モード） | `GET /admin/sessions`、`DELETE /admin/sessions` | `session_list`、`session_terminate` |

## 3. wslc と docker の引数の対応

- `<スクリプト>` は、補助コンテナの `/bin/sh -c` に渡す固定の処理。wslc と docker で同じ
- docker の「—」は、対応するコマンドが無く、接続先では使えないもの

<!-- spec:commands -->
| 関数 | wslc | docker | 違い |
|---|---|---|---|
| `container_list` | `wslc container list --format json --no-trunc --all` | `docker container list --format {{json .}} --no-trunc --all` | JSON の指定 |
| `container_stats` | `wslc container stats --format json --no-trunc` | `docker container stats --no-stream --format {{json .}} --no-trunc` | `--no-stream` と JSON の指定 |
| `container_inspect` | `wslc container inspect --format json ID` | `docker container inspect ID` | JSON の指定が要らない |
| `container_action` | `wslc container start ID` | `docker container start ID` | 同じ |
| `container_action` | `wslc container stop --time 10 ID` | `docker container stop -t 10 ID` | 秒数のオプション名 |
| `container_action` | `wslc container restart --timeout 10 ID` | `docker container restart -t 10 ID` | 秒数のオプション名 |
| `container_action` | `wslc container kill ID` | `docker container kill ID` | 同じ |
| `container_action` | `wslc container remove --force ID` | `docker container remove --force ID` | 同じ |
| `container_prune` | `wslc container prune --force` | `docker container prune --force` | 同じ |
| `container_logs` | `wslc container logs --follow --timestamps --tail 1000 ID` | `docker container logs --follow --timestamps --tail 1000 ID` | 同じ |
| `container_exec` | `wslc container exec --interactive --tty ID /bin/sh` | `docker container exec --interactive --tty ID /bin/sh` | 同じ |
| `container_exec_line` | `wslc container exec ID /bin/sh -c LINE` | `docker container exec ID /bin/sh -c LINE` | 同じ |
| `container_export` | `wslc container export --output /FILE ID` | `docker container export --output /FILE ID` | 同じ |
| `container_cp` | `wslc container cp -- SRC DST` | `docker container cp -- SRC DST` | 同じ |
| `container_run` | `wslc container run --detach --name NAME --publish 8080:80 --volume VOL:/data --env K=V --restart always --rm --gpus all --cpus 1.5 --memory 512m IMAGE CMD` | `docker container run --detach --name NAME --publish 8080:80 --volume VOL:/data --env K=V --restart always --rm --gpus all --cpus 1.5 --memory 512m IMAGE CMD` | 同じ |
| `container_run` | `wslc container create IMAGE` | `docker container create IMAGE` | 同じ |
| `image_list` | `wslc image list --format json --no-trunc` | `docker image list --format {{json .}} --no-trunc` | JSON の指定 |
| `image_inspect` | `wslc image inspect --format json IMAGE` | `docker image inspect IMAGE` | JSON の指定が要らない |
| `image_pull` | `wslc image pull IMAGE` | `docker image pull IMAGE` | 同じ |
| `image_push` | `wslc image push IMAGE` | `docker image push IMAGE` | 同じ |
| `image_tag` | `wslc image tag SRC DST` | `docker image tag SRC DST` | 同じ |
| `image_remove` | `wslc image remove IMAGE` | `docker image remove IMAGE` | 同じ |
| `image_prune` | `wslc image prune --force` | `docker image prune --force` | 同じ |
| `image_save` | `wslc image save --output /FILE IMAGE` | `docker image save --output /FILE IMAGE` | 同じ |
| `image_load` | `wslc image load --input /FILE` | `docker image load --input /FILE` | 同じ |
| `image_import` | `wslc image import -- /FILE IMAGE` | `docker image import -- /FILE IMAGE` | 同じ |
| `image_build` | `wslc image build --progress plain -t TAG -f /DIR/Dockerfile --build-arg K=V --target STAGE --no-cache --pull --secret id=ID,type=env,env=TSW_SECRET_0 /DIR` | `docker image build --progress plain -t TAG -f /DIR/Dockerfile --build-arg K=V --target STAGE --no-cache --pull --secret id=ID,type=env,env=TSW_SECRET_0 /DIR` | 引数は同じ。`DOCKER_BUILDKIT=1` を付け、シークレットの値は標準入力で渡す |
| `volume_list` | `wslc volume list --format json` | `docker volume list --format {{json .}}` | JSON の指定 |
| `volume_inspect` | `wslc volume inspect --format json VOL` | `docker volume inspect VOL` | JSON の指定が要らない |
| `volume_create` | `wslc volume create VOL` | `docker volume create VOL` | 同じ |
| `volume_remove` | `wslc volume remove VOL` | `docker volume remove VOL` | 同じ |
| `volume_prune` | `wslc volume prune --force` | `docker volume prune --force` | 同じ |
| `volume_export` | `wslc container run --rm --volume VOL:/tsw-volume:ro --volume /DIR:/tsw-backup HELPER tar -cf /tsw-backup/FILE -C /tsw-volume .` | `docker container run --rm --volume VOL:/tsw-volume:ro --volume /DIR:/tsw-backup HELPER tar -cf /tsw-backup/FILE -C /tsw-volume .` | 同じ |
| `volume_import` | `wslc container run --rm --volume VOL:/tsw-volume --volume /DIR:/tsw-backup:ro HELPER tar -xf /tsw-backup/FILE -C /tsw-volume` | `docker container run --rm --volume VOL:/tsw-volume --volume /DIR:/tsw-backup:ro HELPER tar -xf /tsw-backup/FILE -C /tsw-volume` | 同じ |
| `volume_backup` | `wslc container run --rm --volume VOL:/tsw-volume:ro --volume /DIR:/tsw-backup HELPER /bin/sh -c <スクリプト>` | `docker container run --rm --volume VOL:/tsw-volume:ro --volume /DIR:/tsw-backup HELPER /bin/sh -c <スクリプト>` | 同じ |
| `secret_write` | `wslc container run --rm --interactive --volume tsw-secret-NAME:/tsw-secret HELPER /bin/sh -c <スクリプト>` | `docker container run --rm --interactive --volume tsw-secret-NAME:/tsw-secret HELPER /bin/sh -c <スクリプト>` | 同じ |
| `network_list` | `wslc network list --format json` | `docker network list --format {{json .}}` | JSON の指定 |
| `network_inspect` | `wslc network inspect --format json NET` | `docker network inspect NET` | JSON の指定が要らない |
| `network_create` | `wslc network create NET` | `docker network create NET` | 同じ |
| `network_remove` | `wslc network remove NET` | `docker network remove NET` | 同じ |
| `network_prune` | `wslc network prune --force` | `docker network prune --force` | 同じ |
| `network_connect` | `wslc network connect NET ID` | `docker network connect NET ID` | 同じ |
| `network_connect` | `wslc network disconnect NET ID` | `docker network disconnect NET ID` | 同じ |
| `registry_login` | `wslc registry login --username USER --password-stdin SERVER` | `docker login --username USER --password-stdin SERVER` | `registry` を付けない |
| `registry_logout` | `wslc registry logout SERVER` | `docker logout SERVER` | `registry` を付けない |
| `system_info` | `wslc system info --format json` | `docker system info --format {{json .}}` | JSON の指定 |
| `version` | `wslc version --format json` | `docker version --format {{json .}}` | JSON の指定 |
| `system_events` | `wslc system events --format json` | `docker system events --format {{json .}}` | JSON の指定 |
| `session_list` | `wslc system session list` | — | docker に無い。接続先では断る |
| `session_terminate` | `wslc system session terminate NAME` | — | docker に無い。接続先では断る |
| `settings_reset` | `wslc settings reset` | — | docker に無い。接続先では断る |
<!-- /spec:commands -->

## 4. wslc と docker の違い

### 4.1 引数

| 違い | wslc | docker | 対応 |
|---|---|---|---|
| 一覧を JSON で出す | `--format json` | `--format '{{json .}}'` | docker の `--format json` は 23.0 以降。古い版では文字 `json` を出すため、どの版でも使えるテンプレートを使う |
| 詳細を JSON で出す | `--format json` | 指定なし | docker は指定しなければ JSON の配列（字下げつき） |
| 使用量を 1 回だけ出す | 指定なし（1 回で終わる） | `--no-stream` | docker は付けないと終わらない |
| 停止を待つ秒数 | `stop --time`、`restart --timeout` | `-t` | docker は版によって `--time` と `--timeout` に分かれる。短い形はどの版でも使える |
| レジストリ | `registry login` / `logout` | `login` / `logout` | docker に `registry` は無い |
| ビルド | `image build` | `DOCKER_BUILDKIT=1` を付けた `image build` | `--secret` と `--progress` に BuildKit が要る。23.0 より前は既定が無効 |
| セッション | `system session` | 無い | 接続先では断る |

### 4.2 出力

| 違い | wslc | docker | 対応 |
|---|---|---|---|
| `container stats` の `PIDs` | 数値 | 文字列 | どちらも文字列として読む |
| `image list` の `Containers` | 数 | 版によって `N/A` | 数でなければ「使用中か不明」にする |
| `volume list` の `Driver` | `guest` | `local` など | そのまま表示 |
| `version` | `Client` だけ | `Client` と `Server` | 接続先では `Server` があることを、接続できる条件にする |
| `inspect` | 1 行の配列 | 字下げつきの配列 | どちらも全体を JSON として読む |

### 4.3 終了コードとエラー

| 場面 | wslc | docker | 対応 |
|---|---|---|---|
| 対象が無い | 1 と `WSLC_E_*_NOT_FOUND` | 1 と `No such …` | どちらも「対象が無い」に分類 |
| 権限が無い | `E_ACCESSDENIED` | 1 と `permission denied while trying to connect to the …` | どちらも「権限が無い」に分類 |
| 無い対象の `remove --force` | 0 | 0 | 同じ（一部失敗が終了コードに現れない） |
| `inspect` の対象が無い | 1 と `[]` | 1 と `[]` | 同じ |
| コマンドが無い | 起動できない | 127（シェルが返す） | 接続のときに確かめる |
| SSH の失敗 | ― | 255（`ssh` が返す） | 「接続できない」に分類 |

### 4.4 動作

| 違い | wslc | docker（SSH） |
|---|---|---|
| ファイル・フォルダのパス | この PC（`C:\…`） | 接続先（`/…`） |
| 権限の範囲 | ユーザーごとのセッションとストレージ | 接続先の全員で共有。ほかの人が作ったコンテナも見える |
| 自動起動 | 設定で「自動」にしたコンテナを TsumikiWin が起動する | Docker Engine が再起動ポリシーで起動する |
| 1 回の操作にかかる時間 | プロセスの起動だけ | SSH の接続が毎回加わる |

### 4.5 確かめた環境

docker の列は Docker Engine 29.10.2（Linux）と OpenSSH 9.6 で確かめた。古い版についての記述は Docker の文書による。wslc の列は `FACTS.md`。

## 5. コードを変えたときの直し方

| 変えたもの | 直すところ |
|---|---|
| `wslc-commands` に関数を足す・引数を変える | 3 章の表。`cargo test -p wslc-commands --test spec` が、正しい表を表示して失敗する。`to_docker` の変換も決める |
| API のルートを足す・消す | 2 章の表。`cargo test -p tsumikiwin-api --test spec` が、足りないものと余分なものを表示して失敗する |
| 画面の操作で使うコマンドを変える | 2 章の「使うコマンド」。関数名が実在するかはテストで分かるが、組み合わせが正しいかは人が確かめる |
| docker の出力・終了コードの扱い | 4 章 |
