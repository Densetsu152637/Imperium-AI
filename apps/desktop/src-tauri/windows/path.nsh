; Puts the install folder, which holds imperium.exe, on the user's PATH once, and takes off only
; what the installer added. Included by hooks.nsh.
;
; The registry is edited by PowerShell, not by NSIS: an NSIS string holds about 1024 characters and
; a user PATH is often longer, so reading it into one would lose part of it. The value is read
; unexpanded and written back with its own type; entries already there keep their order. Anything
; unexpected (another value type, a folder with a ";") leaves the PATH as it was. The entry that was
; added is recorded under HKCU\Software, so uninstall never removes an entry the user put there.
; scripts/ci/test-installer-path.ps1 tests this against a built installer.

!define IMPERIUM_PATH_KEY "Software\io.github.densetsu152637.imperium"

!macro ImperiumPathLine line
  FileWrite $R0 `${line}$\r$\n`
!macroend

; The start of both scripts: $$o is the recorded entry, $$v the raw PATH, $$t its type and $$e its
; entries.
!macro ImperiumPathHead
  !insertmacro ImperiumPathLine `$$ErrorActionPreference = 'Stop'`
  !insertmacro ImperiumPathLine `$$hkcu = [Microsoft.Win32.Registry]::CurrentUser`
  !insertmacro ImperiumPathLine `$$k = $$hkcu.CreateSubKey('Environment')`
  !insertmacro ImperiumPathLine `$$m = $$hkcu.CreateSubKey('${IMPERIUM_PATH_KEY}\Installer')`
  !insertmacro ImperiumPathLine `$$o = $$m.GetValue('PathEntry')`
  !insertmacro ImperiumPathLine `$$t = 'ExpandString'`
  !insertmacro ImperiumPathLine `$$v = ''`
  !insertmacro ImperiumPathLine `if ($$k.GetValueNames() -contains 'Path') {`
  !insertmacro ImperiumPathLine `  $$t = $$k.GetValueKind('Path')`
  !insertmacro ImperiumPathLine `  if ("$$t" -notin 'String', 'ExpandString') { exit 3 }`
  !insertmacro ImperiumPathLine `  $$v = $$k.GetValue('Path', '', 'DoNotExpandEnvironmentNames')`
  !insertmacro ImperiumPathLine `}`
  !insertmacro ImperiumPathLine `$$e = [Collections.ArrayList]@($$v -split ';')`
!macroend

!macro ImperiumPathAddScript
  !insertmacro ImperiumPathHead
  !insertmacro ImperiumPathLine `$$d = $$env:IMPERIUM_PATH_DIR`
  !insertmacro ImperiumPathLine `if (-not $$d -or $$d.Contains(';')) { exit 2 }`
  ; Installed into another folder before: the entry for the old one goes.
  !insertmacro ImperiumPathLine `if ($$o -and $$o -ne $$d -and $$e.Contains($$o)) {`
  !insertmacro ImperiumPathLine `  $$e.Remove($$o)`
  !insertmacro ImperiumPathLine `  $$v = $$e -join ';'`
  !insertmacro ImperiumPathLine `  $$k.SetValue('Path', $$v, $$t)`
  !insertmacro ImperiumPathLine `}`
  !insertmacro ImperiumPathLine `$$have = $$e | ForEach-Object {`
  !insertmacro ImperiumPathLine `  [Environment]::ExpandEnvironmentVariables($$_).TrimEnd('\') }`
  !insertmacro ImperiumPathLine `if ($$have -contains $$d.TrimEnd('\')) { exit 0 }`
  ; A PATH ending in ";" keeps ending in it, so removing the entry gives back the same text.
  !insertmacro ImperiumPathLine `if (-not $$v) { $$n = $$d }`
  !insertmacro ImperiumPathLine `elseif ($$v.EndsWith(';')) { $$n = "$$v$$d;" }`
  !insertmacro ImperiumPathLine `else { $$n = "$$v;$$d" }`
  !insertmacro ImperiumPathLine `$$m.SetValue('PathEntry', $$d)`
  !insertmacro ImperiumPathLine `$$k.SetValue('Path', $$n, $$t)`
!macroend

!macro ImperiumPathRemoveScript
  !insertmacro ImperiumPathHead
  !insertmacro ImperiumPathLine `if ($$o -and $$e.Contains($$o)) {`
  !insertmacro ImperiumPathLine `  $$e.Remove($$o)`
  !insertmacro ImperiumPathLine `  $$n = $$e -join ';'`
  !insertmacro ImperiumPathLine `  if ($$n) { $$k.SetValue('Path', $$n, $$t) } else { $$k.DeleteValue('Path') }`
  !insertmacro ImperiumPathLine `}`
  !insertmacro ImperiumPathLine `$$m.Close()`
  !insertmacro ImperiumPathLine `$$hkcu.DeleteSubKeyTree('${IMPERIUM_PATH_KEY}\Installer')`
!macroend

; Writes the script for `action` (Add or Remove), runs it and tells running programs that the
; environment changed. A failure is reported and does not stop the install or uninstall.
!macro ImperiumPathRun action
  Push $0
  Push $R0
  InitPluginsDir
  ClearErrors
  FileOpen $R0 "$PLUGINSDIR\imperium-path.ps1" w
  ${IfNot} ${Errors}
    !insertmacro ImperiumPath${action}Script
    FileClose $R0
    System::Call 'kernel32::SetEnvironmentVariable(t "IMPERIUM_PATH_DIR", t "$INSTDIR")'
    System::Call 'kernel32::SetEnvironmentVariable(t "IMPERIUM_PATH_SCRIPT", t "$PLUGINSDIR\imperium-path.ps1")'
    ; Run as a script block, so the machine's execution policy for script files does not apply.
    nsExec::ExecToLog /TIMEOUT=60000 `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "& ([ScriptBlock]::Create([IO.File]::ReadAllText($$env:IMPERIUM_PATH_SCRIPT)))"`
    Pop $0
    ${If} $0 != "0"
      DetailPrint "The user PATH was not changed (${action}: $0)."
    ${EndIf}
    ; WM_SETTINGCHANGE to every window, so shells started from now on see the new PATH.
    SendMessage 0xFFFF 0x001A 0 "STR:Environment" /TIMEOUT=5000
  ${Else}
    DetailPrint "The user PATH was not changed (${action}: no temporary file)."
  ${EndIf}
  Pop $R0
  Pop $0
!macroend

!macro ImperiumPathAdd
  !insertmacro ImperiumPathRun "Add"
!macroend

!macro ImperiumPathRemove
  !insertmacro ImperiumPathRun "Remove"
  DeleteRegKey /ifempty HKCU "${IMPERIUM_PATH_KEY}"
!macroend
