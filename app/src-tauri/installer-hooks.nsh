; What the Windows installer does for the `anycomputer` binary next to the app.

!include WinMessages.nsh

; 1 if the folder should go on the PATH.
Var AddToPath

; AI tools keep the binary running for as long as they are open. Windows doesn't
; let a running one be replaced or deleted, but it can get another name.
!macro MoveBinaryAway
  Delete "$INSTDIR\anycomputer-old-*.exe"
  ${If} ${FileExists} "$INSTDIR\anycomputer.exe"
    System::Call 'kernel32::GetTickCount() i .R0'
    Rename "$INSTDIR\anycomputer.exe" "$INSTDIR\anycomputer-old-$R0.exe"
    ; Right away, if it isn't running.
    Delete "$INSTDIR\anycomputer-old-$R0.exe"
  ${EndIf}
  ClearErrors
!macroend

; The binary does this, as NSIS cuts off a PATH of more than 1024 characters.
!macro ChangePath action
  nsExec::ExecToLog '"$INSTDIR\anycomputer.exe" windows-path ${action}'
  Pop $R0
  ; So that new terminals have it.
  SendMessage ${HWND_BROADCAST} ${WM_SETTINGCHANGE} 0 "STR:Environment" /TIMEOUT=5000
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; First, as the person can still cancel here.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ; An update leaves the PATH alone, as the person may have taken the folder off,
  ; unless it is the one that brings the binary.
  StrCpy $AddToPath 1
  ${If} $UpdateMode = 1
  ${AndIf} ${FileExists} "$INSTDIR\anycomputer.exe"
    StrCpy $AddToPath 0
  ${EndIf}
  ; AI tools go on with the old version until they start it again. The next
  ; installation deletes it.
  !insertmacro MoveBinaryAway
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ${If} $AddToPath = 1
    !insertmacro ChangePath add
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ${If} $UpdateMode <> 1
    !insertmacro ChangePath remove
  ${EndIf}
  ; Before stopping it, or an AI tool could start it again in between.
  !insertmacro MoveBinaryAway
  ${If} $UpdateMode <> 1
    ; Only those in this folder: the extension for Claude Desktop has the same name.
    ; The folder is in a variable, as its name may have quotes in it. Get-Process
    ; can't tell where a 64-bit program is, as this uninstaller is a 32-bit one.
    System::Call 'kernel32::SetEnvironmentVariable(t "ANYCOMPUTER_FOLDER", t "$INSTDIR")'
    nsExec::Exec `powershell -NoProfile -NonInteractive -Command "Get-CimInstance Win32_Process | Where-Object { $$_.Name -like 'anycomputer*' -and $$_.ExecutablePath -and (Split-Path $$_.ExecutablePath) -eq $$env:ANYCOMPUTER_FOLDER } | ForEach-Object { Stop-Process -Force -Id $$_.ProcessId }"`
    Pop $R0
    Sleep 500
    Delete "$INSTDIR\anycomputer-old-*.exe"
  ${EndIf}
!macroend
