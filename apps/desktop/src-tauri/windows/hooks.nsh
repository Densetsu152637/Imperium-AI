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

; Makes room for a new $INSTDIR\<name>.exe: deletes the old file, else renames it aside.
!macro ImperiumFreeBinary name
  Delete "$INSTDIR\${name}.exe.stale"
  ${If} ${FileExists} "$INSTDIR\${name}.exe"
    Delete "$INSTDIR\${name}.exe"
    ${If} ${FileExists} "$INSTDIR\${name}.exe"
      Rename "$INSTDIR\${name}.exe" "$INSTDIR\${name}.exe.stale"
      Delete /REBOOTOK "$INSTDIR\${name}.exe.stale"
      DetailPrint "${name}.exe is in use; replaced it and left the running copy to exit. Reconnect MCP clients after the update."
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec 'taskkill /F /T /IM imperium-core.exe'
  nsExec::Exec 'taskkill /F /T /IM imperium-script.exe'
  nsExec::Exec 'taskkill /F /T /IM imperiumd.exe'
  !insertmacro ImperiumFreeBinary "imperium-core"
  !insertmacro ImperiumFreeBinary "imperium"
  !insertmacro ImperiumFreeBinary "imperium-script"
  ; Only over an existing Imperium install, so a folder shared with other things is left alone.
  ${If} ${FileExists} "$INSTDIR\imperium-desktop.exe"
    RMDir /r "$INSTDIR\mods"
    RMDir /r "$INSTDIR\pets"
    RMDir /r "$INSTDIR\policy"
    Delete "$INSTDIR\imperiumd.exe"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'taskkill /F /T /IM imperium-script.exe'
  nsExec::Exec 'taskkill /F /T /IM imperium-core.exe'
  nsExec::Exec 'taskkill /F /T /IM imperiumd.exe'
!macroend
