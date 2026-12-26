; NuvioAir Windows NSIS installer hooks (P0-07, P0-08, P1-04).
;
; Wire into apps/desktop-tauri/tauri.conf.json after Wave 2A/2B via:
;   bundle.windows.nsis.installerHooks = "../../packaging/windows/nsis-hooks.nsh"
;
; Upgrade & Uninstall Safety (P0-07):
; - Zero recursive deletes against user data dirs (%APPDATA%\Nuvio,
;   %LOCALAPPDATA%\Nuvio) or junctions on upgrade or uninstall.
; - Registers nuvio:// and stremio:// handlers in SHCTX (HKCU for currentUser
;   installs, HKLM for perMachine installs) (P1-04).
; - Removes only protocol registry keys on genuine uninstall (skipped on update).

!macro NSIS_HOOK_PREINSTALL
  ; Preserve existing user data directories, SQLite WAL files, caches, and
  ; NTFS junctions across upgrades. Intentionally no recursive directory wipe.
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Register nuvio:// URL protocol handler
  WriteRegStr SHCTX "Software\Classes\nuvio" "" "URL:NuvioAir Protocol"
  WriteRegStr SHCTX "Software\Classes\nuvio" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\nuvio\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr SHCTX "Software\Classes\nuvio\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; Register stremio:// URL protocol handler
  WriteRegStr SHCTX "Software\Classes\stremio" "" "URL:Stremio Protocol"
  WriteRegStr SHCTX "Software\Classes\stremio" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\stremio\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr SHCTX "Software\Classes\stremio\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Keep protocol registrations intact during in-place upgrades ($UpdateMode == 1).
  ; Never remove %APPDATA%\Nuvio or %LOCALAPPDATA%\Nuvio user data.
  ${If} $UpdateMode != 1
    DeleteRegKey SHCTX "Software\Classes\nuvio"
    DeleteRegKey SHCTX "Software\Classes\stremio"
  ${EndIf}
!macroend
