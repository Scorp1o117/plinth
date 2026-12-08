; PLINTH: the "already installed" page. Our own copy of tauri-bundler 2.13.0's `pages\reinstall.nsh`
; (the file `installer.nsi` used to include), so that the page can say what the setup really does.
;
; What changed from the tauri page (each change is marked PLINTH below):
;   1. The default choice is never "uninstall the previous version first". An existing installation is
;      updated or repaired IN PLACE, which keeps the user's models, settings and engines: the same result
;      as the app's own in-app updater, which runs this setup with `/UPDATE`. Nothing is deleted, and a
;      cancel cannot leave the user without an app, because the old version is still installed when the
;      setup stops.
;   2. The page shows both version numbers (installed -> this setup) and says in plain words that models,
;      settings and engines are kept. Removing Plinth stays a deliberate choice, through Windows "Apps" or
;      the uninstaller, both named on the page.
;   3. A NEWER installation is never replaced, and there is no way to make this setup install over it:
;      the page says so and offers Cancel only, and a non-interactive run (`/S`, `/P`, `/P /UPDATE`) is
;      refused in `.onInit` with exit code 1 before anything is installed, whatever `allowDowngrades` says.
;      Going back to an older version stays a deliberate act: uninstall Plinth first.
;   4. The same version installed is a repair (reinstall), worded as such, with the same reassurance.
;   5. Silent and passive installs never uninstall first either: their default is the same in-place update.
;      (A downgrade in those modes never reaches this page: `.onInit` stops the run.)
; `FindWixInstall` and the WiX migration path are unchanged from tauri: a WiX installation has no
; uninstaller that keeps a user's data, so it is still removed before this setup installs (it is not a
; Plinth NSIS installation; the page says so).
;
; The page itself is declared in `installer.nsi` with `Page custom PageReinstall PageLeaveReinstall`, and
; `installer.nsi` also calls `FindWixInstall` from `.onInit` to compare against the same installation this
; page would when it is skipped.
;
; Kept from the tauri page: `FindWixInstall` (a WiX installation is found by DisplayName and Publisher and
; only counts when it is uninstalled through `msiexec`) and the WiX uninstall step. Tauri's clean-up of an
; install directory after an *NSIS* uninstall is gone with the NSIS uninstall path itself.
;
; When tauri-bundler changes its `pages\reinstall.nsh`, this copy does not follow it automatically: compare
; the two when the tauri version moves (the header of `installer.nsi` names the version this template is
; based on).

; Which radio button was selected the last time the page was shown,
; 1 for the first option and 2 for the second one
Var ReinstallPageCheck

; Text of the page controls
Var ReinstallMessage
Var ReinstallFirstOptionText
Var ReinstallSecondOptionText

; PLINTH: the installed version as the page shows it, `$(plinthUnknownVersion)` when the
; registry has none (the raw value stays in $ExistingVersion, which the comparison uses)
Var PlinthInstalledVersion

; State of the first radio button, `${BST_CHECKED}` when the user
; selected the first option and 0 when they selected the second one
Var ReinstallSelection

; Window handles of the page controls
Var ReinstallDialog
Var ReinstallLabel
Var ReinstallFirstOption
Var ReinstallSecondOption

; Values read while looking for a previous WiX installation
Var WixSearchIndex
Var WixSearchKey
Var WixDisplayName
Var WixPublisher
Var WixUninstallString
Var WixMsiexecOffset

; Uninstall registry key of the previous WiX installation `FindWixInstall` found,
; empty if there is none
Var WixSearchResult

; Values of our own uninstall registry key, used to detect a previous
; installation and to compare its version with the one we are installing
Var ExistingUninstallKeyValue
Var ExistingUninstallString

; Command used to uninstall a previous WiX installation and its exit code
Var UninstallCommand
Var UninstallExitCode

