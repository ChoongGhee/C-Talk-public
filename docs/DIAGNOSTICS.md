# 연결 및 로그 진단

[설치 및 설정](RUN.md) · [Linux 서버 관리](../deploy/linux/README.md)

## Windows에서 연결 실패 확인

1. 로그인 화면에서 **진단 로그 열기**를 선택합니다.
2. **네트워크 상세 진단**을 눌러 설정, DNS/IP, TCP, TLS, HTTP, 응답 파싱, 프로토콜 버전 결과를 확인합니다. 실패 이후 단계는 SKIP으로 표시됩니다.
3. **이 검사 로그**로 같은 Operation ID를 모읍니다. 실제 설정 경로, 접속 주소, CA 경로를 보려면 **로컬 세부정보 표시 및 내보내기**를 선택합니다.
4. 공유할 때는 로컬 세부정보를 끄고 이 실행을 JSONL, TXT, CSV 중 하나로 내보냅니다. 파일은 Windows 다운로드 폴더에 저장됩니다. 로그 보관 폴더는 진단 화면 하단에 표시됩니다.

상세 진단은 입력한 계정 없이 별도의 HTTPS 연결을 만들고 TLS 검증을 통과한 뒤 `GET /api/protocol`을 호출합니다. Windows v0.2.4부터 각 진단 단계의 제한 시간은 30초입니다. 여러 단계를 거치면 전체 검사 시간은 30초를 넘을 수 있으며, 상세 진단은 한 번에 하나만 실행됩니다. 일반 HTTPS 연결과 요청, 로그인 요청도 30초 제한을 사용합니다. 정규 요청에서 timeout만 확인되면 별도 검사 결과와 비교합니다.

## Linux의 서비스 로그 및 내보내기

배포 파일을 푼 폴더에서 다음 명령을 실행합니다.

```sh
sudo journalctl -u ctalk-server -n 100 --utc --no-pager
sudo sh deploy/linux/manage.sh export-logs
sudo sh deploy/linux/manage.sh export-logs --shared '30 minutes ago' now
```

기본 범위는 최근 1시간이며 최대 10,000줄을 조회합니다. 로그와 서비스·버전·DB 연결·인증서 메타데이터를 `/var/lib/ctalk/diagnostics/` 하위의 관리자 전용 폴더에 저장합니다. `--shared`를 지정하면 접속 주소, Listen 주소, SAN을 제외합니다. 수집 폴더에는 수동으로 관리하는 운영 자료가 남으므로 공유 및 보관 기간은 운영 정책에 맞춰 관리합니다. 필요 시 `server.env`의 `CTALK_LOG_LEVEL=DEBUG`를 설정하고 서비스를 재시작합니다.

## 두 로그를 함께 읽는 법

Windows 진단 창에서 **로그 불러오기**로 서버의 `server.jsonl`이나 다른 실행의 클라이언트 JSONL을 선택합니다. JSON이 포함된 journalctl 텍스트도 읽습니다. 필드가 정제된 최근 5,000건을 로컬 진단 로그와 나란히 표시합니다. 시간은 화면에서 로컬 시간으로 표시합니다.

| 단계 | 관측 근거 | 연계 방법 |
| --- | --- | --- |
| 설정, DNS, TCP, TLS | 클라이언트 검사 결과 | Run ID, Operation ID |
| TCP 수신, TLS 협상 | 서버가 받아들인 소켓의 수명주기 | Connection ID와 시각 |
| HTTP 핸들러 진입과 반환 | HTTP 수신, 완료, 실패, 취소 이벤트 | Request ID와 Connection ID |
| HTTP 응답 수신과 파싱 | 클라이언트가 받은 상태와 파싱 결과 | Request ID |
| WebSocket과 세션 | 업그레이드, 연결 준비, 종료 및 인증 상태 | Request ID와 Connection ID |

Request ID는 HTTP 헤더가 도착한 뒤에만 서버가 알 수 있습니다. 서버에 TCP 수신 로그가 없다면 접속 주소, 수신 대기 상태, 방화벽을 OS에서 확인합니다. SYN 유실이나 방화벽 DROP, 클라이언트의 구체적인 인증서 검증 원인은 서버 로그에서 확인할 수 없습니다. 서버의 HTTP 완료는 응답이 생성되었음을, 클라이언트의 HTTP 응답 수신은 응답이 도착했음을 나타냅니다.

```mermaid
sequenceDiagram
    participant UI as Windows 진단 창
    participant Client as Rust Core
    participant TLS as 서버 TCP / TLS
    participant HTTP as Axum
    UI->>Client: 상세 진단 (Operation ID)
    Client->>Client: 설정·CA 읽기 및 DNS 조회
    Client->>TLS: TCP 연결 및 TLS 검증
    Note over TLS: Connection ID 부여
    Client->>HTTP: GET /api/protocol (Request ID)
    Note over HTTP: 두 ID를 HTTP 로그에 기록
    HTTP-->>Client: 응답 및 Request ID
    Client->>Client: 응답 파싱 및 버전 검사
    Client-->>UI: 단계별 결과
```

## 재현

- 임시 프로필의 `server.json`과 공개 CA를 사용합니다. JSON을 잘못 쓰거나 CA 경로를 바꾸면 설정 단계에서 실패합니다. 해당 시나리오를 끝낸 후 정상 설정으로 복원합니다.
- 실험용 서버 주소에서 열려 있지 않은 Port는 TCP 실패, TCP만 받고 응답하지 않는 리스너는 TLS 제한 시간 초과, TLS에 성공하고 HTTP 응답만 보류하는 테스트 서버는 HTTP 제한 시간 초과로 나타납니다.
- 다른 CA, 주소와 SAN이 다른 인증서, 만료 인증서를 각각 준비해 TLS 결과를 비교합니다. 잘못된 본문과 호환되지 않는 프로토콜 버전은 응답 처리 단계에서 재현합니다.
- Linux 로그에서 `http_request_received`를 찾아 같은 Request ID의 완료 이벤트와 비교합니다. TCP/TLS 이벤트는 이에 연결된 Connection ID로 조회합니다.
- Windows에서 운영 계정 대신 시험 계정으로 로그인하여 세션 이벤트와 실제 메신저 화면 전환을 확인합니다.

개발 환경에서 `cargo test -p ctalk-test-server network_probe`와 `node --test apps/desktop/tests/diagnosticFiles.test.mts`로 연결 단계 및 오프라인 로그 파싱을 검증할 수 있습니다.

## 버전 호환성

v0.2.2의 서버·클라이언트는 기존 프로토콜 v1과 데이터베이스를 사용합니다. 클라이언트만 교체해도 상세 검사를 실행할 수 있습니다. Connection ID가 포함된 수신·TLS 이벤트 및 `export-logs`는 v0.2.2 서버와 배포 스크립트가 필요합니다. 기존 JSONL 클라이언트 내보내기와 서버 HTTP JSON 로그를 계속 읽을 수 있습니다.
