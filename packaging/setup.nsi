Unicode True
!include "MUI2.nsh"
!include "x64.nsh"
!include "LogicLib.nsh"
!define APP "SimpleVPN"
!define VERSION "0.2.16"
; Key the Shell icon by the first 12 hex digits of app.ico's SHA-256.
; Explorer can cache an older executable icon even after the EXE is replaced.
!define SHELL_ICON "${APP}-faba576997f4.ico"
!define RECOVERY_SHORTCUT "${APP} — Снять блокировку сети.lnk"
; Preserve the product key for in-place upgrades.
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\VPNTester"
Var PreviousExe
Var LegacyTask
Var NativeUpgrade
Name "${APP}"
OutFile "${BUILD}/${APP}-${VERSION}-x64-Setup.exe"
RequestExecutionLevel admin
SetCompressor /SOLID zlib
AllowSkipFiles off
InstallDir "$PROGRAMFILES64\${APP}"
!define MUI_ICON "..\app.ico"
!define MUI_UNICON "..\app.ico"
!define MUI_WELCOMEPAGE_TEXT "Установщик содержит все компоненты. Предыдущая версия не требуется. Для обновления закройте SimpleVPN через меню значка в трее. Подписки и правила сохранятся. VPN прервётся. Включённый Kill Switch останется активен. Без него трафик может идти напрямую.$\r$\n$\r$\nСлужба SimpleVPN работает с правами SYSTEM и запускается при загрузке Windows. Маршруты действуют для всего ПК. Управление доступно учётной записи, подтвердившей установку.$\r$\n$\r$\nТестовая версия для личного ПК."
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TEXT "Откройте ${APP} через меню «Пуск». Если список пуст, добавьте серверы кнопкой «+». Для ручного подключения нажмите кнопку питания. В настройках можно включить Kill Switch. При обрыве он блокирует маршруты «Через VPN». Прямые подключения используют ваш обычный IP.$\r$\n$\r$\nДля аварийного отключения защиты выберите в меню «Пуск» пункт «${APP} — Снять блокировку сети»."
!insertmacro MUI_PAGE_FINISH
!define MUI_UNCONFIRMPAGE_TEXT_TOP "VPN отключится, Kill Switch будет снят. Трафик сможет идти напрямую. Приложение, служба, подписки и правила будут удалены."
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
  ; This is a full installer. DisplayVersion is informational only.
  ; Detect an existing product by its fixed path and layout, never by release.
  StrCpy $PreviousExe ""
  StrCpy $NativeUpgrade ""
  StrCpy $LegacyTask ""
  ReadRegStr $1 HKLM "${UNKEY}" "UninstallString"
  ReadRegStr $2 HKLM "SYSTEM\CurrentControlSet\Services\SimpleVPNNetwork" "ImagePath"
  StrCmp $1 "" detect
  StrCmp $1 '"$INSTDIR\Uninstall.exe"' detect
  StrCmp $1 '"$PROGRAMFILES64\VPN Tester\Uninstall.exe"' detect unknown

  detect:
    ; An obsolete uninstall entry alone must not block a clean installation.
    IfFileExists "$INSTDIR\*.*" existing
    IfFileExists "$PROGRAMFILES64\VPN Tester\*.*" existing
    StrCmp $2 "" ok unknown

  existing:
    ; Only select a fixed Program Files directory. Never run a registry path.
    StrCmp $1 "" unknown
    StrCmp $1 '"$INSTDIR\Uninstall.exe"' checkFiles
    StrCpy $INSTDIR "$PROGRAMFILES64\VPN Tester"
  checkFiles:
    IfFileExists "$INSTDIR\Uninstall.previous.exe" interrupted
    IfFileExists "$INSTDIR\SimpleVPN.previous.exe" interrupted
    IfFileExists "$INSTDIR\agent\core.previous\*.*" interrupted
    IfFileExists "$INSTDIR\Uninstall.exe" 0 incomplete
    IfFileExists "$INSTDIR\agent\core\sing-box.exe" 0 incomplete
    IfFileExists "$INSTDIR\agent\private\*.*" 0 incomplete
    IfFileExists "$INSTDIR\agent\control\*.*" 0 incomplete
    StrCpy $PreviousExe "$INSTDIR\${APP}.exe"
    IfFileExists "$INSTDIR\VPN Tester.exe" tester
    IfFileExists "$PreviousExe" 0 incomplete
    ; A registered Rust service must point to this installation. The Rust
    ; service manager rechecks its path before stopping it.
    StrCmp $2 '"$PreviousExe" --service' native
    StrCmp $2 '$PreviousExe --service' native
    StrCmp $2 "" 0 unknown
    ; Allow a repair when the service is missing but its control file remains.
    IfFileExists "$INSTDIR\agent\control\session-v2.json" native legacy

  native:
    StrCpy $NativeUpgrade "yes"
    Goto ok

  tester:
    StrCmp $INSTDIR "$PROGRAMFILES64\VPN Tester" 0 unknown
    IfFileExists "$PreviousExe" unknown
    StrCpy $PreviousExe "$INSTDIR\VPN Tester.exe"
  legacy:
    StrCmp $2 "" 0 unknown
    IfFileExists "$INSTDIR\resources\app\package.json" 0 incomplete
    IfFileExists "$INSTDIR\agent\service.js" 0 incomplete
    IfFileExists "$INSTDIR\agent\node.exe" 0 incomplete
    StrCpy $LegacyTask "SimpleVPN - Network"
    StrCmp $INSTDIR "$PROGRAMFILES64\VPN Tester" 0 ok
    StrCpy $LegacyTask "VPN Tester - Network"
    Goto ok

  incomplete:
    MessageBox MB_ICONSTOP "Не найдены обязательные файлы или папки предыдущей установки SimpleVPN. Проверьте карантин антивируса. Файлы оставлены без изменений." /SD IDOK
    Abort
  interrupted:
    MessageBox MB_ICONSTOP "В папке SimpleVPN остались резервные файлы предыдущего обновления (.previous). Не удаляйте их вручную. Файлы оставлены без изменений." /SD IDOK
    Abort
  unknown:
    MessageBox MB_ICONSTOP "Не удалось подтвердить расположение или регистрацию предыдущей установки SimpleVPN. Файлы оставлены без изменений." /SD IDOK
    Abort
  ok:
FunctionEnd

!macro Task CMD
  ${DisableX64FSRedirection}
  nsExec::ExecToLog '"$SYSDIR\schtasks.exe" ${CMD} /TN "\$LegacyTask"'
  Pop $0
  ${EnableX64FSRedirection}
!macroend

!macro Run EXE SWITCH
  ClearErrors
  StrCpy $0 1
  ExecWait '"$INSTDIR\${EXE}" ${SWITCH}' $0
  IfErrors 0 +2
    StrCpy $0 1
!macroend

!macro RegisterScheme SCHEME
  ReadRegStr $0 HKLM "Software\Classes\${SCHEME}\shell\open\command" ""
  ${If} $0 == ""
  ${OrIf} $0 == '"$PreviousExe" -- "%1"'
    WriteRegStr HKLM "Software\Classes\${SCHEME}" "" "URL:${APP}"
    WriteRegStr HKLM "Software\Classes\${SCHEME}" "URL Protocol" ""
    WriteRegStr HKLM "Software\Classes\${SCHEME}\DefaultIcon" "" '"$INSTDIR\${SHELL_ICON}",0'
    WriteRegStr HKLM "Software\Classes\${SCHEME}\shell\open\command" "" '"$INSTDIR\${APP}.exe" -- "%1"'
  ${EndIf}
!macroend