; Looks for a previous WiX installation and sets `$WixSearchResult` to its
; uninstall registry key, or to an empty string if there is none.
;
; A WiX installer stores the installation info in registry
; using a UUID and so we have to loop through all keys under
; `HKLM\${WINDOWSUNINSTKEY}`
; and check if `DisplayName` and `Publisher` keys match ${PRODUCTNAME} and ${MANUFACTURER}
;
; This has a potential issue that there maybe another installation that matches
; our ${PRODUCTNAME} and ${MANUFACTURER} but wasn't installed by our WiX installer,
; however, this should be fine since the user will have to confirm the uninstallation
; and they can chose to abort it if doesn't make sense.
Function FindWixInstall
  StrCpy $WixSearchResult ""
  StrCpy $WixSearchIndex 0
  wix_loop:
    EnumRegKey $WixSearchKey HKLM "${WINDOWSUNINSTKEY}" $WixSearchIndex
    StrCmp $WixSearchKey "" wix_loop_done ; Exit loop if there is no more keys to loop on
    IntOp $WixSearchIndex $WixSearchIndex + 1
    ReadRegStr $WixDisplayName HKLM "${WINDOWSUNINSTKEY}\$WixSearchKey" "DisplayName"
    ReadRegStr $WixPublisher HKLM "${WINDOWSUNINSTKEY}\$WixSearchKey" "Publisher"
    StrCmp "$WixDisplayName$WixPublisher" "${PRODUCTNAME}${MANUFACTURER}" 0 wix_loop
    ; Only installations that are uninstalled through `msiexec` were installed by WiX
    ReadRegStr $WixUninstallString HKLM "${WINDOWSUNINSTKEY}\$WixSearchKey" "UninstallString"
    ${StrCase} $WixUninstallString $WixUninstallString "L"
    ${StrLoc} $WixMsiexecOffset $WixUninstallString "msiexec" ">"
    StrCmp $WixMsiexecOffset 0 0 wix_loop_done
    StrCpy $WixSearchResult "${WINDOWSUNINSTKEY}\$WixSearchKey"
  wix_loop_done:
FunctionEnd

