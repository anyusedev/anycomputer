; What the Windows installer does for the `anycomputer` binary next to the app.

!include WinMessages.nsh

; AI tools keep the binary running for as long as they are open. Windows doesn't
; let a running one be replaced, but it can get another name. They go on with the
; old version until they start it again. The next installation deletes it.
!macro NSIS_HOOK_PREINSTALL
  ; First, as the person can still cancel here.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  Delete "$INSTDIR\anycomputer-old-*.exe"
  ${If} ${FileExists} "$INSTDIR\anycomputer.exe"
    System::Call 'kernel32::GetTickCount() i .R0'
    Rename "$INSTDIR\anycomputer.exe" "$INSTDIR\anycomputer-old-$R0.exe"
    ; Right away, if it isn't running.
    Delete "$INSTDIR\anycomputer-old-$R0.exe"
    ClearErrors
  ${EndIf}
!macroend

; The binary does this, as NSIS cuts off a PATH of more than 1024 characters.
!macro ChangePath action
  nsExec::ExecToLog '"$INSTDIR\anycomputer.exe" windows-path ${action}'
  Pop $R0
  ; So that new terminals have it.
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro ChangePath add
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ${If} $UpdateMode <> 1
    !insertmacro ChangePath remove
    ; A running one can't be deleted. This also finds those with another name by now.
    nsExec::Exec 'taskkill /F /IM anycomputer.exe'
    Pop $R0
    Sleep 500
  ${EndIf}
  Delete "$INSTDIR\anycomputer-old-*.exe"
!macroend
