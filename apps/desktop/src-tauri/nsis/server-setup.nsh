!macro NSIS_HOOK_POSTINSTALL
  IfSilent ctalk_setup_done
  ${If} $UpdateMode != 1
  ${AndIf} $PassiveMode != 1
    ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --configure-server'
  ${EndIf}
ctalk_setup_done:
!macroend