Function PageReinstall
  ; A previous WiX installation is found first: it is not a Plinth NSIS installation
  ; and it has no uninstaller that keeps a user's data, so the page only offers to
  ; remove it and install this version (PLINTH: worded, and it can be cancelled).
  Call FindWixInstall
  ${If} $WixSearchResult != ""
    StrCpy $WixUninstallKey "$WixSearchResult"
    Goto compare_version
  ${EndIf}

  ; Check if there is an existing installation, if not, abort the reinstall page
  ReadRegStr $ExistingUninstallKeyValue SHCTX "${UNINSTKEY}" ""
  ReadRegStr $ExistingUninstallString SHCTX "${UNINSTKEY}" "UninstallString"
  ${IfThen} "$ExistingUninstallKeyValue$ExistingUninstallString" == "" ${|} Abort ${|}

  ; Compare this installer version with the existing installation
  ; and modify the messages presented to the user accordingly
  compare_version:
  ${If} $WixUninstallKey != ""
    ReadRegStr $ExistingVersion HKLM "$WixUninstallKey" "DisplayVersion"
  ${Else}
    ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${EndIf}

  ; PLINTH: the version as the page shows it. An installation whose registry has no
  ; version is treated as an upgrade: updating in place never loses anything.
  StrCpy $PlinthInstalledVersion "$ExistingVersion"
  StrCpy $VersionCompareResult 1
  ${If} $ExistingVersion == ""
    StrCpy $PlinthInstalledVersion "$(plinthUnknownVersion)"
  ${Else}
    nsis_tauri_utils::SemverCompare "${VERSION}" $ExistingVersion
    Pop $VersionCompareResult
  ${EndIf}

  ; PLINTH: every case gets its own message and its own default choice, and every
  ; message carries both version numbers (see strings.nsh).
  ${If} $WixUninstallKey != ""
    StrCpy $ReinstallMessage "$(plinthWixMessage)"
    StrCpy $ReinstallFirstOptionText "$(plinthWixOption)"
    StrCpy $ReinstallSecondOptionText "$(plinthCancelOption)"
    !insertmacro MUI_HEADER_TEXT "$(plinthReinstallTitle)" "$(plinthReinstallHeader)"
  ${ElseIf} $VersionCompareResult = 0
    StrCpy $ReinstallMessage "$(plinthRepairMessage)"
    StrCpy $ReinstallFirstOptionText "$(plinthRepairOption)"
    StrCpy $ReinstallSecondOptionText "$(plinthCancelOption)"
    !insertmacro MUI_HEADER_TEXT "$(plinthReinstallTitle)" "$(plinthReinstallHeader)"
  ${ElseIf} $VersionCompareResult = 1
    StrCpy $ReinstallMessage "$(plinthUpdateMessage)"
    StrCpy $ReinstallFirstOptionText "$(plinthUpdateOption)"
    StrCpy $ReinstallSecondOptionText "$(plinthCancelOption)"
    !insertmacro MUI_HEADER_TEXT "$(plinthReinstallTitle)" "$(plinthReinstallHeader)"
  ${ElseIf} $VersionCompareResult = -1
    ; PLINTH: a newer installation is never replaced. The page says so and its one and only choice is Cancel;
    ; the message says how to go back (uninstall first). There is no "install anyway" choice, whatever
    ; `allowDowngrades` says, so the text and the choices agree, and a non-interactive run is refused in
    ; `.onInit` before it gets this far.
    StrCpy $ReinstallMessage "$(plinthDowngradeMessage)"
    StrCpy $ReinstallFirstOptionText "$(plinthCancelOption)"
    StrCpy $ReinstallSecondOptionText ""
    !insertmacro MUI_HEADER_TEXT "$(plinthReinstallTitle)" "$(plinthReinstallHeader)"
  ${Else}
    Abort
  ${EndIf}

  ; Skip showing the page if passive
  ;
  ; Note that we don't call this earlier at the beginning
  ; of this function because we need to populate some variables
  ; related to current installed version if detected and whether
  ; we are downgrading or not.
  ${If} $PassiveMode = 1
    ; PLINTH: with no page, `PageLeaveReinstall` makes the default choice for this
    ; comparison, so the remembered radio button is set to the default here
    StrCpy $ReinstallPageCheck 1
    Call PageLeaveReinstall
  ${Else}
    nsDialogs::Create 1018
    Pop $ReinstallDialog
    ${IfThen} $(^RTL) = 1 ${|} nsDialogs::SetRTL $(^RTL) ${|}

    ; PLINTH: room for the three or four lines the messages take in both languages, in the space
    ; tauri's page left empty above its radio buttons (the buttons stay where they were)
    ${NSD_CreateLabel} 0 0 100% 44u $ReinstallMessage
    Pop $ReinstallLabel

    ${NSD_CreateRadioButton} 30u 50u -30u 8u $ReinstallFirstOptionText
    Pop $ReinstallFirstOption
    ${NSD_OnClick} $ReinstallFirstOption PageReinstallUpdateSelection

    ; PLINTH: over a newer installation the page has no second choice at all: Cancel is the only one, so
    ; there is nothing to disable and no way to install an older version over a newer one from here.
    ${If} $VersionCompareResult <> -1
      ${NSD_CreateRadioButton} 30u 70u -30u 8u $ReinstallSecondOptionText
      Pop $ReinstallSecondOption
      ${NSD_OnClick} $ReinstallSecondOption PageReinstallUpdateSelection
    ${EndIf}

    ; Check the first radio button if this the first time
    ; we enter this page or if the second button wasn't
    ; selected the last time we were on this page.
    ; PLINTH: the first button is the default choice for the case at hand (update, repair, or the single
    ; Cancel when a newer version is installed), so `$ReinstallPageCheck` is set here as well: the leave
    ; function reads it, not the control state.
    ${If} $ReinstallPageCheck = 2
    ${AndIf} $ReinstallSecondOption != 0
      SendMessage $ReinstallSecondOption ${BM_SETCHECK} ${BST_CHECKED} 0
    ${Else}
      SendMessage $ReinstallFirstOption ${BM_SETCHECK} ${BST_CHECKED} 0
      StrCpy $ReinstallPageCheck 1
    ${EndIf}

    ${NSD_SetFocus} $ReinstallFirstOption
    nsDialogs::Show
  ${EndIf}
