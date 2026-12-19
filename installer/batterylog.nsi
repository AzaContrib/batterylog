; BatteryLog installer (NSIS 3.x, dual-arch: installs the native
; x86_64 or ARM64 binary). Build via installer/build.sh, which
; passes VERSION / VERSION4 / SRCEXE_X64 / SRCEXE_ARM64 / ICONFILE /
; OUTFILE defines. Compiles on Linux (makensis) and Windows alike.

Unicode true

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef VERSION4
  !define VERSION4 "${VERSION}.0"
!endif
!ifndef SRCEXE_X64
  !define SRCEXE_X64 "target\x86_64-pc-windows-gnu\release\batterylog.exe"
!endif
!ifndef SRCEXE_ARM64
  !define SRCEXE_ARM64 "target\aarch64-pc-windows-gnullvm\release\batterylog.exe"
!endif
!ifndef ICONFILE
  !define ICONFILE "assets\battery.ico"
!endif
!ifndef OUTFILE
  !define OUTFILE "dist\batterylog-setup.exe"
!endif

!define PRODUCT_NAME "BatteryLog"
!define PRODUCT_PUBLISHER "BatteryLog"

Name "${PRODUCT_NAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$PROGRAMFILES64\BatteryLog"
InstallDirRegKey HKLM "Software\BatteryLog" "InstallDir"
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

Var ChosenExe

Section "Install" SecMain
  SectionIn RO
  SetRegView 64

  ; Extract both arch builds, then pick the native one. The x86
  ; installer stub runs under WOW64 on both x64 and ARM64 Windows;
  ; PROCESSOR_ARCHITEW6432 carries the real machine arch there.
  SetOutPath "$TEMP\BatteryLogSetup"
  File "/oname=batterylog-x86_64.exe" "${SRCEXE_X64}"
  File "/oname=batterylog-aarch64.exe" "${SRCEXE_ARM64}"

  ReadEnvStr $R1 "PROCESSOR_ARCHITECTURE"
  StrCpy $ChosenExe ""
  ${If} $R1 == "ARM64"
    StrCpy $ChosenExe "$TEMP\BatteryLogSetup\batterylog-aarch64.exe"
  ${ElseIf} $R1 == "AMD64"
    StrCpy $ChosenExe "$TEMP\BatteryLogSetup\batterylog-x86_64.exe"
  ${Else}
    ReadEnvStr $R1 "PROCESSOR_ARCHITEW6432"
    ${If} $R1 == "ARM64"
      StrCpy $ChosenExe "$TEMP\BatteryLogSetup\batterylog-aarch64.exe"
    ${ElseIf} $R1 == "AMD64"
      StrCpy $ChosenExe "$TEMP\BatteryLogSetup\batterylog-x86_64.exe"
    ${Else}
      MessageBox MB_ICONSTOP "BatteryLog requires 64-bit Windows (x86_64 or ARM64).$\r$\nThis machine appears to run 32-bit Windows x86."
      Abort
    ${EndIf}
  ${EndIf}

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

  ; Install the native binary as batterylog.exe.
  SetOutPath "$INSTDIR"
  CopyFiles "$ChosenExe" "$INSTDIR\batterylog.exe"

  Delete "$TEMP\BatteryLogSetup\batterylog-x86_64.exe"
  Delete "$TEMP\BatteryLogSetup\batterylog-aarch64.exe"
  RMDir "$TEMP\BatteryLogSetup"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKLM "Software\BatteryLog" "InstallDir" "$INSTDIR"

  ; Start-menu shortcuts (all users).
  CreateDirectory "$SMPROGRAMS\BatteryLog"
  CreateShortCut "$SMPROGRAMS\BatteryLog\BatteryLog Tray.lnk" \
    "$INSTDIR\batterylog.exe" "tray" "$INSTDIR\batterylog.exe" 0
  CreateShortCut "$SMPROGRAMS\BatteryLog\BatteryLog Dashboard.lnk" \
    "$INSTDIR\batterylog.exe" "serve --open" "$INSTDIR\batterylog.exe" 0
  CreateShortCut "$SMPROGRAMS\BatteryLog\Uninstall BatteryLog.lnk" \
    "$INSTDIR\Uninstall.exe" "" "$INSTDIR\Uninstall.exe" 0

  ; Tray at every logon (per user).
  SetShellVarContext current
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
  ; %ProgramData%\BatteryLog with a sample batterylog.toml.
  ExecWait '"$INSTDIR\batterylog.exe" install' $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Registering the BatteryLog service failed (exit code $0).$\r$\n$\r$\nFiles were installed to $INSTDIR, but the service was not registered. Run '$INSTDIR\batterylog.exe install' from an elevated prompt to retry."
    Abort
  ${EndIf}
  ExecWait '"$INSTDIR\batterylog.exe" start' $0
  ${If} $0 != 0
    MessageBox MB_ICONEXCLAMATION "The BatteryLog service was registered but could not be started (exit code $0).$\r$\nStart it later with '$INSTDIR\batterylog.exe start' from an elevated prompt."
  ${EndIf}

  ; Show the tray icon right away (it also autostarts at next logon).
  Exec '"$INSTDIR\batterylog.exe" tray'
SectionEnd

Section "Uninstall"
  ${If} ${FileExists} "$INSTDIR\batterylog.exe"
    ExecWait '"$INSTDIR\batterylog.exe" stop' $0
    ExecWait '"$INSTDIR\batterylog.exe" uninstall' $0
  ${EndIf}
  ExecWait 'taskkill /F /IM batterylog.exe' $0

  Delete "$INSTDIR\batterylog.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\BatteryLog\BatteryLog Tray.lnk"
  Delete "$SMPROGRAMS\BatteryLog\BatteryLog Dashboard.lnk"
  Delete "$SMPROGRAMS\BatteryLog\Uninstall BatteryLog.lnk"
  RMDir "$SMPROGRAMS\BatteryLog"

  SetShellVarContext current
  Delete "$SMSTARTUP\BatteryLog Tray.lnk"
  SetShellVarContext all

  ; Remove uninstall entries from both registry views (older
  ; installers wrote via the WOW64 view, current ones via 64-bit).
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
