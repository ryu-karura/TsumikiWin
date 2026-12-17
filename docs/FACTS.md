# 実機採取結果（wslc 3.0.5.0 / Windows 11 Pro 10.0.26300）

採取日 2026-12-17、通常権限（管理者アカウントの制限トークン）、コンテナ・イメージなしの状態。
`tools/collect-wslc-facts.ps1` の出力に基づく。

| 項目 | 結果 | 反映 |
|---|---|---|
| V-01 トークン | Administrators は deny only、整合性 Medium。制限トークンの挙動は設計どおり。LogonUserW 経由は未確認。昇格実行の結果は未採取 | 設計維持。昇格版を要採取 |
| V-03 文字コード | stdout/stderr とも BOM なし UTF-8、OS 言語（日本語）で翻訳される | メッセージ照合は不可。エラーコード名（`WSLC_E_*`）で分類 |
| V-05 サービス名 | `WSLService`（Automatic） | インストーラーに `depend= WSLService` を追加 |
| V-06 settings.yaml | `system info` の `Client.SettingsFile` = `%LOCALAPPDATA%\wslc\settings.yaml` | パスは API で取得する方針 |
| version JSON | `{"Client":{"Version":"3.0.5.0"}}`（設計の想定は最上位 `Version`） | UI・fake-wslc を修正 |
| system info JSON | 単一オブジェクト `Client{...}` / `Server{SessionManagerVersion, Sessions[]}` | 型は `Value` のまま |
| session list | 翻訳された文字列表（JSON 未確認） | 表パースは避ける |
| 空の一覧 | container / image list / stats は 0 バイト | 空として扱う（実装済み） |
| system events | ストリーム。無出力で継続 | ストリーム扱い（実装どおり） |
| volume list | 1 行 JSON。Driver=guest、多くが "N/A"、Labels は "k=v,k2=v2" 文字列 | モックを修正 |
| network list | JSON Lines。サブネット欄なし（IPv4/IPv6 あり） | モックのサブネット列を除去 |
| 存在しない対象の削除 | stderr に `WSLC_E_CONTAINER_NOT_FOUND`。終了コードはスクリプト不具合で欠落 | `ErrorClass::NotFound` と `error_code` を追加 |
| settings reset | 3.0.5.0 の help は `settings` を「設定ファイルを開く」とだけ記載。reset の存在は未確認 | `--help` 総当たりで確認予定 |

## 未確定
- V-04 コンテナ／イメージ JSON の形（実体なし）。V-07 stats の挙動（実体なし）。
- 終了コードの実値。スクリプトを修正済みで、再採取が必要。
- V-02・V-08 はサービス導入後の確認。

再採取は通常権限・管理者権限で各 1 回、`-WithContainer` 付きを 1 回（alpine を取得し、tsw-facts-probe を作成・削除する）。

## 2 回目の採取（非管理者 2 ファイル、うち 1 つは -WithContainer）
- **終了コードを取得できた。** 存在しない対象の `stop` / `logs` / `remove`（`--force` なし）は終了コード 1 で、stderr に `WSLC_E_CONTAINER_NOT_FOUND`。`remove --force` は存在しない対象でも終了コード 0 で出力なし。
- **`inspect` の対象なし：** stdout は `[]`、終了コード 1。stderr に `WSLC_E_*` コードなし（メッセージのみ）。
- **`container stats` は「スナップショット」：** help に記載。`--no-stream` はなく、`--all` / `--format` / `--no-trunc` だけ。ストリーム扱いは不要。
- **`image pull` に `--progress` はない**（`--all-tags` と `--quiet` のみ）。TsuminiWin が付けていた `--progress plain` は実機で失敗するため削除した。
- **`system session list` に `--format` はない**（終了コード 1）。`system prune` も存在しない。
- **`settings reset` は存在する**（help に記載）。`--force` の有無は `settings reset --help` で要確認。
- **help で確認できたもの：** list（`--all --filter --format --last --latest --no-trunc --quiet --size`）、run/create の全フラグ（`--gpus` は説明が英語）、stop は `--time`、restart は `--timeout`、remove は `--force --volumes`、logs は `--follow --tail --timestamps --since --until`、build は `--progress auto|tty|plain|quiet --secret --output`、volume・network の create/remove/inspect/prune、registry login は `--password-stdin`。
- **alpine の取得が失敗した：** `Get "https://registry-1.docker.io/v2/": net/http: TLS handshake timeout`（`E_FAIL`）。採取機のネットワーク（プロキシ・VPN など）が原因とみられ、コンテナ・イメージの JSON と stats は未採取のまま。
- 管理者権限での採取はまだない。

