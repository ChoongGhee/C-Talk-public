# 설치 및 빌드

[프로젝트 개요](../README.md) · [아키텍처](ARCHITECTURE.md)

## Windows 클라이언트

1. [최신 릴리스](https://github.com/ChoongGhee/C-Talk-public/releases/latest)에서 `CTalk-Setup-<버전>-x64.exe`를 내려받아 설치합니다.
2. 설치 마법사의 **서버 연결 설정** 페이지에서 서버 IP와 포트를 입력합니다. 새 Linux 설치의 기본 포트는 443입니다. 기존 서버가 다른 포트를 사용하면 그 값을 입력합니다.
3. **다음**을 누른 뒤 설치 마법사가 보여 주는 서버 주소와 SHA-256 지문을 관리자에게 받은 값과 비교합니다. 일치하면 **예**를 누릅니다. 승인한 인증서는 C:Talk 사용자 프로필에 저장됩니다.
4. 설치를 마치고 C:Talk에서 서버 계정으로 로그인합니다. 서버가 아직 준비되지 않았다면 **이 단계 건너뛰기**를 선택합니다. 준비가 끝나면 설치 프로그램을 다시 실행해 서버 설정을 완료합니다.

REST와 WebSocket은 저장된 서버 인증서를 검사합니다. 서버 주소를 바꾸거나 인증서를 갱신한 경우 Windows 설치 프로그램을 다시 실행하고 **서버 연결 설정**에서 지문을 확인합니다. 기존 `%APPDATA%\org.ctalk\server.json`과 수동 CA 설정을 사용하는 PC는 건너뛰기를 선택해 기존 설정을 유지할 수 있습니다.

Windows 10/11 x64와 WebView2 Runtime이 필요합니다. 설치 프로그램은 Runtime이 없을 때 인터넷으로 내려받습니다.

### 앱 업데이트

v0.2.2 이하를 사용 중이라면 최신 Windows 설치 파일을 한 번 실행합니다. 자동 업데이트 확인을 지원하는 첫 공개판은 v0.2.4입니다. 기존 서버 설정, 공개 CA와 로컬 캐시는 기존 위치에서 이어서 사용합니다.

C:Talk은 시작할 때와 실행 중 4시간마다 GitHub Releases에서 정식 Windows 버전을 확인합니다. 새 버전이 있으면 왼쪽 메뉴에 **업데이트**가 표시됩니다. **업데이트 설치**를 누르면 설치 파일의 서명과 버전을 검증하고 앱을 다시 엽니다. GitHub HTTPS에 접근할 수 없는 PC는 설치 파일을 전달받아 업데이트할 수 있습니다.

## Linux 서버

[Linux 서버 v0.2.6](https://github.com/ChoongGhee/C-Talk-public/releases/tag/v0.2.6)의 `ctalk-server-0.2.6-linux-x86_64.tar.gz`를 풀고 [Linux 배포 문서](../deploy/linux/README.md)에 따라 설치합니다. Ubuntu 16.04에서도 같은 바이너리를 사용하며 기존 Windows v0.2.5 클라이언트와 호환됩니다.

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

1. `apps/desktop/src-tauri/tauri.conf.json`, `apps/desktop/src-tauri/Cargo.toml`, `apps/desktop/package.json`의 클라이언트 버전을 맞춥니다. Cargo 버전 변경 후 `cargo check -p ctalk-desktop`으로 lockfile을 갱신합니다.
2. 릴리스 호스트에서 `TAURI_SIGNING_PRIVATE_KEY`에 전용 업데이트 서명키 파일 경로를 설정합니다. Windows의 기본 경로는 `%LOCALAPPDATA%\CTalkReleaseSigning\ctalk-public.key`입니다. 암호가 있는 키는 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`도 설정합니다. 서명키는 보호된 저장소에 백업하고 저장소와 릴리스에는 공개키만 포함합니다.
3. `powershell -NoProfile -File scripts/build-windows-release.ps1 -SignedUpdate`를 실행합니다. `outputs/v<버전>-public/`에 설치 파일, `.sig`, `latest.json`이 생성됩니다.
4. 빌드한 커밋에 `v<버전>` 태그를 붙이고, GitHub Release 초안에 세 파일을 올립니다. 파일명과 태그가 `latest.json`과 일치하는지 확인하고 정식 릴리스로 게시합니다. 업데이트는 최신 정식 릴리스에서 이 매니페스트를 읽으므로, 정식 Windows 배포에는 항상 세 파일을 함께 게시합니다.
