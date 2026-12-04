# C:Talk

작은 팀이 Windows에서 사용할 수 있는 메신저를 설계하고 구현한 프로젝트입니다. 서버 연결이 끊겨도 최근 대화를 읽을 수 있고, 창을 닫아 트레이로 내려도 메시지를 받습니다. 다시 연결되면 채팅방별로 놓친 변경을 가져옵니다.

[**Windows 설치**](https://github.com/ChoongGhee/C-Talk-public/releases/latest) · [**Linux 서버 다운로드**](https://github.com/ChoongGhee/C-Talk-public/releases/tag/v0.2.6) · [설치 및 빌드](docs/RUN.md) · [연결 및 로그 진단](docs/DIAGNOSTICS.md) · [아키텍처](docs/ARCHITECTURE.md) · [설계와 알고리즘](docs/DESIGN.md)

## 구현한 기능

- **대화** · 1:1, 그룹, 나와 대화하기, 메시지 수정·답장, 반응, 투표, 멘션
- **탐색** · 읽음·접속 상태, 현재 채팅방 검색, 검색 결과에서 과거 대화로 이동
- **Windows** · 시스템 트레이, 네이티브 알림, 자동 실행 설정, 진단 로그
- **운영** · 계정·방·세션 관리, 대화 이력 가져오기·내보내기

## 구조 한눈에 보기

```mermaid
flowchart LR
    UI["Windows 화면<br/>React · TypeScript"] <-->|Tauri IPC| Core["Rust 클라이언트<br/>연결 · 동기화 · 큐"]
    Core <-->|최근 대화와 위치| Cache[("SQLite")]
    Core <-->|HTTPS · WebSocket| Server["Rust 서버<br/>Axum · Tokio"]
    Server <-->|SQLx| DB[("PostgreSQL")]
```

| 고민한 문제 | 적용한 방식 |
| --- | --- |
| 방을 바꿀 때 서버 조회가 화면을 붙잡는 문제 | 로컬 SQLite를 먼저 표시하고, 변경 사항은 백그라운드에서 반영 |
| 수신이 몰릴 때 DB 쓰기가 UI를 밀어내는 문제 | 용량을 제한한 큐, 전용 SQLite 쓰기 스레드, 짧은 배치 트랜잭션 |
| 연결이 끊겨 ACK를 놓치는 문제 | 명령 ID로 서버 처리 결과를 확인하고, 방별 이벤트 위치로 누락분을 복구 |
| 느린 클라이언트가 다른 사용자까지 지연시키는 문제 | 연결마다 독립된 송신 큐를 두고, 밀린 연결은 재동기화 |

Windows 클라이언트는 HTTPS와 WebSocket을 통해 PostgreSQL 기반 C:Talk 서버에 연결합니다. 일반 파일 공유는 향후 범위입니다.
