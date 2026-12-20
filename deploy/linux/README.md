# 서버 관리자 안내

[릴리즈 목록](https://github.com/ChoongGhee/C-Talk-public/releases)에서 Linux 서버 패키지가 포함된 버전을 확인하세요. Windows 전용 업데이트에는 서버 패키지가 없을 수 있습니다.

- `ctalk-server-…-linux-x86_64.tar.gz`를 풀고 패키지 안의 `deploy/linux/README.md`에서 해당 버전의 설치 절차를 확인하세요.
- 업그레이드 전에는 대화 데이터, 설정, 인증서와 첨부파일을 백업하고 복구 절차를 확인하세요.
- 설치 후 사용자에게 서버 주소, 포트와 인증서 지문을 신뢰할 수 있는 별도 경로로 전달하세요.

## Ubuntu 16.04에서 외부 PostgreSQL 연결

기본 제공되는 PostgreSQL 9.5는 사용하지 마세요. 서버 패키지의 외부 데이터베이스 연결 안내에 따라 지원되는 PostgreSQL 15 이상을 준비하고 C:Talk 서버에서만 접속을 허용하세요.

[첨부파일 설정](attachments.md) · [Windows 설치 안내](../../docs/RUN.md)
