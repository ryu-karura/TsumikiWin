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