## 3 回目の採取（非管理者、-WithContainer）
- ファイルは `image pull alpine:latest` の見出しで終わっており、取得が完了しないまま採取が止まった（待機中か中断）。コンテナ・イメージ JSON と stats の実データは未採取。
- `settings reset` に `--force` はない（`-?` のみ）。確認プロンプトの有無は未確認のため、`--force` を外した。
- `system session terminate` の help に位置引数の記載がない。セッション名・ID の渡し方は未確認。
- `container cp <source> <target>`（`-a -L -q`）、`image save -o`、`image load -i`、`image import <file> [<image>]`、`network prune --force --filter`、`network connect <network> <container>` を help で確認。現在の引数は整合。
- `image pull` が長時間止まる環境では、取得を `-WithContainer` から外し、取得済みイメージで確認する方針にする。

## 既知の環境問題：セキュリティソフトの TLS 検査
- 症状：`wslc image pull` が `Get "https://registry-1.docker.io/v2/": net/http: TLS handshake timeout`（`E_FAIL`）で失敗する。Windows 側の `curl.exe` と通常の WSL（`wsl -e curl`）は成功する。
- 原因：Norton Safe Web が wslc セッション VM の通信を妨害していた（利用者の報告による。Issue の本文は未確認）。
- 対処：Safe Web の一時無効化、または例外登録。Docker Hub では `registry-1.docker.io`、`auth.docker.io`、`production.cloudfront.docker.com`（レイヤー配信。利用者の報告）が必要。
- TsuminiWin への反映：取得系ジョブ（pull / push / build）が `E_FAIL` と `TLS handshake timeout` で失敗したとき、UI にこの案内を出す（未実装）。

## 4 回目の採取（非管理者、-WithContainer 成功）
alpine の取得後、コンテナの作成・停止・削除まで完了した。

- **V-04 解決：コンテナ一覧**は JSON Lines。キーは `ID, Names, Image, Command, CreatedAt, RunningFor, State, Status, HealthStatus, Ports, Mounts, Networks, Labels, LocalVolumes, Size, Platform`。`Platform` だけオブジェクト（`{"architecture","os"}`）で、ほかは文字列。`State` は `running` など。`Labels` は文字列（"k=v,..."）。型は既存の `ContainerSummary` と一致していた。
- **イメージ一覧**は `Containers, CreatedAt, CreatedSince, Digest("<none>"), ID("sha256:..."), Repository, SharedSize, Size("8.46MB"), Tag, UniqueSize`。`ImageSummary` と一致。サイズは人間向け文字列なので、数値のソートには使えない。
- **inspect** は JSON 配列。`Config / HostConfig / Id / Image / Mounts / Name("/名前") / NetworkSettings.Networks.<net>.IPAddress / State{Running,Status,ExitCode,StartedAt,FinishedAt,Health}`。`--format json` は 1 行、指定なしはインデント付き。
- **stats** は 1 コンテナ 1 行の JSON：`BlockIO, CPUPerc("0.00%"), ID, MemPerc, MemUsage("2.492MiB / 14.02GiB"), Name, NetIO, PIDs(数値)`。スナップショットで即終了（V-07 解決）。値は単位つき文字列なので、グラフ用に解析が必要。
- **`image pull`** は stdout に `latest: Pulling from library/alpine` などを出力し、終了コード 0。進捗の形式は未確認。
- **`container run --detach`** は stdout に完全な 64 桁 ID だけを出力。
- **`stop` と `remove`** は stdout に対象の「名前」（CRLF 付き）を出力。ID ではなく指定した文字列がそのまま返る。
- **一部失敗：** `remove --force <存在>, <存在しない>` は終了コード 0 で、存在するほうの名前だけを出力。`--force` ありでは一部失敗が表面化しない。`--force` なしでは終了コード 1（`WSLC_E_CONTAINER_NOT_FOUND`）。
- 実データを `wslc-model` の回帰テストに追加した。

## 5 回目の採取（管理者権限、-WithContainer なし）— V-01 解決
- 昇格トークンでは `IsInRole(Administrators)` が True、整合性レベルは High。
- **昇格トークンの `wslc` は別セッションを使う。** `system info` の `Sessions` に次の 2 つが並んだ：
  - ID 1 `wslc-cli-toriihara`（通常権限）
  - ID 2 `wslc-cli-admin-toriihara`（管理者権限、CreatorPid が別）
- **ストレージも別。** 管理者側の `image list`・`container list`・`volume list` は空だった。通常権限側の alpine は見えない。network は管理者側で別 ID（bridge は `76d50f08afb4`）。
- 実装への影響：
  - TsuminiWin の既定は制限トークン（通常のコマンドプロンプトと同じセッション）で、設計どおりで正しい。
  - 「管理者モード」は別の世界（別のコンテナ・イメージ一式）を操作する機能になる。UI に現在のセッション名（`system info` の `Sessions`）を常に表示し、取り違えを防ぐ。
  - グローバルオプション `--session` で明示指定できるが、指定できる名前の規則は未確認。
- 管理者権限でも help 出力や JSON の形は通常権限と同じ。