FunctionEnd

; PLINTH: remembers which choice the page leaves with (1 = the first, default option,
; 2 = the second one). It is not read from the controls in `PageLeaveReinstall`: the
; user may never have clicked, and the first option is checked without a click.
Function PageReinstallUpdateSelection
  ${NSD_GetState} $ReinstallFirstOption $ReinstallSelection
  ${If} $ReinstallSelection == ${BST_CHECKED}
    StrCpy $ReinstallPageCheck 1
  ${Else}
    StrCpy $ReinstallPageCheck 2
  ${EndIf}
FunctionEnd

Function PageLeaveReinstall
  ; The in-app updater runs this setup with /UPDATE: it always updates in place and
  ; never uninstalls first. That has always been its behaviour, and it is what keeps
  ; the PATH entry and the install registry the app records.
  ${If} $UpdateMode = 1
    Goto reinst_done
  ${EndIf}

  ; PLINTH: a previous WiX installation cannot be updated in place. Only that case
  ; still removes something first, and only its own program files: the user's data is
  ; not part of a WiX installation.
  ${If} $WixUninstallKey != ""
    ${If} $PassiveMode = 1
      Goto reinst_uninstall
    ${EndIf}
    ${If} $ReinstallPageCheck = 2
      Goto reinst_cancel
    ${EndIf}
    Goto reinst_uninstall
  ${EndIf}

  ; PLINTH: a silent or passive run answers no page, so a downgrade is refused in `.onInit`, before anything is
  ; installed. This branch is the backstop for a passive run that gets this far: nothing is replaced and the
  ; setup stops with exit code 1.
  ${If} $PassiveMode = 1
  ${OrIf} ${Silent}
    ${If} $VersionCompareResult = -1
      Goto reinst_downgrade_cancelled
    ${EndIf}
    Goto reinst_done
  ${EndIf}

  ; PLINTH: a newer installation is never replaced. The page's single choice over one is Cancel, so this is
  ; the only thing the leave function can do there; there is no "install anyway" path, whatever
  ; `allowDowngrades` says. For update and repair the first option installs in place, the second cancels.
  ${If} $VersionCompareResult = -1
    Goto reinst_cancel
  ${EndIf}
  ${If} $ReinstallPageCheck = 1
    Goto reinst_done
  ${EndIf}
  Goto reinst_cancel

  reinst_downgrade_cancelled:
    ; A silent or passive run must not replace a newer installation: say why in the
    ; console it was started from (if any) and exit non-zero. Nothing was changed.
    !insertmacro WriteErrorToConsole "$(plinthDowngradeCancelled)$\n"
    SetErrorLevel 1
    Quit

  reinst_cancel:
    ; Nothing was changed: the old installation is still in place.
    ${If} $PassiveMode = 1
    ${OrIf} ${Silent}
      SetErrorLevel 1
    ${EndIf}
    Quit

  reinst_uninstall:
    ; Only reached with a previous WiX installation (see above). Unchanged from the
    ; tauri page: run its uninstaller and keep the page when it fails or is cancelled.
    HideWindow
    ClearErrors

    ReadRegStr $UninstallCommand HKLM "$WixUninstallKey" "UninstallString"
    ExecWait '$UninstallCommand' $UninstallExitCode

    BringToFront

    ${IfThen} ${Errors} ${|} StrCpy $UninstallExitCode 2 ${|} ; ExecWait failed, set fake exit code

    ${If} $UninstallExitCode <> 0
    ${OrIf} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      ; User cancelled wix uninstaller? return to select un/reinstall page
      ${If} $UninstallExitCode = 1602
        Abort
      ${EndIf}

      ; Other errors? show generic error message and return to select un/reinstall page
      MessageBox MB_ICONEXCLAMATION "$(unableToUninstall)"
      Abort
    ${EndIf}

    ; PLINTH: the WiX installation is gone. Clearing the key makes a second pass over
    ; this page (NSIS calls the leave function again after a passive page) install in
    ; place instead of running the uninstaller that no longer exists.
    StrCpy $WixUninstallKey ""

  reinst_done:
FunctionEnd
