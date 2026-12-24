; Included by the installer that Tauri makes, see `bundle.windows.nsis` in tauri.windows.conf.json.
;
; With this, Postrider can be chosen for mailto: links in the settings of Windows, under "Default apps". It does
; not take them over by itself. SHCTX is the user or the computer, whomever it is installed for.

!macro POSTRIDER_LINKS_HAVE_CHANGED
  ; SHCNE_ASSOCCHANGED
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "Software\Classes\Postrider.mailto" "" "Postrider"
  WriteRegStr SHCTX "Software\Classes\Postrider.mailto" "URL Protocol" ""
  WriteRegStr SHCTX "Software\Classes\Postrider.mailto\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  ; Whatever follows the two dashes is no option, no matter which quotation marks are in the link.
  WriteRegStr SHCTX "Software\Classes\Postrider.mailto\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe" -- "%1"'

  WriteRegStr SHCTX "Software\Clients\Mail\Postrider" "" "Postrider"
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\DefaultIcon" "" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\shell\open\command" "" '"$INSTDIR\${MAINBINARYNAME}.exe"'
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\Capabilities" "ApplicationName" "Postrider"
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\Capabilities" "ApplicationDescription" "A fast, private mail client for all your mailboxes"
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\Capabilities" "ApplicationIcon" "$INSTDIR\${MAINBINARYNAME}.exe,0"
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\Capabilities\URLAssociations" "mailto" "Postrider.mailto"
  WriteRegStr SHCTX "Software\Clients\Mail\Postrider\Capabilities\StartMenu" "Mail" "Postrider"
  WriteRegStr SHCTX "Software\RegisteredApplications" "Postrider" "Software\Clients\Mail\Postrider\Capabilities"
  !insertmacro POSTRIDER_LINKS_HAVE_CHANGED
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  DeleteRegValue SHCTX "Software\RegisteredApplications" "Postrider"
  DeleteRegKey SHCTX "Software\Clients\Mail\Postrider"
  DeleteRegKey SHCTX "Software\Classes\Postrider.mailto"
  !insertmacro POSTRIDER_LINKS_HAVE_CHANGED
!macroend
