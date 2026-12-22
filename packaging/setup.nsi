Unicode True
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!define APP "VPN Tester"
!define VERSION "0.1.1"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\VPNTester"
Var Updating
Name "${APP}"
OutFile "${BUILD}/VPN-Tester-${VERSION}-x64-Setup.exe"
RequestExecutionLevel admin
SetCompressor /SOLID zlib
AllowSkipFiles off
InstallDir "$PROGRAMFILES64\VPN Tester"
!define MUI_ICON "..\app.ico"
!define MUI_UNICON "..\app.ico"
!define MUI_WELCOMEPAGE_TEXT "Для обновления закройте VPN Tester через меню значка в трее. Подписки и правила сохранятся. При перезапуске фоновой задачи VPN прервётся, трафик может идти напрямую.$\r$\n$\r$\nПри первой установке создаётся задача с правами SYSTEM. Она запускается при загрузке Windows. Маршруты действуют для всего ПК. Управление доступно учётной записи, подтвердившей установку.$\r$\n$\r$\nТестовая версия для личного ПК."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TEXT "Откройте VPN Tester через меню «Пуск». Для ручного подключения нажмите кнопку питания. При включённой автоматизации клиент подключится сам. Если список пуст, добавьте серверы кнопкой «+»."
!insertmacro MUI_PAGE_FINISH
!define MUI_UNCONFIRMPAGE_TEXT_TOP "VPN Tester будет отключён. Удалятся приложение, фоновая задача и все сохранённые подписки и правила."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Russian"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Требуется Windows x64."
    Abort
  ${EndIf}
  SetRegView 64
  StrCpy $INSTDIR "$PROGRAMFILES64\VPN Tester"
  IfFileExists "$INSTDIR\*.*" 0 ok
  ; Only update known versions with compatible network binaries and task layout.
  ReadRegStr $0 HKLM "${UNKEY}" "DisplayVersion"
  StrCmp $0 "0.1.0" known
  StrCmp $0 "${VERSION}" 0 unknown
  known:
    ReadRegStr $0 HKLM "${UNKEY}" "UninstallString"
    StrCmp $0 '"$INSTDIR\Uninstall.exe"' 0 unknown
    IfFileExists "$INSTDIR\Uninstall.exe" 0 unknown
    IfFileExists "$INSTDIR\VPN Tester.exe" 0 unknown
    IfFileExists "$INSTDIR\resources\app\package.json" 0 unknown
    IfFileExists "$INSTDIR\agent\service.js" 0 unknown
    IfFileExists "$INSTDIR\agent\node.exe" 0 unknown
    IfFileExists "$INSTDIR\agent\core\sing-box.exe" 0 unknown
    IfFileExists "$INSTDIR\agent\private\*.*" 0 unknown
    IfFileExists "$INSTDIR\agent\control\*.*" 0 unknown
    StrCpy $Updating 1
    Goto ok
  unknown:
    MessageBox MB_ICONSTOP "Папка VPN Tester уже существует. Не удалось подтвердить установку версии 0.1.0 или ${VERSION}. Файлы оставлены без изменений." /SD IDOK
    Abort
  ok:
FunctionEnd

!macro RunTask ACTION
  ${DisableX64FSRedirection}
  nsExec::ExecToLog '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy RemoteSigned -File "$INSTDIR\agent\task.ps1" -Mode ${ACTION}'
  Pop $0
  ${EnableX64FSRedirection}
!macroend

Section
  SetRegView 64
  SetShellVarContext all
  StrCpy $INSTDIR "$PROGRAMFILES64\VPN Tester"
  ${If} $Updating == 1
    ; Request exclusive write access without changing the existing executable.
    retryClose:
      System::Call 'kernel32::CreateFileW(w "$INSTDIR\VPN Tester.exe", i 0x40000000, i 0, p 0, i 3, i 0, p 0) p.r0'
      ${If} $0 == -1
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Не удалось открыть VPN Tester для обновления. В меню значка в трее выберите «Закрыть окно и значок», затем нажмите «Повторить»." /SD IDCANCEL IDRETRY retryClose
        Abort
      ${EndIf}
      System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
  SetOutPath "$INSTDIR"
  File "${BUILD}/dist/VPN Tester.exe"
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
      MessageBox MB_ICONSTOP "Не удалось обновить фоновую задачу VPN Tester. Проверьте Планировщик заданий и повторите установку. Подписки и правила сохранены." /SD IDOK
      SetErrorLevel 1
      Abort
    ${EndIf}
    RMDir "$INSTDIR\agent\pending"
    WriteRegStr HKLM "${UNKEY}" "DisplayVersion" "${VERSION}"
    Goto done
  ${EndIf}
  SetOutPath "$INSTDIR\agent"
  File /r "${BUILD}/dist/agent/*"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "${UNKEY}" "DisplayName" "VPN Tester"
  WriteRegStr HKLM "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNKEY}" "DisplayIcon" "$INSTDIR\VPN Tester.exe"
  WriteRegStr HKLM "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  !insertmacro RunTask Install
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Не удалось запустить фоновую задачу. Проверьте Планировщик заданий и политику PowerShell. Удалите VPN Tester через «Установленные приложения»."
    SetErrorLevel 1
    Abort
  ${EndIf}
  CreateShortcut "$SMPROGRAMS\VPN Tester.lnk" "$INSTDIR\VPN Tester.exe"
  CreateShortcut "$DESKTOP\VPN Tester.lnk" "$INSTDIR\VPN Tester.exe"
  WriteRegStr HKLM "Software\Classes\vpntester" "" "URL:VPN Tester"
  WriteRegStr HKLM "Software\Classes\vpntester" "URL Protocol" ""
  WriteRegStr HKLM "Software\Classes\vpntester\shell\open\command" "" '"$INSTDIR\VPN Tester.exe" -- "%1"'
  done:
SectionEnd

Section "Uninstall"
  SetRegView 64
  SetShellVarContext all
  StrCpy $INSTDIR "$PROGRAMFILES64\VPN Tester"
  !insertmacro RunTask Remove
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Не удалось остановить задачу VPN Tester. Проверьте Планировщик заданий и настройки PowerShell."
    Abort
  ${EndIf}
  DeleteRegKey HKLM "${UNKEY}"
  DeleteRegKey HKLM "Software\Classes\vpntester"
  Delete "$SMPROGRAMS\VPN Tester.lnk"
  Delete "$DESKTOP\VPN Tester.lnk"
  SetOutPath "$TEMP"
  RMDir /r "$INSTDIR"
SectionEnd
