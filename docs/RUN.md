# 설치 및 빌드

[프로젝트 개요](../README.md) · [아키텍처](ARCHITECTURE.md)

## Windows 클라이언트

1. [최신 릴리스](https://github.com/ChoongGhee/C-Talk-public/releases/latest)에서 `CTalk-Setup-<버전>-x64.exe`를 내려받아 설치합니다.
2. [설정 예제](../client-config.example.json)를 `%APPDATA%\org.ctalk\server.json`에 저장하고 `serverUrl`을 사용할 서버의 HTTPS 주소로 변경합니다. 이전 공개판에서 옮길 때는 기존 설정 폴더의 `server.json`과 공개 CA 파일을 새 폴더에 복사합니다.
3. 서버가 사설 CA를 사용하면 공개 CA 파일을 `server.json`과 같은 폴더에 복사하고 파일명을 `caCertificate`에 지정합니다.
4. C:Talk을 실행해 서버에서 발급받은 계정으로 로그인합니다. 설정을 변경했다면 트레이에서 종료한 후 다시 실행합니다.

Windows 10/11 x64와 WebView2 Runtime이 필요합니다. 설치 프로그램은 Runtime이 없을 때 인터넷으로 내려받습니다.

## Linux 서버

최신 릴리스의 `ctalk-server-<버전>-linux-x86_64.tar.gz`를 풀고 [Linux 배포 문서](../deploy/linux/README.md)에 따라 설치합니다. 이미 통신 계약 v1을 사용하는 서버가 있다면 Windows 앱에서 기존 서버 주소를 사용할 수 있습니다.

## 소스에서 빌드

Windows에서는 Node.js와 pnpm, Rust MSVC, Visual Studio C++ 도구와 Windows SDK가 필요합니다.

```powershell
pnpm install --frozen-lockfile
pnpm build
powershell -NoProfile -File scripts/build-windows-release.ps1
```

Linux에서는 PostgreSQL이 있는 호스트에 서버를 네이티브 바이너리로 배포합니다.

```sh
cargo build --locked --release -p ctalk-server
```

서버 주소, TLS와 첫 계정 설정은 [Linux 배포 문서](../deploy/linux/README.md)를 따릅니다.
