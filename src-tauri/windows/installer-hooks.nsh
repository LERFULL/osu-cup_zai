; Tauri copies the dynamic WebView2 loader next to the GNU binary.
; MSVC links it statically, so a clean MSVC build has no adjacent DLL.
!macro NSIS_HOOK_POSTINSTALL
  !searchreplace OSUCUP_LOADER "${MAINBINARYSRCPATH}" "${MAINBINARYNAME}.exe" "WebView2Loader.dll"
  !if /FileExists "${OSUCUP_LOADER}"
    SetOutPath "$INSTDIR"
    File "/oname=WebView2Loader.dll" "${OSUCUP_LOADER}"
  !endif
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !if /FileExists "${OSUCUP_LOADER}"
    Delete "$INSTDIR\WebView2Loader.dll"
  !endif
!macroend
