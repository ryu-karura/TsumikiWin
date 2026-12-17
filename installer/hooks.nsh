; TsuminiWin インストールフック（Tauri NSIS バンドラー）
; サービス登録・回復動作・許可グループ・証明書の信頼登録を行う（設計書 3.4・9.1・9.2 節）。
; 実機での動作確認が必要（WSL サービス名は検証項目 V-05 のため依存関係は設定しない）。

!macro NSIS_HOOK_PREINSTALL
  ; 更新インストール時は旧サービスを止める
  nsExec::ExecToLog 'sc.exe stop TsuminiWinSvc'
  Sleep 1500
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; データフォルダ：SYSTEM と Administrators のみフルコントロール（ACL）
  ExpandEnvStrings $0 "%ProgramData%\TsuminiWin"
  CreateDirectory "$0"
  nsExec::ExecToLog 'icacls.exe "$0" /inheritance:r /grant:r "*S-1-5-18:(OI)(CI)F" "*S-1-5-32-544:(OI)(CI)F"'

  ; 許可グループ（既にあればエラーは無視）
  nsExec::ExecToLog 'net.exe localgroup TsuminiWinUsers /add /comment:"TsuminiWin users"'

  ; イベントログのソース登録
  WriteRegStr HKLM "SYSTEM\CurrentControlSet\Services\EventLog\Application\TsuminiWin" "EventMessageFile" "%SystemRoot%\System32\EventCreate.exe"
  WriteRegDWORD HKLM "SYSTEM\CurrentControlSet\Services\EventLog\Application\TsuminiWin" "TypesSupported" 7

  ; サービス登録：自動（遅延開始）、LocalSystem
  nsExec::ExecToLog 'sc.exe create TsuminiWinSvc binPath= "\"$INSTDIR\tsuminiwin-svc.exe\"" start= delayed-auto depend= WSLService DisplayName= "TsuminiWin Service"'
  nsExec::ExecToLog 'sc.exe description TsuminiWinSvc "wslc 用 GUI 管理ツール TsuminiWin のサービス"'
  ; 回復動作：1・2 回目は 1 分後に再起動、以降は何もしない。失敗カウントのリセットは 1 日
  nsExec::ExecToLog 'sc.exe failure TsuminiWinSvc reset= 86400 actions= restart/60000/restart/60000//'
  nsExec::ExecToLog 'sc.exe start TsuminiWinSvc'

  ; 自己署名証明書（初回起動で生成）を LocalMachine\Root に登録（管理者承認済みのインストーラーで実施）
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$p=\"$0\tls\cert.pem\"; for($i=0;$i -lt 30 -and -not (Test-Path $p);$i++){Start-Sleep 1}; if(Test-Path $p){certutil.exe -addstore -f Root $p}"'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::ExecToLog 'sc.exe stop TsuminiWinSvc'
  Sleep 1500
  nsExec::ExecToLog 'sc.exe delete TsuminiWinSvc'
  ; 登録した自己署名証明書だけを信頼ストアから外す（サムプリントで特定）
  ExpandEnvStrings $0 "%ProgramData%\TsuminiWin"
  nsExec::ExecToLog 'powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "$p=\"$0\tls\cert.pem\"; if(Test-Path $p){$c=New-Object Security.Cryptography.X509Certificates.X509Certificate2($p); certutil.exe -delstore Root $c.Thumbprint}"'
  DeleteRegKey HKLM "SYSTEM\CurrentControlSet\Services\EventLog\Application\TsuminiWin"
  ; 設定・データ（%ProgramData%\TsuminiWin）は利用者のデータのため削除しない
!macroend