!macro AppShortcut LINK ARGS
  ; Overwrite the managed link in place, keeping its name and launch target.
  ; Notify only the changed item (SHCNF_PATHW | SHCNF_FLUSHNOWAIT).
  StrCpy $1 0x00000002 ; SHCNE_CREATE
  IfFileExists "${LINK}" 0 +2
    StrCpy $1 0x00002000 ; SHCNE_UPDATEITEM
  ClearErrors
  CreateShortcut "${LINK}" "$INSTDIR\${APP}.exe" "${ARGS}" "$INSTDIR\${SHELL_ICON}" 0
  ${If} ${Errors}
    DetailPrint "Не удалось обновить ярлык ${LINK}."
  ${Else}
    System::Call 'shell32::SHChangeNotify(i r1, i 0x3005, w "${LINK}", p 0)'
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
  ${If} $LegacyTask != ""
    retryClose:
      System::Call 'kernel32::CreateFileW(w "$PreviousExe", i 0x40000000, i 0, p 0, i 3, i 0, p 0) p.r0'
      ${If} $0 == -1
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Закройте приложение через пункт «Закрыть окно и значок» в меню значка в трее." /SD IDCANCEL IDRETRY retryClose
        Abort
      ${EndIf}
      System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}

  ; Stage the complete replacement in Program Files before interrupting VPN.
  ; Neither the private directory nor its settings are included in the payload.
  SetOutPath "$INSTDIR"
  File "/oname=SimpleVPN.next.exe" "${BUILD}/SimpleVPN.exe"
  File "/oname=${SHELL_ICON}" "../app.ico"
  File "NOTICE.txt"
  File "${BUILD}/ThirdParty.txt"
  File "/oname=COPYING.txt" "../LICENSE"
  File "../assets/flag-icons-LICENSE"
  File "../assets/i18n-iso-countries-LICENSE"
  SetOutPath "$INSTDIR\agent"
  File "${BUILD}/sing-box-v1.13.21-source.tar.gz"
  SetOutPath "$INSTDIR\agent\core.next"
  File "${BUILD}/core/sing-box.exe"
  File "${BUILD}/core/libcronet.dll"
  File "${BUILD}/core/LICENSE"
  File "${BUILD}/core/xray.exe"
  File "${BUILD}/core/Xray-LICENSE.txt"
  File "${BUILD}/core/Xray-v26.12.22-source.tar.gz"
  SetOutPath "$INSTDIR"
  ClearErrors
  WriteUninstaller "$INSTDIR\Uninstall.next.exe"
  IfErrors failed

  ${If} $PreviousExe != ""
    ; The Rust service and UI use the same executable. Check user sessions
    ; only, without stopping the network while the close prompt is open.
    retryDesktop:
      !insertmacro Run "SimpleVPN.next.exe" "--prepare-upgrade"
      ${If} $0 != 0
        MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Не удалось подтвердить, что приложение закрыто. В меню значка в трее выберите «Закрыть окно и значок», затем нажмите «Повторить»." /SD IDCANCEL IDRETRY retryDesktop
        Delete "$INSTDIR\Uninstall.next.exe"
        Delete "$INSTDIR\SimpleVPN.next.exe"
        RMDir /r "$INSTDIR\agent\core.next"
        SetErrorLevel 1
        Abort
      ${EndIf}
  ${EndIf}

  ${If} $LegacyTask != ""
    ; Keep the old task registered until the new service has started.
    !insertmacro Task "/Change /Disable"
    StrCmp $0 0 0 failed
    !insertmacro Task "/End"
    !insertmacro Run "SimpleVPN.next.exe" "--stop-legacy"
    StrCmp $0 0 0 resumePrevious
  ${ElseIf} $NativeUpgrade == "yes"
    !insertmacro Run "SimpleVPN.exe" "--remove-service"
    StrCmp $0 0 0 failed
  ${EndIf}

  ClearErrors
  ${If} $PreviousExe != ""
    Rename "$PreviousExe" "$INSTDIR\SimpleVPN.previous.exe"
    IfErrors resumePrevious
    Rename "$INSTDIR\agent\core" "$INSTDIR\agent\core.previous"
    IfErrors restorePreviousExe
  ${EndIf}
  Rename "$INSTDIR\agent\core.next" "$INSTDIR\agent\core"
  IfErrors restorePreviousCore
  Rename "$INSTDIR\SimpleVPN.next.exe" "$INSTDIR\SimpleVPN.exe"
  IfErrors discardNewCore
  !insertmacro Run "SimpleVPN.exe" "--install-service"
  StrCmp $0 0 0 rollback
  ClearErrors
  ${If} $PreviousExe != ""
    Rename "$INSTDIR\Uninstall.exe" "$INSTDIR\Uninstall.previous.exe"
    IfErrors rollback
  ${EndIf}
  Rename "$INSTDIR\Uninstall.next.exe" "$INSTDIR\Uninstall.exe"
  IfErrors restorePreviousUninstaller
  ${If} $LegacyTask != ""
    !insertmacro Task "/Delete /F"
    StrCmp $0 0 0 discardNewUninstaller
  ${EndIf}

  Delete "$INSTDIR\Uninstall.previous.exe"
  Delete "$INSTDIR\SimpleVPN.previous.exe"
  RMDir /r "$INSTDIR\agent\core.previous"
  ${If} $LegacyTask != ""
    ; Remove only known old runtime files, never the agent directory.
    Delete "$INSTDIR\agent\node.exe"
    Delete "$INSTDIR\agent\Node-LICENSE"
    Delete "$INSTDIR\agent\task.ps1"
    Delete "$INSTDIR\agent\config.js"
    Delete "$INSTDIR\agent\channel.js"
    Delete "$INSTDIR\agent\service.js"
    Delete "$INSTDIR\agent\engine.js"
    Delete "$INSTDIR\agent\eligibility.js"
    Delete "$INSTDIR\agent\traffic.js"
    Delete "$INSTDIR\agent\monitor.js"
    Delete "$INSTDIR\agent\profiles.js"
    Delete "$INSTDIR\chrome_100_percent.pak"
    Delete "$INSTDIR\chrome_200_percent.pak"
    Delete "$INSTDIR\d3dcompiler_47.dll"
    Delete "$INSTDIR\dxcompiler.dll"
    Delete "$INSTDIR\electron_wer.dll"
    Delete "$INSTDIR\ffmpeg.dll"
    Delete "$INSTDIR\resources.pak"
    Delete "$INSTDIR\snapshot_blob.bin"
    Delete "$INSTDIR\v8_context_snapshot.bin"
    Delete "$INSTDIR\vk_swiftshader.dll"
    Delete "$INSTDIR\vulkan-1.dll"
    Delete "$INSTDIR\icudtl.dat"
    Delete "$INSTDIR\vk_swiftshader_icd.json"
    Delete "$INSTDIR\LICENSES.chromium.html"
    Delete "$INSTDIR\LICENSE"
    RMDir /r "$INSTDIR\resources\app"
    RMDir "$INSTDIR\resources"
    Delete "$INSTDIR\locales\en-US.pak"
    Delete "$INSTDIR\locales\ru.pak"
    RMDir "$INSTDIR\locales"
  ${EndIf}
  WriteRegStr HKLM "${UNKEY}" "DisplayName" "${APP}"
  WriteRegStr HKLM "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${UNKEY}" "DisplayIcon" '"$INSTDIR\${SHELL_ICON}",0'
  WriteRegStr HKLM "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  System::Call 'shell32::SHChangeNotify(i 0x00002000, i 0x3005, w "$INSTDIR\${APP}.exe", p 0)'
  !insertmacro AppShortcut "$SMPROGRAMS\${APP}.lnk" ""
  !insertmacro AppShortcut "$SMPROGRAMS\${RECOVERY_SHORTCUT}" "--recover-network"
  !insertmacro AppShortcut "$DESKTOP\${APP}.lnk" ""
  !insertmacro RegisterScheme simplevpn
  !insertmacro RegisterScheme vpntester
  ${If} $PreviousExe == "$INSTDIR\VPN Tester.exe"
    Delete "$SMPROGRAMS\VPN Tester.lnk"
    Delete "$DESKTOP\VPN Tester.lnk"
  ${EndIf}
  Goto done

  discardNewUninstaller:
    Delete "$INSTDIR\Uninstall.exe"
  restorePreviousUninstaller:
    ${If} $PreviousExe != ""
      Rename "$INSTDIR\Uninstall.previous.exe" "$INSTDIR\Uninstall.exe"
    ${EndIf}
  rollback:
    !insertmacro Run "SimpleVPN.exe" "--remove-service"
    Delete "$INSTDIR\SimpleVPN.exe"
  discardNewCore:
    RMDir /r "$INSTDIR\agent\core"
  restorePreviousCore:
    ${If} $PreviousExe != ""
      Rename "$INSTDIR\agent\core.previous" "$INSTDIR\agent\core"
    ${EndIf}
  restorePreviousExe:
    ${If} $PreviousExe != ""
      Rename "$INSTDIR\SimpleVPN.previous.exe" "$PreviousExe"
    ${EndIf}
  resumePrevious:
    ${If} $LegacyTask != ""
      !insertmacro Task "/Change /Enable"
      !insertmacro Task "/Run"
    ${ElseIf} $NativeUpgrade == "yes"
      !insertmacro Run "SimpleVPN.exe" "--install-service"
    ${EndIf}
  failed:
    Delete "$INSTDIR\Uninstall.next.exe"
    Delete "$INSTDIR\SimpleVPN.next.exe"
    RMDir /r "$INSTDIR\agent\core.next"
    ${If} $PreviousExe == ""
      ; Only clean our own fresh payload. Never remove any user settings.
      Delete "$INSTDIR\agent\control\session-v2.json"
      RMDir "$INSTDIR\agent\private"
      RMDir "$INSTDIR\agent\control"
      Delete "$INSTDIR\agent\sing-box-v1.13.21-source.tar.gz"
      RMDir "$INSTDIR\agent"
      Delete "$INSTDIR\COPYING.txt"
      Delete "$INSTDIR\${SHELL_ICON}"
      Delete "$INSTDIR\NOTICE.txt"
      Delete "$INSTDIR\ThirdParty.txt"
      Delete "$INSTDIR\flag-icons-LICENSE"
      Delete "$INSTDIR\i18n-iso-countries-LICENSE"
      SetOutPath "$TEMP"
      RMDir "$INSTDIR"
    ${EndIf}
    MessageBox MB_ICONSTOP "Не удалось заменить сетевую службу. Проверьте подключение и состояние предыдущей версии перед повторной установкой." /SD IDOK
    SetErrorLevel 1
    Abort
  done:
