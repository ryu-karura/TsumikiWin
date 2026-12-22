# 未実装・未確認の一覧

残っている作業だけを書く。済んだ項目は消し、挙動は `SPEC.md`、実機で確かめた結果は `FACTS.md` に書く（経緯は git の履歴で見る）。
`V-xx` は検証項目の番号で、コードのコメントと `tools/collect-wslc-facts.ps1` でも使う。

## 1. 未実装

### API だけあり画面が無い

- イメージの push・build・タグ付け
- レジストリのログイン・ログアウト
- ネットワークの接続・切断
- コンテナ・ボリューム・ネットワークのクリーンアップ（prune）
- wslc のイベント表示
- wslc セッションの一覧・終了（管理者モード）

### 機能が無い

- 構成図（コンテナとイメージ・ネットワーク・保存先のつながりを 1 画面に示す）。モックは `design/mockup/index.html#map`
- Exec タブ（ConPTY の対話端末）、Files タブ
- wslc の `settings.yaml` の編集
- 名前付きパイプ SSO、証明書ピン留め
- Compose
- 英語 UI
- pull などが `TLS handshake timeout` で失敗したときの、セキュリティソフトについての案内（`FACTS.md` 6 章）

## 2. 実機で未確認

Linux と GitHub Actions（windows-latest）のテストは偽 wslc を使う。次は Windows 11 + wslc の実機での確認が要る。

### サービス（V-02・V-08・V-09）

- `install` / `uninstall`
- `LogonUserW` での認証と、`CreateProcessAsUserW` での `wslc` の起動、ログオフ中の動作
- 「現在のユーザー」での接続（接続元プロセスの特定。WebView2 とブラウザーから）
- コンテナの自動起動（`WTSQueryUserToken`、サインインの通知）
- 画面からのサービス管理（UAC 経由の開始・停止・起動方法の変更、サービス自身による停止・解除）

### エクスポート・インポート

- `container run` のボリューム指定での Windows パスと `:ro`、補助コンテナの `tar`
- `image save` / `image load` の実行（引数は help で確認済み）
- サービスからのファイル有無の確認

### 作り直し

- `container inspect` の項目名：`HostConfig` の `PortBindings`・`RestartPolicy`・`NanoCpus`・`Memory`・`Binds`、`Mounts`、`Config.Cmd`

### wslc の仕様

- `--session` に指定できる名前の規則、`system session terminate` へのセッションの渡し方
- `settings reset` の確認プロンプトの有無
- `image pull` の進捗の形式
