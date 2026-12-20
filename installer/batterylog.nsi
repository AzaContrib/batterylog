; BatteryLog installer (NSIS 3.x, dual-arch: installs the native
; x86_64 or ARM64 binary). Build via installer/build.sh, which
; passes VERSION / VERSION4 / SRCEXE_X64 / SRCEXE_ARM64 / ICONFILE /
; OUTFILE defines. Compiles on Linux (makensis) and Windows alike.

Unicode true

!ifndef VERSION
  !define VERSION "0.2.0"
!endif
!ifndef VERSION4
  !define VERSION4 "${VERSION}.0"
!endif
!ifndef SRCEXE_X64
  !define SRCEXE_X64 "target\x86_64-pc-windows-msvc\release\batterylog.exe"
!endif
!ifndef SRCEXE_ARM64
  !define SRCEXE_ARM64 "target\aarch64-pc-windows-msvc\release\batterylog.exe"
!endif
!ifndef ICONFILE
  !define ICONFILE "assets\battery.ico"
!endif
!ifndef OUTFILE
  !define OUTFILE "dist\batterylog-setup.exe"
!endif

!define PRODUCT_NAME "BatteryLog"
!define PRODUCT_PUBLISHER "BatteryLog"
!define WEBVIEW2_GUID "{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
!define WEBVIEW2_URL "https://developer.microsoft.com/microsoft-edge/webview2/consumer/"

Name "${PRODUCT_NAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\BatteryLog"
RequestExecutionLevel admin
SetCompressor /SOLID lzma

Icon "${ICONFILE}"
VIProductVersion "${VERSION4}"
VIAddVersionKey "ProductName" "${PRODUCT_NAME}"
VIAddVersionKey "FileDescription" "${PRODUCT_NAME} installer"
VIAddVersionKey "CompanyName" "${PRODUCT_PUBLISHER}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "MIT"

!ifndef PLUGINDIR
  !define PLUGINDIR "installer/plugins/x86-unicode"
!endif
!addplugindir /x86-unicode "${PLUGINDIR}"

!include "MUI2.nsh"
!include "LogicLib.nsh"

!define MUI_ICON "${ICONFILE}"
!define MUI_UNICON "${ICONFILE}"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Var ChosenArch
Var ChosenExe

Function .onInit
  ; Pick the native architecture. A 32-bit NSIS stub runs under WOW64
  ; on both x64 and ARM64 Windows; PROCESSOR_ARCHITEW6432 carries the
  ; real machine arch there, and PROCESSOR_ARCHITECTURE is the fallback
  ; for a 64-bit stub or non-WOW64 environments.
  ReadEnvStr $R1 "PROCESSOR_ARCHITEW6432"
  ${If} $R1 == ""
    ReadEnvStr $R1 "PROCESSOR_ARCHITECTURE"
  ${EndIf}
  ${If} $R1 == "ARM64"
    StrCpy $ChosenArch "arm64"
  ${ElseIf} $R1 == "AMD64"
    StrCpy $ChosenArch "x86_64"
  ${Else}
    ${If} ${Silent}
      SetErrorLevel 1
      Abort
    ${Else}
      MessageBox MB_ICONSTOP "BatteryLog requires 64-bit Windows (x86_64 or ARM64).$\r$\nThis machine appears to run 32-bit Windows x86."
      Abort
    ${EndIf}
  ${EndIf}

  ; Upgrades reuse the previous InstallDir. Read both the current 64-bit
  ; view and the legacy/default 32-bit view that older installers used.
  ; An explicit /D= choice changes $INSTDIR before .onInit and is left
  ; untouched unless it happens to equal the default path.
  SetRegView 64
  ReadRegStr $0 HKLM "Software\BatteryLog" "InstallDir"
  SetRegView 32
  ReadRegStr $1 HKLM "Software\BatteryLog" "InstallDir"
  SetRegView 64
  ${If} $0 == ""
    StrCpy $0 $1
  ${EndIf}
  ${If} $0 != ""
  ${AndIf} $INSTDIR == "$PROGRAMFILES64\BatteryLog"
    StrCpy $INSTDIR $0
  ${EndIf}
FunctionEnd

; Sets $R9 to "1" when an Evergreen WebView2 Runtime is registered, or
; "0" when absent. Per Microsoft's detection docs, inspect pv under the
; per-machine key (WOW6432Node on 64-bit Windows) and the per-user HKCU
; key; missing, empty or 0.0.0.0 means the runtime is not installed.
Function IsWebView2Installed
  SetRegView 64
  ReadRegStr $R9 HKLM "SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_GUID}" "pv"
  ${If} $R9 == ""
  ${OrIf} $R9 == "0.0.0.0"
    ReadRegStr $R9 HKCU "Software\Microsoft\EdgeUpdate\Clients\${WEBVIEW2_GUID}" "pv"
  ${EndIf}
  ${If} $R9 == ""
  ${OrIf} $R9 == "0.0.0.0"
    StrCpy $R9 "0"
  ${Else}
    StrCpy $R9 "1"
  ${EndIf}
