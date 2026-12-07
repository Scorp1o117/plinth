; Plinth: a note on the uninstall confirmation page, in place of tauri's `Delete app data` checkbox.
; The page itself is declared in `installer.nsi` with `!insertmacro MUI_UNPAGE_CONFIRM`.

!define /ifndef WS_EX_LAYOUTRTL 0x00400000

Var ConfirmPageDialog
Var ConfirmPageDpi
Var ConfirmNote
Var ConfirmNoteX
Var ConfirmNoteY
Var ConfirmNoteWidth
Var ConfirmNoteHeight
Var ConfirmNoteExStyle
Var ConfirmPageFont

Function un.ConfirmShow ; add the note that user data stays
  FindWindow $ConfirmPageDialog "#32770" "" $HWNDPARENT ; inner dialog
  System::Call "user32::GetDpiForWindow(p $ConfirmPageDialog) i .s"
  Pop $ConfirmPageDpi

  ${If} $(^RTL) = 1
    StrCpy $ConfirmNoteExStyle "${__NSD_Label_EXSTYLE} | ${WS_EX_LAYOUTRTL}"
    ${ScaleToDpi} 50 $ConfirmPageDpi $ConfirmNoteX
  ${Else}
    StrCpy $ConfirmNoteExStyle "${__NSD_Label_EXSTYLE}"
    StrCpy $ConfirmNoteX 0
  ${EndIf}
  ${ScaleToDpi} 90 $ConfirmPageDpi $ConfirmNoteY
  ${ScaleToDpi} 400 $ConfirmPageDpi $ConfirmNoteWidth
  ${ScaleToDpi} 70 $ConfirmPageDpi $ConfirmNoteHeight

  System::Call 'user32::CreateWindowExW(i $ConfirmNoteExStyle, w "${__NSD_Label_CLASS}", w "$(keepUserData)", i ${__NSD_Label_STYLE}, i $ConfirmNoteX, i $ConfirmNoteY, i $ConfirmNoteWidth, i $ConfirmNoteHeight, p $ConfirmPageDialog, p0, p0, p0) p .s'
  Pop $ConfirmNote

  SendMessage $HWNDPARENT ${WM_GETFONT} 0 0 $ConfirmPageFont
  SendMessage $ConfirmNote ${WM_SETFONT} $ConfirmPageFont 1
FunctionEnd