SectionEnd

Section "Uninstall"
  SetRegView 64
  SetShellVarContext all
  ReadRegStr $0 HKLM "${UNKEY}" "UninstallString"
  ${If} $0 != '"$INSTDIR\Uninstall.exe"'
    Abort
  ${EndIf}
  ${If} $INSTDIR != "$PROGRAMFILES64\${APP}"
  ${AndIf} $INSTDIR != "$PROGRAMFILES64\VPN Tester"
    Abort
  ${EndIf}
  !insertmacro Run "SimpleVPN.exe" "--uninstall"
  ${If} $0 == 2
    MessageBox MB_ICONSTOP "Не удалось восстановить настройки прокси Windows. Откройте SimpleVPN без прав администратора, отключите VPN и повторите удаление."
    Abort
  ${EndIf}
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Не удалось остановить службу SimpleVPNNetwork."
    Abort
  ${EndIf}
  ; Never release persistent filters during upgrades, rollback or service stop.
  ; The uninstaller must retain the recovery executable and its shortcut until
  ; the elevated, idempotent cleanup has succeeded.
  retryUnlock:
    !insertmacro Run "SimpleVPN.exe" "--unlock-network"
    ${If} $0 != 0
      MessageBox MB_RETRYCANCEL|MB_ICONSTOP "Не удалось снять блокировку сети. Служба остановлена. Файлы и настройки сохранены. В меню «Пуск» выберите «${APP} — Снять блокировку сети», подтвердите действие от имени администратора и повторите удаление. Чтобы продолжить пользоваться VPN, установите ${APP} поверх текущей версии." /SD IDCANCEL IDRETRY retryUnlock
      SetErrorLevel 1
      Abort
    ${EndIf}
  DeleteRegKey HKLM "${UNKEY}"
  ; Leave a user-customized startup command (or another installation) alone.
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${APP}"
  ${If} $0 S== '"$INSTDIR\${APP}.exe" --tray'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${APP}"
  ${EndIf}
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\RunOnce" "SimpleVPNProxyRecovery"
  ${If} $0 S== '"$INSTDIR\${APP}.exe" --proxy-watch'
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\RunOnce" "SimpleVPNProxyRecovery"
  ${EndIf}
  !insertmacro RemoveScheme simplevpn
  !insertmacro RemoveScheme vpntester
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$SMPROGRAMS\${RECOVERY_SHORTCUT}"
  Delete "$DESKTOP\${APP}.lnk"
  SetOutPath "$TEMP"
  RMDir /r "$INSTDIR"
SectionEnd
