# 同梱している外部の JavaScript

CDN を使わずに配信するため、npm の配布物をそのまま置いている。中身は編集しない。

| ファイル | 元 |
|---|---|
| `xterm/xterm.js`・`xterm/xterm.css`・`xterm/LICENSE` | `@xterm/xterm` 6.0.0（MIT）の `lib/`・`css/` |
| `xterm/addon-fit.js`・`xterm/LICENSE-addon-fit` | `@xterm/addon-fit` 0.11.0（MIT）の `lib/` |

更新するときは `npm pack @xterm/xterm@<版> @xterm/addon-fit@<版>` で取得して置き換え、この表とリポジトリ直下の `about.hbs`（版とライセンス文）を直す。
