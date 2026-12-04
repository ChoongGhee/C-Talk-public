!include nsDialogs.nsh

Var CtalkHost
Var CtalkPort
Var CtalkSkip
Var CtalkResult

!macro NSIS_HOOK_PREINSTALL
  IfSilent ctalk_no_helper
  ${If} $UpdateMode != 1
  ${AndIf} $PassiveMode != 1
    InitPluginsDir
    SetOutPath "$PLUGINSDIR"
    File "${MAINBINARYSRCPATH}\..\ctalk-install.exe"
    SetOutPath "$INSTDIR"
  ${EndIf}
ctalk_no_helper:
!macroend

!macro CTALK_RUN_SERVER_SETUP MODE
  nsExec::Exec /TIMEOUT=35000 '"$PLUGINSDIR\ctalk-install.exe" ${MODE} "$PLUGINSDIR" "$APPDATA\${BUNDLEID}\server.json"'
  Pop $CtalkResult
!macroend

!macro CTALK_READ FILE RESULT
  StrCpy ${RESULT} ""
  ClearErrors
  FileOpen $9 "$PLUGINSDIR\${FILE}" r
  ${IfNot} ${Errors}
    FileRead $9 ${RESULT}
    FileClose $9
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREFINISHPAGE
  Page custom CtalkServerPage CtalkServerLeave

  Function CtalkServerPage
    ${If} $UpdateMode = 1
    ${OrIf} $PassiveMode = 1
      Abort
    ${EndIf}
    IfSilent 0 +2
      Abort

    !insertmacro CTALK_RUN_SERVER_SETUP load
    !insertmacro CTALK_READ host.txt $1
    !insertmacro CTALK_READ port.txt $2
    ${If} $2 == ""
      StrCpy $2 "443"
    ${EndIf}

    !insertmacro MUI_HEADER_TEXT "서버 연결 설정" "서버 주소를 입력한 뒤 인증서 지문을 확인하세요."
    nsDialogs::Create 1018
    Pop $0
    ${If} $0 == "error"
      Abort
    ${EndIf}
    ${NSD_CreateLabel} 0 0 100% 23u "C:Talk 서버의 내부망 IP와 HTTPS 포트를 입력하세요. 다음을 누르면 인증서를 확인합니다."
    Pop $0
    ${NSD_CreateLabel} 0 33u 28% 12u "서버 IP"
    Pop $0
    ${NSD_CreateText} 30% 30u 70% 13u "$1"
    Pop $CtalkHost
    ${NSD_Edit_SetTextLimit} $CtalkHost 64
    ${NSD_CreateLabel} 0 54u 28% 12u "포트"
    Pop $0
    ${NSD_CreateNumber} 30% 51u 30% 13u "$2"
    Pop $CtalkPort
    ${NSD_Edit_SetTextLimit} $CtalkPort 5
    ${NSD_CreateCheckbox} 0 76u 100% 12u "이 단계 건너뛰기 (기존 설정 유지 또는 나중에 설치 프로그램에서 설정)"
    Pop $CtalkSkip
    ${If} $CtalkResult == 10
      ${NSD_Check} $CtalkSkip
    ${EndIf}
    ${NSD_OnChange} $CtalkHost CtalkServerEdited
    ${NSD_OnChange} $CtalkPort CtalkServerEdited
    nsDialogs::Show
  FunctionEnd

  Function CtalkServerEdited
    Pop $0
    ${NSD_Uncheck} $CtalkSkip
  FunctionEnd

  Function CtalkServerLeave
    ${NSD_GetState} $CtalkSkip $0
    ${If} $0 == ${BST_CHECKED}
      Return
    ${EndIf}
    ${NSD_GetText} $CtalkHost $1
    ${NSD_GetText} $CtalkPort $2
    ClearErrors
    FileOpen $0 "$PLUGINSDIR\host.txt" w
    FileWrite $0 "$1"
    FileClose $0
    FileOpen $0 "$PLUGINSDIR\port.txt" w
    FileWrite $0 "$2"
    FileClose $0
    ${If} ${Errors}
      StrCpy $CtalkResult 20
      Call CtalkServerError
      Abort
    ${EndIf}
    !insertmacro CTALK_RUN_SERVER_SETUP preview
    ${If} $CtalkResult != 0
      Call CtalkServerError
      Abort
    ${EndIf}
    !insertmacro CTALK_READ address.txt $1
    !insertmacro CTALK_READ fingerprint.txt $2
    !insertmacro CTALK_READ previous.txt $3
    ${If} $1 == ""
    ${OrIf} $2 == ""
      StrCpy $CtalkResult 20
      Call CtalkServerError
      Abort
    ${EndIf}
    ${If} $3 != ""
      StrCpy $3 "$\r$\n$\r$\n기존 인증서와 다릅니다.$\r$\n기존 SHA-256: $3"
    ${EndIf}
    MessageBox MB_ICONQUESTION|MB_YESNO|MB_DEFBUTTON2 "서버: $1$\r$\n$\r$\nSHA-256: $2$3$\r$\n$\r$\n서버 관리자가 알려준 지문과 같으면 예를 선택하세요." IDYES ctalk_trust
    Delete "$PLUGINSDIR\candidate.json"
    Abort
ctalk_trust:
    !insertmacro CTALK_RUN_SERVER_SETUP save
    ${If} $CtalkResult != 0
      Call CtalkServerError
      Abort
    ${EndIf}
  FunctionEnd

  Function CtalkServerError
    ${Switch} $CtalkResult
      ${Case} 11
        StrCpy $0 "올바른 서버 IP를 입력하세요."
        ${Break}
      ${Case} 12
        StrCpy $0 "포트는 1~65535 사이로 입력하세요."
        ${Break}
      ${Case} 13
        StrCpy $0 "서버에 연결할 수 없습니다. 서버 실행 상태, IP와 포트를 확인하세요."
        ${Break}
      ${Case} 14
      ${Case} timeout
        StrCpy $0 "서버 응답 시간이 초과되었습니다."
        ${Break}
      ${Case} 15
        StrCpy $0 "접속 IP가 서버 인증서에 등록된 주소와 일치하지 않습니다."
        ${Break}
      ${Case} 16
        StrCpy $0 "서버 인증서의 유효 기간과 PC 시간을 확인하세요."
        ${Break}
      ${Case} 17
        StrCpy $0 "인증서가 바뀌었습니다. 다음을 눌러 서버 지문을 다시 확인하세요."
        ${Break}
      ${Case} 18
        StrCpy $0 "TLS 인증서를 확인할 수 없습니다."
        ${Break}
      ${Case} 19
        StrCpy $0 "호환되는 C:Talk 서버 응답을 확인할 수 없습니다."
        ${Break}
      ${Default}
        StrCpy $0 "서버 설정을 읽거나 저장할 수 없습니다."
    ${EndSwitch}
    MessageBox MB_ICONEXCLAMATION|MB_OK "$0$\r$\n$\r$\n설정을 다시 시도하거나 이 단계를 건너뛸 수 있습니다."
  FunctionEnd
!macroend
