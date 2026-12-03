# 실행 및 빌드

[프로젝트 개요](../README.md) · [아키텍처](ARCHITECTURE.md)

## Windows에서 바로 체험

1. [v0.2.0 릴리스](https://github.com/ChoongGhee/C-Talk-public/releases/tag/v0.2.0)에서 `CTalk-Portfolio-Demo-0.2.0-win-x64.zip`을 내려받아 풉니다.
2. `Start Demo.cmd`를 실행합니다. 로컬 HTTPS 서버와 서로 격리된 앱 창 두 개가 열립니다.
3. `alice`와 `bob`으로 각각 로그인합니다. 데모 비밀번호는 두 계정 모두 `ctalk-test`입니다.
4. 두 창에서 **연결 검증** 방을 선택하고 메시지를 보내거나, 입력창에서 `/poll`을 실행해 투표를 만듭니다.

- Windows 10/11 x64와 WebView2 Runtime이 필요합니다. 일반 설치 프로그램은 Runtime이 없을 때 인터넷으로 내려받습니다.
- 데모 서버는 루프백에서 실행되며 합성 데이터와 임시 파일을 사용합니다. 두 앱을 트레이에서 종료하면 데모 서버도 끝납니다.
- 서버와 연동하는 일반 설치본은 Windows 사용자 설정 폴더의 `org.ctalk.portfolio/server.json`에서 주소와 공개 CA를 읽습니다. [설정 예제](../client-config.example.json)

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

서버 주소, TLS와 첫 계정 설정은 [Linux 배포 문서](../deploy/linux/README.md)를 따릅니다. 테스트 서버의 데모 계정은 별도 바이너리에 정의되어 있습니다.
