Unicode True
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!define APP "SimpleVPN"
!define VERSION "0.1.2"
; Keep the internal product ID across the rename for a single uninstall entry.
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\VPNTester"
Var Updating
Var PreviousExe
Name "${APP}"
OutFile "${BUILD}/${APP}-${VERSION}-x64-Setup.exe"
RequestExecutionLevel admin
SetCompressor /SOLID zlib
AllowSkipFiles off
InstallDir "$PROGRAMFILES64\${APP}"
!define MUI_ICON "..\app.ico"
!define MUI_UNICON "..\app.ico"
!define MUI_WELCOMEPAGE_TEXT "Для обновления закройте приложение через меню значка в трее. Подписки и правила сохранятся. При перезапуске фоновой задачи VPN прервётся, трафик может идти напрямую.$\r$\n$\r$\nПри первой установке создаётся задача с правами SYSTEM. Она запускается при загрузке Windows. Маршруты действуют для всего ПК. Управление доступно учётной записи, подтвердившей установку.$\r$\n$\r$\nТестовая версия для личного ПК."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TEXT "Откройте ${APP} через меню «Пуск». Для ручного подключения нажмите кнопку питания. При включённой автоматизации клиент подключится сам. Если список пуст, добавьте серверы кнопкой «+»."
!insertmacro MUI_PAGE_FINISH
!define MUI_UNCONFIRMPAGE_TEXT_TOP "${APP} будет отключён. Удалятся приложение, фоновая задача и все сохранённые подписки и правила."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Требуется Windows x64."
    Abort
  ${EndIf}
  SetRegView 64
  StrCpy $INSTDIR "$PROGRAMFILES64\${APP}"
  ReadRegStr $0 HKLM "${UNKEY}" "DisplayVersion"
  ReadRegStr $1 HKLM "${UNKEY}" "UninstallString"
  ${If} $0 == ""
    StrCmp $1 "" 0 unknown
    IfFileExists "$INSTDIR\*.*" unknown
    IfFileExists "$PROGRAMFILES64\VPN Tester\*.*" unknown
    Goto ok
  ${EndIf}

  ; Upgrades keep the original agent directory, ACLs and scheduled task.
  ; Only accept one of the known paths, never an arbitrary registry value.
  ${If} $1 == '"$PROGRAMFILES64\VPN Tester\Uninstall.exe"'
    StrCpy $INSTDIR "$PROGRAMFILES64\VPN Tester"
  ${ElseIf} $1 != '"$INSTDIR\Uninstall.exe"'
    Goto unknown
  ${EndIf}
  ${If} $0 == "0.1.0"
  ${OrIf} $0 == "0.1.1"
    StrCmp $INSTDIR "$PROGRAMFILES64\VPN Tester" 0 unknown
    StrCpy $PreviousExe "$INSTDIR\VPN Tester.exe"
  ${ElseIf} $0 == "${VERSION}"
    StrCpy $PreviousExe "$INSTDIR\${APP}.exe"
  ${Else}
    Goto unknown
  ${EndIf}
  IfFileExists "$INSTDIR\Uninstall.exe" 0 unknown
  IfFileExists "$PreviousExe" 0 unknown
  IfFileExists "$INSTDIR\resources\app\package.json" 0 unknown
  IfFileExists "$INSTDIR\agent\service.js" 0 unknown
  IfFileExists "$INSTDIR\agent\node.exe" 0 unknown
  IfFileExists "$INSTDIR\agent\core\sing-box.exe" 0 unknown
  IfFileExists "$INSTDIR\agent\private\*.*" 0 unknown
  IfFileExists "$INSTDIR\agent\control\*.*" 0 unknown
  StrCpy $Updating 1
  Goto ok
  unknown:
    MessageBox MB_ICONSTOP "Не удалось подтвердить установку SimpleVPN ${VERSION} или VPN Tester 0.1.0–0.1.1. Файлы оставлены без изменений." /SD IDOK
    Abort
  ok:
FunctionEnd

!macro RunTask ACTION
  ${DisableX64FSRedirection}
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "$INSTDIR\agent\task.ps1" -Mode ${ACTION}'
  Pop $0
  ${EnableX64FSRedirection}
!macroend

!macro RegisterScheme SCHEME
  ReadRegStr $0 HKLM "Software\Classes\${SCHEME}\shell\open\command" ""
  ${If} $0 == ""
  ${OrIf} $0 == '"$PreviousExe" -- "%1"'
    WriteRegStr HKLM "Software\Classes\${SCHEME}" "" "URL:${APP}"
    WriteRegStr HKLM "Software\Classes\${SCHEME}" "URL Protocol" ""
    WriteRegStr HKLM "Software\Classes\${SCHEME}\shell\open\command" "" '"$INSTDIR\${APP}.exe" -- "%1"'
  ${EndIf}