FunctionEnd

Section "Install" SecMain
  SectionIn RO
  SetRegView 64

  ; NSIS owns and cleans this private temporary directory on exit.
  InitPluginsDir
  ${If} $ChosenArch == "arm64"
    SetOutPath "$PLUGINSDIR\arm64"
    File "/oname=batterylog.exe" "${SRCEXE_ARM64}"
  ${Else}
    SetOutPath "$PLUGINSDIR\x86_64"
    File "/oname=batterylog.exe" "${SRCEXE_X64}"
  ${EndIf}
  StrCpy $ChosenExe "$PLUGINSDIR\$ChosenArch\batterylog.exe"
  SetOutPath "$INSTDIR"

  ; Stop + unregister any previous install before replacing files.
  ; Done via the temp native copy: the registered service may point
  ; at an old path (e.g. an earlier manual install), not $INSTDIR.
  ; (Addresses upgrades failing with ERROR_SERVICE_EXISTS /
  ;  ERROR_SERVICE_MARKED_FOR_DELETE when re-creating the service.)
  ExecWait '"$ChosenExe" stop' $0
  ExecWait '"$ChosenExe" uninstall' $0
  ; The service is stopped; this ends any tray/foreground instances,
  ; which would otherwise lock the exe in place.
  ExecWait 'taskkill /F /IM batterylog.exe' $0
  Sleep 700
  ; Wait until the old service object is actually gone (a service
  ; marked for deletion keeps its name taken until fully removed).
  StrCpy $R0 0
  ${While} $R0 < 20
    ExecWait '"$ChosenExe" status' $1
    ${If} $1 != 0
      ${Break}
    ${EndIf}
    Sleep 500
    IntOp $R0 $R0 + 1
  ${EndWhile}

  ; Install the native binary as batterylog.exe. CopyFiles's second
  ; argument is a directory, and the source is already named
  ; batterylog.exe, so the result is $INSTDIR\batterylog.exe.
  CreateDirectory "$INSTDIR"
  ClearErrors
  CopyFiles /SILENT "$ChosenExe" "$INSTDIR"
  ${If} ${Errors}
    ${If} ${Silent}
      DetailPrint "Copying batterylog.exe to $INSTDIR failed. Close any running BatteryLog window and rerun setup."
      SetErrorLevel 1
      Abort
    ${Else}
      MessageBox MB_ICONSTOP "Copying batterylog.exe to $INSTDIR failed.$\r$\n$\r$\nClose any running BatteryLog tray or dashboard window and rerun setup."
      Abort
    ${EndIf}
  ${EndIf}
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Drop stale registry data from the 32-bit view used by older
  ; installers, then write the current entries in the 64-bit view.
  SetRegView 32
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog"
  DeleteRegKey HKLM "Software\BatteryLog"
  SetRegView 64
  WriteRegStr HKLM "Software\BatteryLog" "InstallDir" "$INSTDIR"

  ; Keep the same per-user shortcuts on upgrades, cleaning up older
  ; shortcut layouts so no stale or duplicate links remain.
  SetShellVarContext current
  Delete "$SMPROGRAMS\BatteryLog.lnk"
  Delete "$SMPROGRAMS\BatteryLog Tray.lnk"
  Delete "$SMPROGRAMS\BatteryLog Dashboard.lnk"
  Delete "$SMPROGRAMS\Uninstall BatteryLog.lnk"
  Delete "$SMPROGRAMS\BatteryLog\BatteryLog.lnk"
  Delete "$SMSTARTUP\BatteryLog.lnk"

  CreateDirectory "$SMPROGRAMS\BatteryLog"
  CreateShortCut "$SMPROGRAMS\BatteryLog\BatteryLog Tray.lnk" \
    "$INSTDIR\batterylog.exe" "tray" "$INSTDIR\batterylog.exe" 0
  CreateShortCut "$SMPROGRAMS\BatteryLog\BatteryLog Dashboard.lnk" \
    "$INSTDIR\batterylog.exe" "panel" "$INSTDIR\batterylog.exe" 0
  CreateShortCut "$SMPROGRAMS\BatteryLog\Uninstall BatteryLog.lnk" \
    "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0

  ; Tray at every logon (per user).
  CreateDirectory "$SMSTARTUP"
  CreateShortCut "$SMSTARTUP\BatteryLog Tray.lnk" \
    "$INSTDIR\batterylog.exe" "tray" "$INSTDIR\batterylog.exe" 0
  SetShellVarContext all

  ; Uninstall registry entry (Apps & features).
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "DisplayName" "${PRODUCT_NAME} ${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "Publisher" "${PRODUCT_PUBLISHER}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "DisplayIcon" "$INSTDIR\batterylog.exe,0"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog" \
    "NoRepair" 1

  ; Register + start the service. `install` also creates
  ; %ProgramData%\BatteryLog with a sample batterylog.toml only if no
  ; config exists yet, so existing config and logs are preserved.
  ExecWait '"$INSTDIR\batterylog.exe" install' $0
  ${If} $0 != 0
    ${If} ${Silent}
      DetailPrint "Registering the BatteryLog service failed (exit code $0). Files were installed to $INSTDIR, but the service was not registered. Run '$INSTDIR\batterylog.exe install' from an elevated prompt to retry."
      SetErrorLevel 1
      Abort
    ${Else}
      MessageBox MB_ICONSTOP "Registering the BatteryLog service failed (exit code $0).$\r$\n$\r$\nFiles were installed to $INSTDIR, but the service was not registered. Run '$INSTDIR\batterylog.exe install' from an elevated prompt to retry."
      Abort
    ${EndIf}
  ${EndIf}
  ExecWait '"$INSTDIR\batterylog.exe" start' $0
  ${If} $0 != 0
    ${If} ${Silent}
      DetailPrint "The BatteryLog service was registered but could not be started (exit code $0). Start it later with '$INSTDIR\batterylog.exe start' from an elevated prompt."
      SetErrorLevel 1
    ${Else}
      MessageBox MB_ICONEXCLAMATION "The BatteryLog service was registered but could not be started (exit code $0).$\r$\nStart it later with '$INSTDIR\batterylog.exe start' from an elevated prompt."
    ${EndIf}
  ${EndIf}

  ; The desktop dashboard needs the Evergreen WebView2 Runtime; the
  ; service and tray work without it. Offer only Microsoft's official
  ; download page, and only after an explicit Yes click. Silent setup
  ; never shows a blocking dialog.
  Call IsWebView2Installed
  ${If} $R9 != "1"
    ${If} ${Silent}
      DetailPrint "WebView2 Runtime was not found. The dashboard needs it (${WEBVIEW2_URL}); service and tray still work."
    ${Else}
      MessageBox MB_ICONINFORMATION|MB_YESNO "BatteryLog's desktop dashboard needs Microsoft Edge WebView2 Runtime, which is not installed.$\r$\n$\r$\nThe logging service and tray still work, and `batterylog.exe serve --open` opens the dashboard in your browser.$\r$\n$\r$\nOpen Microsoft's official WebView2 download page now?$\r$\n${WEBVIEW2_URL}" IDNO NoWebView2Prompt
      ExecShell "open" "${WEBVIEW2_URL}"
      NoWebView2Prompt:
    ${EndIf}
  ${EndIf}

  ; Relaunch the tray for the logged-in user after install/upgrade.
  ; This installer is elevated, so ask Explorer's shell to start the
  ; tray at normal privilege. This fixes the tray disappearing after
  ; an in-place update (and also restores it after a manual setup run).
  SetOutPath "$INSTDIR"
  ShellExecAsUser::ShellExecAsUser "open" "$INSTDIR\batterylog.exe" "tray" ""
