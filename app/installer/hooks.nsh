; Additions to the NSIS template of the Tauri bundler, checked with @tauri-apps/cli 2.13.1.
;
; The template copies and deletes bin\barwren.exe. Two things need more care:
; * barwren.exe can be running, as an MCP server or around a job of the user. It is never ended.
;   Windows does not let anyone replace or delete a running program, but it can be renamed.
; * Only barwren.exe itself changes the PATH. An NSIS string is limited, so NSIS would cut a
;   long PATH.

Var BarWrenSearch
Var BarWrenName
Var BarWrenNumber
Var BarWrenResult

!define BARWREN_BIN "$INSTDIR\bin"

; Moves the running program ${file} to a free name that starts with ${prefix}. Sets the error flag
; when it is still in its place.
!macro BARWREN_MOVE_ASIDE file prefix
  StrCpy $BarWrenNumber 1
  ${While} ${FileExists} "${prefix}$BarWrenNumber.exe"
    IntOp $BarWrenNumber $BarWrenNumber + 1
  ${EndWhile}
  ClearErrors
  Rename "${file}" "${prefix}$BarWrenNumber.exe"
  ${If} ${FileExists} "${file}"
    ; On another drive, Rename makes a copy and leaves the running program.
    Delete "${prefix}$BarWrenNumber.exe"
    SetErrors
  ${EndIf}
!macroend

; Runs `barwren setup path` without a window and puts its output in the details.
!macro BARWREN_SETUP_PATH arguments problem
  nsExec::ExecToLog /TIMEOUT=30000 '"${BARWREN_BIN}\barwren.exe" setup path${arguments}'
  Pop $BarWrenResult
  ${If} $BarWrenResult != "0"
    DetailPrint "barwren setup path${arguments}: $BarWrenResult"
    MessageBox MB_OK|MB_ICONEXCLAMATION "${problem}" /SD IDOK
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Left by earlier updates. The ones that still run stay.
  Delete "${BARWREN_BIN}\barwren.old-*.exe"
  Delete "$TEMP\barwren.old-*.exe"

  ${If} ${FileExists} "${BARWREN_BIN}\barwren.exe"
    ; A running program cannot be opened for writing.
    ClearErrors
    FileOpen $BarWrenResult "${BARWREN_BIN}\barwren.exe" a
    ${If} ${Errors}
      !insertmacro BARWREN_MOVE_ASIDE "${BARWREN_BIN}\barwren.exe" "${BARWREN_BIN}\barwren.old-"
      ${IfNot} ${Errors}
        ; The user can still cancel. Then the old version must be complete.
        CopyFiles /SILENT "${BARWREN_BIN}\barwren.old-$BarWrenNumber.exe" "${BARWREN_BIN}\barwren.exe"
      ${EndIf}
    ${Else}
      FileClose $BarWrenResult
    ${EndIf}
    ClearErrors
  ${EndIf}
!macroend

; Also after an update: the uninstaller of the old version may have removed the entry.
!macro NSIS_HOOK_POSTINSTALL
  !insertmacro BARWREN_SETUP_PATH "" "BarWren is installed, but its folder could not be added to your PATH. Terminals and coding agents will not find the command barwren.$\n$\nAdd this folder to your user PATH yourself:$\n${BARWREN_BIN}"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; The template does this right after the hook. Here it comes first, because the user can cancel,
  ; and then the PATH must stay as it is.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  ${If} $UpdateMode <> 1
  ${AndIf} ${FileExists} "${BARWREN_BIN}\barwren.exe"
    !insertmacro BARWREN_SETUP_PATH " --remove" "The folder of BarWren could not be removed from your PATH.$\n$\nRemove this entry from your user PATH yourself:$\n${BARWREN_BIN}"
  ${EndIf}
!macroend

; The template has deleted all it could, and the autostart entry (Run, value ${PRODUCTNAME}).
!macro NSIS_HOOK_POSTUNINSTALL
  ; What is left still runs. In the temporary folder it does not keep the program folder alive, and
  ; Windows or the next installation deletes it there.
  Delete "$TEMP\barwren.old-*.exe"
  FindFirst $BarWrenSearch $BarWrenName "${BARWREN_BIN}\barwren*.exe"
  ${While} $BarWrenName != ""
    ClearErrors
    Delete "${BARWREN_BIN}\$BarWrenName"
    ${If} ${Errors}
      !insertmacro BARWREN_MOVE_ASIDE "${BARWREN_BIN}\$BarWrenName" "$TEMP\barwren.old-"
      ${If} ${Errors}
        DetailPrint "Still running, delete it later: ${BARWREN_BIN}\$BarWrenName"
      ${EndIf}
    ${EndIf}
    ClearErrors
    FindNext $BarWrenSearch $BarWrenName
  ${EndWhile}
  FindClose $BarWrenSearch
  RMDir "${BARWREN_BIN}"
  RMDir "$INSTDIR"

  ${If} $UpdateMode <> 1
    ; The app writes this key, so that notifications show its name and icon.
    DeleteRegKey HKCU "Software\Classes\AppUserModelId\${BUNDLEID}"
    ; Windows keeps here whether the user has switched the autostart entry off.
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
  ${EndIf}
  ClearErrors
!macroend