!macroend

!macro RemoveScheme SCHEME
  ReadRegStr $0 HKLM "Software\Classes\${SCHEME}\shell\open\command" ""
  ${If} $0 == '"$INSTDIR\${APP}.exe" -- "%1"'
    DeleteRegKey HKLM "Software\Classes\${SCHEME}"
  ${EndIf}
!macroend

Section
  SetRegView 64
  SetShellVarContext all
  ${If} $Updating == 1
    ; Request exclusive write access without changing the existing executable.
    retryClose:
      System::Call 'kernel32::CreateFileW(w "$PreviousExe", i 0x40000000, i 0, p 0, i 3, i 0, p 0) p.r0'
      ${If} $0 == -1
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Не удалось открыть приложение для обновления. В меню значка в трее выберите «Закрыть окно и значок», затем нажмите «Повторить»." /SD IDCANCEL IDRETRY retryClose
        Abort
      ${EndIf}
      System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
  SetOutPath "$INSTDIR"
  File "${BUILD}/dist/${APP}.exe"
  File "${BUILD}/dist/*.dll"
  File "${BUILD}/dist/*.bin"
  File "${BUILD}/dist/*.pak"
  File "${BUILD}/dist/*.dat"
  File "${BUILD}/dist/*.json"
  File "${BUILD}/dist/LICENSE*"
  File "NOTICE.txt"
  SetOutPath "$INSTDIR\locales"
  File "${BUILD}/dist/locales/en-US.pak"
  File "${BUILD}/dist/locales/ru.pak"
  SetOutPath "$INSTDIR\resources\app"
  File /r "${BUILD}/dist/resources/app/*"
  ${If} $Updating == 1
    ; The 0.1.0 helper only knows Install and Remove. Replace it before
    ; asking for Upgrade, without extracting anything into private or control.
    SetOutPath "$INSTDIR\agent"
    File "${BUILD}/dist/agent/task.ps1"
    SetOutPath "$INSTDIR\agent\pending"
    File "${BUILD}/dist/agent/*.js"
    SetOutPath "$INSTDIR"
    !insertmacro RunTask Upgrade
    ${If} $0 != 0
      MessageBox MB_ICONSTOP "Не удалось обновить фоновую задачу ${APP}. Проверьте Планировщик заданий и повторите установку. Подписки и правила сохранены." /SD IDOK
      SetErrorLevel 1
      Abort
    ${EndIf}
    RMDir "$INSTDIR\agent\pending"
  ${Else}
    SetOutPath "$INSTDIR\agent"
    File /r "${BUILD}/dist/agent/*"
    SetOutPath "$INSTDIR"
  ${EndIf}

  ; Replace the legacy uninstaller, links and protocol handlers after upgrade.
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "${UNKEY}" "DisplayName" "${APP}"
  WriteRegStr HKLM "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNKEY}" "DisplayIcon" "$INSTDIR\${APP}.exe"
  WriteRegStr HKLM "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  ${If} $Updating != 1
    !insertmacro RunTask Install
    ${If} $0 != 0
      MessageBox MB_ICONSTOP "Не удалось запустить фоновую задачу. Проверьте Планировщик заданий и политику PowerShell. Удалите ${APP} через «Установленные приложения»."
      SetErrorLevel 1
      Abort
    ${EndIf}
  ${EndIf}
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${APP}.exe"
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\${APP}.exe"
  !insertmacro RegisterScheme simplevpn
  !insertmacro RegisterScheme vpntester
  ${If} $PreviousExe == "$INSTDIR\VPN Tester.exe"
    Delete "$SMPROGRAMS\VPN Tester.lnk"
    Delete "$DESKTOP\VPN Tester.lnk"
    Delete "$PreviousExe"
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetRegView 64
  SetShellVarContext all
  ; Use the running uninstaller's directory for both installation layouts.
  ReadRegStr $0 HKLM "${UNKEY}" "UninstallString"
  ${If} $0 != '"$INSTDIR\Uninstall.exe"'
    Abort
  ${EndIf}
  ${If} $INSTDIR != "$PROGRAMFILES64\${APP}"
  ${AndIf} $INSTDIR != "$PROGRAMFILES64\VPN Tester"
    Abort
  ${EndIf}
  !insertmacro RunTask Remove
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Не удалось остановить задачу ${APP}. Проверьте Планировщик заданий и настройки PowerShell."
    Abort
  ${EndIf}
  DeleteRegKey HKLM "${UNKEY}"
  !insertmacro RemoveScheme simplevpn
  !insertmacro RemoveScheme vpntester
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  SetOutPath "$TEMP"
  RMDir /r "$INSTDIR"
SectionEnd
