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
  WriteRegStr SHCTX "Software\Classes\nuvio" "" "URL:nuvioAir Protocol"
  WriteRegStr SHCTX "Software\Classes\nuvio" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\nuvio\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr SHCTX "Software\Classes\nuvio\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; Register nuvioair:// URL protocol handler
  WriteRegStr SHCTX "Software\Classes\nuvioair" "" "URL:nuvioAir Protocol"
  WriteRegStr SHCTX "Software\Classes\nuvioair" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\nuvioair\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr SHCTX "Software\Classes\nuvioair\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'

  ; Register stremio:// URL protocol handler
  WriteRegStr SHCTX "Software\Classes\stremio" "" "URL:Stremio Protocol"
  WriteRegStr SHCTX "Software\Classes\stremio" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\stremio\DefaultIcon" "" '"$INSTDIR\${MAINBINARYNAME}.exe",0'
  WriteRegStr SHCTX "Software\Classes\stremio\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Keep protocol registrations intact during in-place upgrades ($UpdateMode == 1).
  ; Never remove %APPDATA%\Nuvio or %LOCALAPPDATA%\Nuvio user data.
  ; Only delete nuvio:// / stremio:// when they point to this nuvioAir install so
  ; uninstalling falls back cleanly to normal Nuvio or Stremio if installed.
  ${If} $UpdateMode != 1
    DeleteRegKey SHCTX "Software\Classes\nuvioair"
    DeleteRegKey HKCU "Software\Classes\nuvioair"

    ReadRegStr $0 SHCTX "Software\Classes\nuvio\shell\open\command" ""
    ${If} $0 == '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
      DeleteRegKey SHCTX "Software\Classes\nuvio"
    ${EndIf}
    ReadRegStr $0 HKCU "Software\Classes\nuvio\shell\open\command" ""
    ${If} $0 == '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
      DeleteRegKey HKCU "Software\Classes\nuvio"
    ${EndIf}

    ReadRegStr $0 SHCTX "Software\Classes\stremio\shell\open\command" ""
    ${If} $0 == '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
      DeleteRegKey SHCTX "Software\Classes\stremio"
    ${EndIf}
    ReadRegStr $0 HKCU "Software\Classes\stremio\shell\open\command" ""
    ${If} $0 == '"$INSTDIR\${MAINBINARYNAME}.exe" "%1"'
      DeleteRegKey HKCU "Software\Classes\stremio"
    ${EndIf}
  ${EndIf}
!macroend
