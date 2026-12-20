TsuminiWin（wslc 用 GUI 管理ツール）

同梱の EXE は 2 つ。
  tsuminiwin.exe       画面アプリ。ダブルクリックで起動（引数なし）
  tsuminiwin-svc.exe   Windows サービス本体と、サービスの導入・撤去

【すぐ使う（サービス登録なし＝単体モード）】
  tsuminiwin.exe を起動する。ログイン不要で、今の Windows ユーザーの権限で wslc を操作する。
  ウィンドウを閉じる・最小化するとタスクトレイに格納される（トレイのアイコンから再表示・終了）。

【サービスとして使う（サービス連携モード）】
  どちらかの方法で登録する（管理者権限の確認＝UAC が出る）。
  ・画面アプリの「サービス」ページの「サービスとして登録」、またはトレイメニューの「サービスとして登録…」
  ・管理者のコマンドプロンプトで   tsuminiwin-svc.exe install
  登録すると、サービスの登録・起動、許可グループ TsuminiWinUsers の作成（登録したユーザーを追加）、
  証明書の信頼登録まで行う。サービスが動き始めると、画面アプリは自動でサービスの画面
  （https://localhost:47800/ 。ブラウザーからも開ける）に切り替わり、Windows アカウントでのログインになる。
  サービスの起動コマンドは  tsuminiwin-svc.exe service （サービスが自動で使う）。

【コンテナの自動起動】
  「設定」ページ（またはコンテナ一覧の「起動」列）で、コンテナごとに「自動」か「手動」を選ぶ。
  「自動」のコンテナは、設定ページで並べた順に次の時点で起動する（「手動」は起動しない）。
  ・単体モード：画面アプリの起動時
  ・サービス連携モード：サービスの起動時（その時点で Windows にサインインしている人）と、Windows へのサインイン時
  起動はそのユーザー本人の権限で行う。設定はアカウントごとに保存される（単体モードとサービスでは別々）。
  管理者モードのコンテナは対象外。止めたいときは config.toml に [autostart] enabled = false。

【サービスの管理（「サービス」ページ）】
  登録・登録解除・開始・停止と、起動方法（自動（遅延開始）・自動・手動・無効）の変更ができる。
  ・単体モード（画面アプリ）から：操作のたびに管理者権限の確認（UAC）が出る
  ・サービスの画面（https://localhost:47800/）から：「管理者モード」でログインしたときだけ操作できる
    （停止・登録解除をすると、その画面は接続できなくなる。画面アプリは単体モードに切り替わる）
  コマンドでも同じことができる（管理者で）：
    tsuminiwin-svc.exe service-start / service-stop
    tsuminiwin-svc.exe service-start-type delayed-auto|auto|manual|disabled

【撤去】
  トレイメニューの「サービスの登録を解除…」、または管理者で  tsuminiwin-svc.exe uninstall
  設定・データ・ログ（%ProgramFiles%\TsuminiWin の config.toml・data・logs）は残す。
  サービスの導入・撤去は、2 つの EXE を同じフォルダに置いたまま行う（サービスは Program Files にコピーされる）。

【設定・データ・ログの保存先】
  既定は EXE と同じフォルダ（書き込めなければ %LocalAppData%\TsuminiWin。サービスは %ProgramData%\TsuminiWin）。
  サービスとして登録すると %ProgramFiles%\TsuminiWin が EXE のフォルダになる。
    config.toml     設定（任意。無ければ既定値）
    data\           データベース・証明書
    logs\app\       アプリのログ（日ごと。既定 14 日分）
    logs\wslc\      実行した wslc コマンドのログ（日ごと。--env の値は伏せる）
  実際の保存先は logs\app\ のログの起動時の行（「保存先: ...」）にも出る。

【メモ】
- サービス連携モードでログインできるのは TsuminiWinUsers のメンバー。追加: net localgroup TsuminiWinUsers ユーザー名 /add
- 通常権限と「管理者モード」は wslc の別セッションになり、コンテナ・イメージも別々になる。
- 単体モードとサービス連携モードは、同じユーザーの wslc を操作する（通常権限のセッション）。
- 0.x は先行版。サービスとしての導入と、サービスからのコンテナの自動起動は実機での検証途中。不具合は GitHub の Issue へ。
- ライセンス: LICENSE（MIT）。同梱ライブラリの表記は THIRD-PARTY-NOTICES.html。
