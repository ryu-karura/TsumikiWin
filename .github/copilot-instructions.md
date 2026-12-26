# GitHub Copilot 向けの指示

作業指示の本文はリポジトリ直下の `AGENTS.md`（Claude Code と共通）。作業するフォルダに `AGENTS.md` があれば、それも読むこと。

- `crates/tsumikiwin-ui/AGENTS.md`：画面の作業手順（デザイン方針は `docs/DESIGN_FRONTEND.md`）
- `crates/tsumikiwin-svc/AGENTS.md`：保存先・ログ・設定・`install`
- `crates/wslc-commands/AGENTS.md`：wslc の引数の組み立て

特に守ること（詳細は `AGENTS.md`）：

- コメント・メッセージ・ドキュメント・コミットメッセージは日本語
- `wslc` はシェルを通さず `WslcCommand` で実行する。パスワードを引数・ログに出さない
- 設定・データ・ログの場所は `tsumikiwin_svc::paths::Paths` で決める（既定は EXE と同じフォルダ。`docs/STORAGE.md`）
- コードを変えたら `CHANGELOG.md` の「未リリース」に追記する（`.md` だけの修正は書かない）
- API のルートと `wslc` / `docker` / `podman` の引数は `docs/COMMANDS.md`、SSH 接続先の動作は `docs/REMOTE.md` を正とし、コードより先に直す
- 挙動を変えたら対応する `docs/` を同じコミットで直す
