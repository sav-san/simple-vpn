Unicode True
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!define APP "VPN Tester"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\VPNTester"
Name "${APP}"
OutFile "${BUILD}/VPN-Tester-0.1.0-x64-Setup.exe"
RequestExecutionLevel admin
SetCompressor /SOLID zlib
InstallDir "$PROGRAMFILES64\VPN Tester"
!define MUI_ICON "..\app.ico"
!define MUI_UNICON "..\app.ico"
!define MUI_WELCOMEPAGE_TEXT "VPN Tester для Windows x64 установит окно управления и фоновую задачу с правами SYSTEM для сетевого адаптера. Она запускается при загрузке компьютера.$\r$\n$\r$\nVPN включается вручную, пока вы не активируете автоматизацию. Маршруты действуют для всего ПК. Управление доступно учётной записи, подтвердившей установку.$\r$\n$\r$\nВерсия для тестирования. Продолжайте только на личном ПК."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TEXT "Откройте VPN Tester через меню «Пуск». Добавьте серверы кнопкой «+». Для подключения при загрузке включите полную автоматизацию в настройках."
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
  StrCpy $INSTDIR "$PROGRAMFILES64\VPN Tester"
  IfFileExists "$INSTDIR\*.*" 0 ok
    MessageBox MB_ICONSTOP "Папка VPN Tester уже существует. Перед установкой удалите предыдущую версию, сохранив ссылки на свои подписки."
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
  SetOutPath "$INSTDIR\agent"
  File /r "${BUILD}/dist/agent/*"
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "${UNKEY}" "DisplayName" "VPN Tester"
  WriteRegStr HKLM "${UNKEY}" "DisplayVersion" "0.1.0"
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
