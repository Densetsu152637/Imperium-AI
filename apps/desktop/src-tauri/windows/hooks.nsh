; NSIS installer hooks. The app starts the bundled imperium-core and leaves it running, so stop it
; before files are replaced or removed; the app starts the new one on its next launch. Installs
; from before the rename ran it as imperiumd.exe, so stop that too.
;
; An update installs over the old version, which would leave behind whatever the old version
; shipped and the new one does not (a removed mod, a mod's old build files, the renamed daemon).
; So the bundled folders are replaced whole and the old daemon binary is removed. The user's
; settings (%APPDATA%\Imperium\config) and data ($INSTDIR\data) are not touched.
;
; Every shipped binary (the sidecars in tauri.conf's externalBin: imperium-core, imperium,
; imperium-script) must be replaced. A process the app does not own can hold one open: an MCP
; client runs `imperium mcp-serve` from this folder. Windows will not overwrite a running
; executable but lets it be renamed, so a binary that cannot be deleted is renamed aside
; (<name>.exe.stale) and the installer writes the new file under the old name. The running
; process keeps the stale copy until it exits, so MCP clients must reconnect after an update;
; the stale copies are deleted at the next install (or on reboot). scripts/ci/check-nsis-hooks.sh
; fails CI when a shipped binary is missing from this list.

; Makes room for a new $INSTDIR\<name>.exe: deletes the old file, else renames it aside under the
; first free name <name>.exe.stale, .stale1, ... (an earlier one may still be held by a client).
; Aborts the install when the old file can be neither deleted nor renamed, so an update never
; completes with the old binary in place.
!macro ImperiumFreeBinary name
  Push $R0
  Push $R1
  StrCpy $R1 0
  Delete "$INSTDIR\${name}.exe"
  ${If} ${FileExists} "$INSTDIR\${name}.exe"
    StrCpy $R0 ""
    ${Do}
      Delete "$INSTDIR\${name}.exe.stale$R0"
      ClearErrors
      Rename "$INSTDIR\${name}.exe" "$INSTDIR\${name}.exe.stale$R0"
      ${IfNot} ${Errors}
        ${Break}
      ${EndIf}
      IntOp $R1 $R1 + 1
      ${If} $R1 > 20
        MessageBox MB_OK|MB_ICONSTOP "${name}.exe is in use and cannot be replaced. Close programs running it (MCP clients, terminals) and run the update again." /SD IDOK
        Abort "${name}.exe could not be replaced"
      ${EndIf}
      StrCpy $R0 $R1
    ${Loop}
    Delete /REBOOTOK "$INSTDIR\${name}.exe.stale$R0"
    DetailPrint "${name}.exe was in use; renamed the running copy aside."
  ${EndIf}
  Pop $R1
  Pop $R0
!macroend

; Verifies the install wrote a new $INSTDIR\<name>.exe (the old one was removed or renamed away
; before the files were copied, so a file here is the new build) and warns when a running
; process still holds a renamed copy of the old one.
!macro ImperiumVerifyBinary name
  ${IfNot} ${FileExists} "$INSTDIR\${name}.exe"
    MessageBox MB_OK|MB_ICONSTOP "The update did not install ${name}.exe." /SD IDOK
    SetErrors
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\${name}.exe.stale*"
    MessageBox MB_OK|MB_ICONEXCLAMATION "${name}.exe was running during the update. The new version is installed, but programs still running the old one (such as MCP clients) must be restarted or reconnected." /SD IDOK
  ${EndIf}
!macroend

; Removes renamed-aside copies left by earlier updates (those still running stay for a reboot).
!macro ImperiumDeleteStale
  Delete /REBOOTOK "$INSTDIR\*.exe.stale*"
!macroend

!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec 'taskkill /F /T /IM imperium-core.exe'
  nsExec::Exec 'taskkill /F /T /IM imperium-script.exe'
  nsExec::Exec 'taskkill /F /T /IM imperiumd.exe'
  !insertmacro ImperiumFreeBinary "imperium-core"
  !insertmacro ImperiumFreeBinary "imperium"
  !insertmacro ImperiumFreeBinary "imperium-script"
  !insertmacro ImperiumDeleteStale
  ; Only over an existing Imperium install, so a folder shared with other things is left alone.
  ${If} ${FileExists} "$INSTDIR\imperium-desktop.exe"
    RMDir /r "$INSTDIR\mods"
    RMDir /r "$INSTDIR\pets"
    RMDir /r "$INSTDIR\policy"
    Delete "$INSTDIR\imperiumd.exe"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro ImperiumVerifyBinary "imperium-core"
  !insertmacro ImperiumVerifyBinary "imperium"
  !insertmacro ImperiumVerifyBinary "imperium-script"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro ImperiumDeleteStale
  nsExec::Exec 'taskkill /F /T /IM imperium-script.exe'
  nsExec::Exec 'taskkill /F /T /IM imperium-core.exe'
  nsExec::Exec 'taskkill /F /T /IM imperiumd.exe'
!macroend