SectionEnd

Section "Uninstall"
  ${If} ${FileExists} "$INSTDIR\batterylog.exe"
    ExecWait '"$INSTDIR\batterylog.exe" stop' $0
    ExecWait '"$INSTDIR\batterylog.exe" uninstall' $0
  ${EndIf}
  ExecWait 'taskkill /F /IM batterylog.exe' $0
  Sleep 500

  Delete "$INSTDIR\batterylog.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  SetShellVarContext current
  Delete "$SMPROGRAMS\BatteryLog.lnk"
  Delete "$SMPROGRAMS\BatteryLog Tray.lnk"
  Delete "$SMPROGRAMS\BatteryLog Dashboard.lnk"
  Delete "$SMPROGRAMS\Uninstall BatteryLog.lnk"
  Delete "$SMPROGRAMS\BatteryLog\BatteryLog.lnk"
  Delete "$SMPROGRAMS\BatteryLog\BatteryLog Tray.lnk"
  Delete "$SMPROGRAMS\BatteryLog\BatteryLog Dashboard.lnk"
  Delete "$SMPROGRAMS\BatteryLog\Uninstall BatteryLog.lnk"
  RMDir "$SMPROGRAMS\BatteryLog"

  Delete "$SMSTARTUP\BatteryLog Tray.lnk"
  Delete "$SMSTARTUP\BatteryLog.lnk"
  SetShellVarContext all

  ; Remove uninstall entries from both registry views (older
  ; installers wrote via the WOW64 view, current ones via 64-bit).
  SetRegView 32
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog"
  DeleteRegKey HKLM "Software\BatteryLog"
  SetRegView 64
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\BatteryLog"
  DeleteRegKey HKLM "Software\BatteryLog"

  ${If} ${Silent}
  ${Else}
    MessageBox MB_ICONINFORMATION "BatteryLog was removed.$\r$\n$\r$\nYour battery logs and config were kept in %ProgramData%\BatteryLog - delete that folder manually if you want them gone too."
  ${EndIf}
SectionEnd
