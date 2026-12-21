; Installer für RustyBusylight. Vorher build.ps1 ausführen, dann:  makensis installer.nsi
; Ergebnis: RustyBusylight-v<Version>-windows-x64-setup.exe neben dieser Datei.
;
; Installiert wird ohne Adminrechte und nur für den angemeldeten Benutzer: Der eingebaute Updater
; (update.rs) tauscht die Dateien im Programmordner aus, muss dort also schreiben dürfen.
;
; Diese Datei ist UTF-8 mit BOM; ohne BOM liest makensis die Umlaute falsch.

Unicode true
!include MUI2.nsh
!include LogicLib.nsh
!include Sections.nsh
!include FileFunc.nsh
!include x64.nsh

!define APP "RustyBusylight"
!define PROGRAM "rustybusylight-tray.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP}"

; Die Version steht nur in Cargo.toml. VERSION_CORE ist sie ohne Zusatz wie "-pre.1".
!searchparse /file Cargo.toml 'version = "' VERSION '"'
!searchparse "${VERSION}-" "" VERSION_CORE "-"

Name "${APP}"
OutFile "${APP}-v${VERSION}-windows-x64-setup.exe"
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\${APP}"
InstallDirRegKey HKCU "${UNINSTALL_KEY}" "InstallLocation"
SetCompressor /SOLID lzma
ManifestDPIAware true

VIProductVersion "${VERSION_CORE}.0"
VIAddVersionKey "ProductName" "${APP}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP} Setup"
VIAddVersionKey "LegalCopyright" "MIT-Lizenz"

!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC
!define MUI_FINISHPAGE_RUN "$INSTDIR\${PROGRAM}"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "German"

; ----- Laufendes Programm beenden -----

; Setzt $0 auf 1, wenn das Tray-Programm läuft, sonst auf 0 (Sperre aus acquire_single_instance).
!macro IsRunning
  System::Call 'kernel32::OpenMutexW(i 0x100000, i 0, w "Local\RustyBusylight.Tray") p .r0'
  ${If} $0 P<> 0
    System::Call 'kernel32::CloseHandle(p r0)'
    StrCpy $0 1
  ${Else}
    StrCpy $0 0
  ${EndIf}
!macroend

; Beendet das Tray-Programm über WM_QUIT an seinen UI-Thread. Es räumt dann wie bei „Beenden" im
; Menü auf (Licht aus). Die Fensterklasse benutzen auch andere Programme mit der Crate tray-icon,
; deshalb zählt zusätzlich der Name der EXE.
!macro CloseProgram UN
Function ${UN}CloseProgram
  retry:
  StrCpy $1 0
  ${Do}
    System::Call 'user32::FindWindowExW(p 0, p r1, w "tray_icon_app", p 0) p .r1'
    ${If} $1 P= 0
      ${Break}
    ${EndIf}
    System::Call 'user32::GetWindowThreadProcessId(p r1, *i .r2) i .r3'
    System::Call 'kernel32::OpenProcess(i 0x1000, i 0, i r2) p .r4'
    ${If} $4 P<> 0
      System::Call 'kernel32::QueryFullProcessImageNameW(p r4, i 0, w .r5, *i ${NSIS_MAX_STRLEN}) i .r6'
      System::Call 'kernel32::CloseHandle(p r4)'
      ${GetFileName} "$5" $5
      ${If} $6 <> 0
      ${AndIf} $5 == "${PROGRAM}"
        System::Call 'user32::PostThreadMessageW(i r3, i 0x12, p 0, p 0)'
      ${EndIf}
    ${EndIf}
  ${Loop}

  ; Bis zu 10 Sekunden warten: Die Module brauchen einen Moment zum Anhalten.
  ${For} $1 1 50
    !insertmacro IsRunning
    ${If} $0 = 0
      ; Die Sperre fällt erst mit dem Prozess weg, die Dateien gibt Windows gleich danach frei.
      Sleep 300
      Return
    ${EndIf}
    Sleep 200
  ${Next}

  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION \
    "${APP} läuft noch. Bitte über das Symbol im Infobereich beenden und dann wiederholen." \
    /SD IDCANCEL IDRETRY retry
  Abort "${APP} läuft noch."
FunctionEnd
!macroend
!insertmacro CloseProgram ""
!insertmacro CloseProgram "un."

; ----- Module -----

