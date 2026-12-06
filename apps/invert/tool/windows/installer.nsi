; Pakon Invert for Windows: a per-user install (no administrator rights) to %LOCALAPPDATA%\Programs\Pakon Invert,
; with Start menu and desktop shortcuts and an entry in Settings > Apps. Built by build.sh:
;   makensis -DVERSION=0.1.0 -DSTAGE=<folder holding "Pakon Invert\" and app_icon.ico> -DOUTFILE=<setup.exe> installer.nsi
;
; In-place updates (WinSparkle, windows/runner/updater.cpp) run it as
;   Pakon-Invert-Setup.exe /S /UPDATE
; silent, it waits for the running Pakon Invert.exe to quit (WinSparkle asks it to right after starting the
; installer), installs, and starts the new one: as open-pakon's installer.
Unicode true
SetCompressor /SOLID lzma
!include "MUI2.nsh"
!include "FileFunc.nsh"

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

Var Update

; /UPDATE: wait (at most 2 minutes: the app saves its session as it quits) until the old .exe can be
; replaced, i.e. it has quit
Function .onInit
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/UPDATE" $1
  IfErrors init_done
  StrCpy $Update 1
  StrCpy $2 0
  wait_quit:
    IfFileExists "$INSTDIR\${APP}.exe" 0 init_done
    ClearErrors
    FileOpen $3 "$INSTDIR\${APP}.exe" a
    IfErrors 0 quit_done
    IntOp $2 $2 + 1
    IntCmp $2 240 init_done
    Sleep 500
    Goto wait_quit
  quit_done:
    FileClose $3
  init_done:
FunctionEnd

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
  WriteRegStr HKCU "${UNINST_KEY}" "URLInfoAbout" "https://github.com/jorshhh/open-pakon-invert"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1

  ; an in-place update: back to the app (the Finish page's Run otherwise), started by Explorer as from the
  ; Start menu, not with this installer's environment, inherited from the old app
  StrCmp $Update 1 0 +2
    Exec '"$WINDIR\explorer.exe" "$INSTDIR\${APP}.exe"'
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
