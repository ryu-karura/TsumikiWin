# AGENTS.md — wslc-commands（wslc の引数）

画面の操作を `wslc` の引数（`WslcCommand`）に変換する。ここで作った引数をそのまま `wslc-runner` が実行する。
wslc の実際の出力・終了コード・オプションは `docs/FACTS.md` を正とする（推測でオプションを足さない）。

## コマンドを足す・変えるとき

- 関数 1 つにつき wslc のサブコマンド 1 つ。戻り値は `Result<WslcCommand, CommandError>`
- 引数は `Args` で 1 要素ずつ積む。スペース区切りの文字列を作って分割しない
- 利用者の入力はすべて `check_*` で検査してから積む。位置引数が `-` で始まるもの（オプション扱いになる）は拒否する
- 秘密（パスワード・トークン）は引数にしない。`--password-stdin` などで `stdin` に入れるか、`secret_env`（子プロセスだけの環境変数）に入れる。`Zeroizing` か `SecretText`（`{:?}` でも中身を出さない）で持つ
- 共通のシークレットのボリューム（`tsw-secret-`）は `secret_write` だけで書く。ボリュームの中身をファイルに出す関数は `check_plain_volume` で断る
- `secret_env` に入れた値は、ジョブの出力から `Redactor` が取り除く
- 値に秘密が入り得る新しいオプションを足したら、`display_redacted` の伏せ字の対象（`SECRET_VALUE_FLAGS`）にも足す。ここが wslc コマンドログ（`docs/STORAGE.md`）の出力になる
- 種類（`CommandKind`）でタイムアウトが決まる。一覧は短く、pull / build は長く、ストリームは無し
- 一括操作は `targets` に対象 ID を入れる（一部失敗の判定に使う）

## docker・podman と SSH

- `engine.rs` の `to_engine` が、`wslc` の引数を `docker` の引数に、さらに `podman` だけの違いを直す。関数やオプションを足したら、`docs/COMMANDS.md` 3 章の表を先に直す（`tests/spec.rs` が照合する）
- `ssh.rs` が、SSH で送る 1 本の文字列と `ssh` の引数を作る。文字列にしてよいのはここだけで、`quote` を通さずに値をつながない

## テスト

各コマンドに、組み立て結果の引数列のテストと、不正な入力（`-` 始まり、空、制御文字など）を拒否するテストを書く。

```bash
cargo test -p wslc-commands
```