; Ruft für jedes Modul das Makro DO mit Abschnitt, DLL-Name, Anzeigename und Beschreibung auf.
; Ein neues Modul gehört hier hinein; der Release-Workflow prüft, dass keines fehlt.
!macro ForEachModule DO
  !insertmacro ${DO} SecTeams "rustybusylight_teams.dll" "Teams" \
    "Erkennt Anrufe und Meetings im neuen Teams-Client."
  !insertmacro ${DO} SecMiCollab "rustybusylight_micollab.dll" "MiCollab" \
    "Erkennt Anrufe im Mitel-MiCollab-Client."
  !insertmacro ${DO} SecMedia "rustybusylight_media.dll" "Medien" \
    "Erkennt laufende Medienwiedergabe (Browser, Spotify, Mediaplayer …)."
  !insertmacro ${DO} SecMicrophone "rustybusylight_microphone.dll" "Mikrofon" \
    "Erkennt Gespräche im Browser daran, dass er das Mikrofon benutzt."
  !insertmacro ${DO} SecPipe "rustybusylight_pipe.dll" "Externe Programme" \
    "Lässt andere Programme, z. B. miphone, ihren Zustand melden."
!macroend

!macro ModuleSection ID FILE TITLE TEXT
Section "${TITLE}" ${ID}
  SetOutPath "$INSTDIR\plugins"
  File "dist\plugins\${FILE}"
SectionEnd
!macroend

; Bei einer erneuten Installation ist vorgewählt, was vorhanden ist.
!macro ModulePreselect ID FILE TITLE TEXT
  ${IfNot} ${FileExists} "$INSTDIR\plugins\${FILE}"
    !insertmacro UnselectSection ${${ID}}
  ${EndIf}
!macroend

!macro ModuleDeleteUnselected ID FILE TITLE TEXT
  ${IfNot} ${SectionIsSelected} ${${ID}}
    Delete "$INSTDIR\plugins\${FILE}"
  ${EndIf}
!macroend

!macro ModuleDescription ID FILE TITLE TEXT
  !insertmacro MUI_DESCRIPTION_TEXT ${${ID}} "${TEXT}"
!macroend

; Der Updater lässt die vorige Fassung als .old liegen, bis das Programm das nächste Mal startet.
!macro DeleteProgramFile PATH
  Delete "${PATH}"
  Delete "${PATH}.old"
  Delete "${PATH}.new"
!macroend

!macro ModuleUninstall ID FILE TITLE TEXT
  !insertmacro DeleteProgramFile "$INSTDIR\plugins\${FILE}"
!macroend

; ----- Installation -----

Section "${APP}" SecProgram
  SectionIn RO
  Call CloseProgram
  SetOutPath "$INSTDIR"
  File "dist\${PROGRAM}"
  File "dist\rustybusylight.exe"
  File README.md
  File LICENSE
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\${PROGRAM}"
SectionEnd

SectionGroup /e "Module" SecModules
  !insertmacro ForEachModule ModuleSection
SectionGroupEnd

Section /o "Mit Windows starten" SecAutostart
  SetOutPath "$INSTDIR" ; wird zum Arbeitsordner der Verknüpfung
  CreateShortcut "$SMSTARTUP\${APP}.lnk" "$INSTDIR\${PROGRAM}"
SectionEnd

Section "-Abschluss"
  !insertmacro ForEachModule ModuleDeleteUnselected
  ${IfNot} ${SectionIsSelected} ${SecAutostart}
    Delete "$SMSTARTUP\${APP}.lnk"
  ${EndIf}

  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "EvilKnievel89"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/EvilKnievel89/RustyBusylight"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" $0
SectionEnd

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "${APP} braucht ein 64-Bit-Windows." /SD IDOK
    Abort
  ${EndIf}
  ReadRegStr $0 HKCU "${UNINSTALL_KEY}" "InstallLocation"
  ${If} $0 != ""
  ${AndIf} ${FileExists} "$INSTDIR\${PROGRAM}"
    !insertmacro ForEachModule ModulePreselect
  ${EndIf}
  ${If} ${FileExists} "$SMSTARTUP\${APP}.lnk"
    !insertmacro SelectSection ${SecAutostart}
  ${EndIf}
FunctionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecProgram} "Tray-Programm, Kommandozeilenprogramm und Startmenü-Eintrag."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecModules} "Module erkennen, was gerade los ist. Abgewählte kommen auch durch Updates nicht dazu."
  !insertmacro ForEachModule ModuleDescription
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} "Legt eine Verknüpfung im Autostart-Ordner an."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ----- Deinstallation -----

; Entfernt nur, was der Installer angelegt hat. Fremde Module, Einstellungen und Log bleiben.
Section "Uninstall"
  Call un.CloseProgram
  !insertmacro ForEachModule ModuleUninstall
  RMDir "$INSTDIR\plugins"
  !insertmacro DeleteProgramFile "$INSTDIR\${PROGRAM}"
  !insertmacro DeleteProgramFile "$INSTDIR\rustybusylight.exe"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$SMSTARTUP\${APP}.lnk"
  DeleteRegKey HKCU "${UNINSTALL_KEY}"
SectionEnd
