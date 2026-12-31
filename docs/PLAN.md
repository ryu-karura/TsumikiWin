# 未実装・未確認の一覧

残っている作業だけを書く。済んだ項目は消し、挙動は `SPEC.md`、実機で確かめた結果は `FACTS.md` に書く（経緯は git の履歴で見る）。
`V-xx` は検証項目の番号で、コードのコメントと `tools/collect-wslc-facts.ps1` でも使う。

## 1. 未実装

### API だけあり画面が無い

- イメージの push・タグ付け
- レジストリのログイン・ログアウト
- コンテナ・ボリューム・ネットワークのクリーンアップ（prune）
- wslc のイベント表示
- wslc セッションの一覧・終了（管理者モード）

### 機能が無い

- Files タブ
- wslc の `settings.yaml` の編集
- 名前付きパイプ SSO、証明書ピン留め
- Compose
- 共通のシークレットの、ビルドでの利用と、暗号化しての保存
- 英語 UI
- スケジュール：失敗したときの通知（トースト・メール）と再試行、ヘルスチェックが正常になるまで待つ手順、イメージの pull・クリーンアップ・コンテナの作り直しの手順、途中で終了したときの残りの手順（後片付け）の再開
- pull などが `TLS handshake timeout` で失敗したときの、セキュリティソフトについての案内（`FACTS.md` 6 章）

## 2. 実機で未確認

Linux と GitHub Actions（windows-latest）のテストは偽 wslc を使う。次は Windows 11 + wslc の実機での確認が要る。

### サービス（V-02・V-08・V-09）

- `install` / `uninstall`
- `LogonUserW` での認証と、`CreateProcessAsUserW` での `wslc` の起動、ログオフ中の動作
- 「現在のユーザー」で接続した管理者による、サービスの停止・登録解除・起動方法の変更と更新。管理者でないユーザーでは操作できないこと
- コンテナの自動起動（`WTSQueryUserToken`、サインインの通知）
- 「自動」のコンテナの再起動の確認（5 分ごと。サインイン中のトークンと S4U のそれぞれ）と、監査・イベントログへの記録
- スケジュール実行（予定ごとの `WTSQueryUserToken`、ロック中・切断中・スリープからの復帰後の動作）
- サインインしていない間の動作（S4U。`RUNTIME.md` 5 章）。タスク スケジューラからの起動で確かめたことは `FACTS.md` 7 章
  - サービスからの `LsaLogonUser` でのトークンの作成。標準ユーザーと管理者のそれぞれ。Microsoft アカウントでサインインするローカルユーザーも
  - PC の起動直後、まだ誰もサインインしていないときの自動起動
  - 管理者のユーザーで、サインイン前にコンテナを起動すること
  - サインイン前に起動したコンテナを、サインインした本人が見て操作できること
  - サインアウト後も動き続けること。サインイン中に画面から起動したコンテナが止まるか、止まったときに 15 秒後の自動起動で戻るか
  - 実行の後に、プロファイルが読み込まれたまま残らないか
- 画面からのサービス管理（UAC 経由の開始・停止・起動方法の変更、サービス自身による停止・解除）

### 画面アプリ

- 日本語入力、ファイルの選択画面、クリップボード
- トレイの操作（アイコンのクリック、メニュー）、ログオン時の起動、Windows の通知
- サービス連携モードでの HTTPS の接続

### 更新

GitHub Actions の Windows では、ZIP の展開と、動いている EXE の入れ替えだけを確かめている。

- 単体モードでの更新：ダウンロードから、画面アプリの再起動と画面の表示まで。ログオン時の自動起動（`--hidden`）で起動していたときと、UAC が要るとき（サービスの登録済み、書き込めないフォルダ）、UAC を断ったとき
- サービスからの更新：LocalSystem での `curl.exe`・`tar.exe`、別プロセスによるサービスの停止・入れ替え・開始、画面の読み込み直し。開始できないときに元の版へ戻ること
- 更新の後の `<名前>.old` の削除

### ターミナル

ConPTY の動作（入力、大きさの変更、終了コード）は、GitHub Actions の Windows で偽 wslc を使って確かめている。

- `container exec` の `--interactive` と `--tty`（help の採取結果が `FACTS.md` に無い）と、実際のシェルでの入力・表示・大きさの変更（`vi`・`top`、日本語、矢印キー、Ctrl+C）
- サービスからの起動：ユーザーのトークンで起動した補助プロセス（`pty-host`）での ConPTY。別のユーザーでの接続（`LogonUserW` のトークン）と管理者モードでも確かめる
- 閉じたときに、コンテナの中のシェルと実行中のコマンドも終わるか
- シェルの無いイメージでの終了コード（126・127 と見なして案内を出している）

