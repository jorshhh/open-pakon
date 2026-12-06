; Pakon Invert for Windows: a per-user install (no administrator rights) to %LOCALAPPDATA%\Programs\Pakon Invert,
; with Start menu and desktop shortcuts and an entry in Settings > Apps. Built by build.sh:
;   makensis -DVERSION=0.1.0 -DSTAGE=<folder holding "Pakon Invert\" and app_icon.ico> -DOUTFILE=<setup.exe> installer.nsi
Unicode true
SetCompressor /SOLID lzma
!include "MUI2.nsh"

!define APP "Pakon Invert"
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\PakonInvert"

Name "${APP}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP}"
InstallDirRegKey HKCU "Software\PakonInvert" "InstallDir"
RequestExecutionLevel user
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP} installer"

!define MUI_ICON "${STAGE}\app_icon.ico"
!define MUI_UNICON "${STAGE}\app_icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP}.exe"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "${APP}"
  ; an update replaces the app; sessions are in each roll's folder, the work folder in %LOCALAPPDATA%\pakon-invert
  RMDir /r "$INSTDIR\data"
  ; this app was "Pakon Film" before it moved into open-pakon: take that install away (silently, with its own
  ; uninstaller: shortcuts, Settings > Apps entry, work folder); sessions are in each roll's folder and stay
  StrCpy $0 "$LOCALAPPDATA\Programs\Pakon Film"
  IfFileExists "$0\Uninstall.exe" 0 +4
    ExecWait '"$0\Uninstall.exe" /S _?=$0'
    Delete "$0\Uninstall.exe"
    RMDir "$0"
  SetOutPath "$INSTDIR"
  File /r "${STAGE}\${APP}\*"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${APP}.exe"
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\${APP}.exe"

  WriteRegStr HKCU "Software\PakonInvert" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\${APP}.exe"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "Pakon"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
SectionEnd

Section "Uninstall"
  ; the app and its work folder (the decoded roll, several GB); the rolls and their sessions stay
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  RMDir /r "$INSTDIR"
  RMDir /r "$LOCALAPPDATA\pakon-invert"
  DeleteRegKey HKCU "${UNINST_KEY}"
  DeleteRegKey HKCU "Software\PakonInvert"
SectionEnd
