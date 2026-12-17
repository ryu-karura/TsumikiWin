TsuminiWin（wslc 用 GUI 管理ツール）

【導入】（Windows 11 + WSL。管理者権限が必要）
1. この ZIP を展開する。
2. 「管理者として実行」した PowerShell またはコマンドプロンプトで、展開先の tsuminiwin-svc.exe を次のように実行する。

     .\tsuminiwin-svc.exe install

   サービスの登録・起動、許可グループ TsuminiWinUsers の作成（実行したユーザーを追加）、
   証明書の信頼登録まで行う。
3. ブラウザーで https://localhost:47800/ を開き、Windows のアカウントでログインする。

【撤去】
   .\tsuminiwin-svc.exe uninstall
   設定とデータ（%ProgramData%\TsuminiWin）は残す。

【メモ】
- ログインできるのは TsuminiWinUsers のメンバー。追加: net localgroup TsuminiWinUsers ユーザー名 /add
- 通常権限と「管理者モード」は wslc の別セッションになり、コンテナ・イメージも別々になる。
- 0.x は先行版。サービスとしての導入は実機での検証途中。不具合は GitHub の Issue へ。
- ライセンス: LICENSE（MIT）。同梱ライブラリの表記は THIRD-PARTY-NOTICES.html。