### SSH 接続先

Linux の OpenSSH と、Docker Engine 29・Podman 4.9 と 5.7 で、2 つの画面からの接続と操作を確かめている。Windows では、ビルドの型だけを確かめている。

- Windows での接続と操作。とくに `ssh-agent`（名前付きパイプ）、`%USERPROFILE%\.ssh` の `config`・`known_hosts` の読み書き、ログの追従とターミナル
- サービスからの起動：ユーザーのトークンで起動した補助プロセス（`ssh-client`）と、そのユーザーの `.ssh` の読み込み
- PuTTY 形式の秘密鍵、古い SSH サーバー、OpenSSH 以外の SSH サーバー（Dropbear など）
- 接続先が macOS のとき、ログインシェルが `fish`・`zsh` のとき、Docker Engine の古い版（20.10）、Podman の 4.0〜4.8
- Podman の `podman-restart` による自動起動、`loginctl enable-linger` の有無での動作、GPU（CDI）、root でのログイン

### エクスポート・インポート

- `container run` のボリューム指定での Windows パスと `:ro`、補助コンテナの `tar`
- `image save` / `image load` の実行（引数は help で確認済み）
- サービスからのファイル有無の確認

### ビルド

- `image build` の実行と、`--progress plain` の出力の形式
- `--secret` の 3 つの渡し方（`type=file,src=`、`type=env,env=` の入力した値と PC の環境変数）で値が届くこと。サービスからの起動では、環境変数を足した環境ブロックでの `CreateProcessAsUserW` も確かめる
- 渡した値が、イメージ（`image save` の中身と履歴）・`logs\`・データベースに残らないこと
- フォルダ名に `,` を含むパスと、日本語のファイル名のシークレット

### 共通のシークレット

- `container run --rm --interactive` への標準入力が、最後まで補助コンテナに届くこと（改行と日本語を含む値、64 KB の値）。サービスからの起動でも確かめる
- 1 つの `tsw-secret-*` を複数のコンテナで読めること。root 以外で動くイメージでも読めること。値の変更が実行中のコンテナから見えること
- 使用中のボリュームの `volume remove` が断られること
- 値が `logs\`・データベース・`container inspect` に残らないこと

### コンテナの作成

- `templates/` の見本（Apache・Mailpit・Redmine）の起動と、Redmine のビルドから画面の表示まで。Redmine から Mailpit へのメール送信
- 「作成のみ」（`container create`）で作ったコンテナの、一覧での状態の表示と、その後の起動

### スケジュール

- `container exec` の終了コードがコンテナ内のコマンドのものになること、引用符を含むコマンドが崩れずに渡ること
- バックアップの補助コンテナでの `tar`・`mv`・古い世代の削除（`grep -E`・`sort`・`tail`）と、保存先のフォルダが無いときの動作
- 制限時間や取消で `wslc` を中断したとき、コンテナ内のコマンドとバックアップの補助コンテナも終わるか

### 公開ポートをブラウザーで開く

- 画面アプリのリンクから、既定のブラウザーが開くこと（単体モードとサービス連携モード）
- `container list` の `Ports` の、ポートを公開しているときの形式（`0.0.0.0:8080->80/tcp` と見なしている。複数・IPv6・範囲も）
- `container inspect` の `PortBindings` の `HostIp` が IPv6 のときの形（`::`、`::1`、`fd00::1` と角括弧なしで入ると見なしている）

### 作り直し

- `container inspect` の項目名：`HostConfig` の `PortBindings`・`RestartPolicy`・`NanoCpus`・`Memory`・`Binds`、`Mounts`、`Config.Cmd`

### 接続図

- `container inspect` の項目名：`Config.ExposedPorts`（待ち受けポート）、`Config.Env`、`HostConfig.NetworkMode`、`NetworkSettings.Networks`
- `image inspect` の `Config`（`Env`・`Cmd`・`ExposedPorts`）。イメージ由来の設定を除くために使う
- 実行中のコンテナへの `network connect` / `disconnect` がすぐ反映されること
- 設定変更での `container create` → `network connect` → `container start` の順の動作と、失敗時に元の設定へ戻ること
- 同じネットワークのコンテナ同士が、コンテナ名で通信できること
- コンテナが多いときの `inspect` の所要時間

### wslc の仕様

- `--session` に指定できる名前の規則、`system session terminate` へのセッションの渡し方
- `settings reset` の確認プロンプトの有無
- `image pull` の進捗の形式
