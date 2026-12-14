# 설치 및 빌드

[프로젝트 개요](../README.md) · [아키텍처](ARCHITECTURE.md)

## Windows 클라이언트

1. [최신 릴리스](https://github.com/ChoongGhee/C-Talk-public/releases/latest)에서 `CTalk-Setup-<버전>-x64.exe`를 내려받아 설치합니다.
2. 설치 마법사의 **서버 연결 설정** 페이지에서 서버 IP와 포트를 입력합니다. 새 Linux 설치의 기본 포트는 443입니다. 기존 서버가 다른 포트를 사용하면 그 값을 입력합니다.
3. **다음**을 누른 뒤 설치 마법사가 보여 주는 서버 주소와 SHA-256 지문을 관리자에게 받은 값과 비교합니다. 일치하면 **예**를 누릅니다. 승인한 인증서는 C:Talk 사용자 프로필에 저장됩니다.
4. 설치를 마치고 C:Talk에서 서버 계정으로 로그인합니다. 서버가 아직 준비되지 않았다면 **이 단계 건너뛰기**를 선택합니다. 준비가 끝나면 설치 프로그램을 다시 실행해 서버 설정을 완료합니다.

REST와 WebSocket은 저장된 서버 인증서를 검사합니다. 서버 주소를 바꾸거나 인증서를 갱신한 경우 Windows 설치 프로그램을 다시 실행하고 **서버 연결 설정**에서 지문을 확인합니다. 기존 `%APPDATA%\org.ctalk\server.json`과 수동 CA 설정을 사용하는 PC는 건너뛰기를 선택해 기존 설정을 유지할 수 있습니다.

Windows 10/11 x64와 WebView2 Runtime이 필요합니다. 설치 프로그램은 Runtime이 없을 때 인터넷으로 내려받습니다.

### 서버 주소 및 포트 변경

Windows v0.5.1부터 로그인 화면이나 **환경설정 → 일반**에서 **서버 설정**을 열 수 있습니다. IP 주소와 포트를 입력하고 **인증서 가져오기**를 누릅니다. 서버 관리자가 제공한 SHA-256 지문과 비교한 뒤 **지문 확인 및 저장**을 선택합니다. HTTPS 연결과 프로토콜을 확인하면 앱이 재시작됩니다.

### 앱 업데이트

v0.2.2 이하를 사용 중이라면 최신 Windows 설치 파일을 한 번 실행합니다. 자동 업데이트 확인을 지원하는 첫 공개판은 v0.2.4입니다. 기존 서버 설정, 공개 CA와 로컬 캐시는 기존 위치에서 이어서 사용합니다.

v0.3.6부터 C:Talk은 실행 직후와 트레이에 있는 동안에도 GitHub Releases를 5분마다 확인합니다. 창으로 돌아올 때 마지막 확인 시점이 30초 이상 지났다면 즉시 다시 확인합니다. 새 버전이 있으면 왼쪽 메뉴에 **업데이트**가 표시됩니다. **업데이트 설치**를 누르면 설치 파일의 서명과 버전을 검증하고 앱을 다시 엽니다. GitHub HTTPS에 접근할 수 없는 PC는 설치 파일을 전달받아 업데이트할 수 있습니다.

### 비밀번호 변경

로그인 후 **환경설정 → 계정 → 비밀번호 변경**을 열고 현재 비밀번호와 새 비밀번호를 입력한 뒤 **변경 저장**을 누릅니다. 현재 로그인은 유지됩니다. 이 기능과 12자 최소 길이 제한 해제는 클라이언트와 서버 v0.3.4에서 지원합니다.

### 프로필 사진과 대화 이력

- **환경설정 → 계정 → 프로필 사진 변경**에서 10 MB 이하 JPG, PNG 또는 WebP를 선택합니다. C:Talk은 사진을 줄여 서버에 저장합니다. 다른 사용자에게는 멤버 목록이 갱신될 때 반영됩니다. 사진 등록과 삭제에는 v0.3.2 이상 서버가 필요합니다.
- 로그인한 계정은 **채팅방 탭 → 대화 이력 가져오기**에서 파일을 불러올 수 있습니다. 기존 방에 합치려면 대상 방을 연 뒤 제목 옆의 **이 방에 대화 이력 가져오기**를 선택합니다.
- 하이웍스 TXT는 합칠 C:Talk 방을 확인하고 가져옵니다. 이후 내보낸 파일도 같은 방을 선택하면 겹치는 기록을 건너뜁니다. C:Talk JSON에 현재 접근 가능한 방 ID가 있으면 그 방을 미리 선택합니다.
- 일반 계정 가져오기와 메시지 단위 중복 제거에는 v0.3.3 이상 서버가 필요합니다.

### 파일 및 이미지 첨부

작성창의 첨부 버튼, 끌어놓기 또는 `Ctrl+V`를 사용합니다. 서버와 클라이언트를 v0.3.5 이상으로 업데이트하고 서버의 [첨부 저장소](../deploy/linux/attachments.md)를 설정해야 합니다. v0.3.6 서버 패키지에서 `sudo sh deploy/linux/manage.sh setup-attachments`를 실행하면 대화형으로 설정할 수 있습니다. 다운로드는 Windows 다운로드 폴더에 저장됩니다.

## Linux 서버

[v0.5.0 서버 릴리스](https://github.com/ChoongGhee/C-Talk-public/releases/tag/v0.5.0)의 `ctalk-server-0.5.0-linux-x86_64.tar.gz`를 풀고 [Linux 배포 문서](../deploy/linux/README.md)에 따라 설치합니다. 서버 바이너리는 musl로 정적 링크되며 PostgreSQL 15 이상을 사용합니다.

## Windows 한 대에서 테스트

1. [최신 릴리스](https://github.com/ChoongGhee/C-Talk-public/releases/latest)의 `CTalk-Local-Test-<버전>-x64.zip`을 받습니다.
2. ZIP을 모두 풀고 `Start-Test.bat`를 실행합니다. 설치 권한, Docker, PostgreSQL, 별도 인증서 설정 없이 서버와 두 클라이언트가 실행됩니다. WebView2 Runtime은 필요합니다.
3. 두 창에 각각 `alice`와 `bob`으로 로그인합니다. 두 계정의 비밀번호는 `ctalk-test`입니다. 양쪽에서 `연결 검증` 방을 열어 메시지를 주고받습니다.
4. 콘솔에서 Ctrl+C를 누르거나 두 클라이언트를 시스템 트레이 메뉴에서 종료합니다.

서버는 `127.0.0.1`에만 바인딩되며, 샘플 데이터는 실행할 때마다 초기화됩니다. 정식으로 설치한 앱의 설정 및 대화 이력과 격리됩니다.
파일 및 이미지 전송은 첨부 저장소가 설정된 C:Talk 서버에서 테스트합니다.

## 소스에서 빌드

Windows에서는 Node.js와 pnpm, Rust MSVC, Visual Studio C++ 도구와 Windows SDK가 필요합니다.

```powershell
pnpm install --frozen-lockfile
pnpm build
powershell -NoProfile -File scripts/build-windows-release.ps1
```

Linux에서는 PostgreSQL이 있는 호스트에 서버를 네이티브 바이너리로 배포합니다.

```sh
sh scripts/build-linux-release.sh
```

서버 주소, TLS와 첫 계정 설정은 [Linux 배포 문서](../deploy/linux/README.md)를 따릅니다.

### 공개 Windows 릴리스

1. `Cargo.toml`의 워크스페이스 버전과 `apps/desktop/src-tauri/tauri.conf.json`, `package.json`, `apps/desktop/package.json`의 버전을 맞춥니다. `cargo update --workspace`로 lockfile을 갱신합니다.
2. 릴리스 호스트에서 `TAURI_SIGNING_PRIVATE_KEY`에 전용 업데이트 서명키 파일 경로를 설정합니다. Windows의 기본 경로는 `%LOCALAPPDATA%\CTalkReleaseSigning\ctalk-public.key`입니다. 암호가 있는 키는 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`도 설정합니다. 서명키는 보호된 저장소에 백업하고 저장소와 릴리스에는 공개키만 포함합니다.
3. `powershell -NoProfile -File scripts/build-windows-release.ps1 -SignedUpdate`를 실행합니다. `outputs/v<버전>-public/`에 설치 파일, `.sig`, `latest.json`이 생성됩니다.
4. 빌드한 커밋에 `v<버전>` 태그를 붙이고, GitHub Release 초안에 세 파일을 올립니다. 파일명과 태그가 `latest.json`과 일치하는지 확인하고 정식 릴리스로 게시합니다. 업데이트는 최신 정식 릴리스에서 이 매니페스트를 읽으므로, 정식 Windows 배포에는 항상 세 파일을 함께 게시합니다.

같은 커밋에서 `powershell -NoProfile -File scripts/build-local-test.ps1`을 실행하면 `outputs/local-test/`에 Windows 로컬 테스트 ZIP이 생성됩니다.
