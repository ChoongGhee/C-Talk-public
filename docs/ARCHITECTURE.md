# 아키텍처

[프로젝트 개요](../README.md) · [설계와 알고리즘](DESIGN.md) · [실행 및 빌드](RUN.md)

## 모듈과 책임

```mermaid
flowchart TB
    React["apps/desktop/src<br/>입력 · 화면 · UI 상태"] -->|IPC| Tauri["apps/desktop/src-tauri<br/>명령 연결 · Windows 기능"]
    Tauri --> Native["crates/ctalk-client<br/>세션 · 전송 · 동기화"]
    Native --> SQLite[("계정별 SQLite")]
    Native --> Contract["crates/ctalk-protocol<br/>요청 · 이벤트 · ACK"]
    Native <-->|REST · WebSocket| Server["crates/ctalk-server<br/>인증 · 방 · 메시지 · 검색"]
    Server --> Contract
    Server --> Pg[("PostgreSQL")]
    Native <-->|로컬 데모| Fixture["crates/ctalk-test-server<br/>합성 계정 · 임시 데이터"]
    Fixture --> Contract
```

- **React**는 방을 선택하고 SQLite 조회 결과와 갱신을 표시합니다. 서버 접속과 DB 쓰기는 Rust가 맡습니다.
- **Tauri**는 IPC와 창·트레이·알림을 연결합니다. 채팅방을 바꾸거나 창을 숨겨도 로그인 세션의 수신 작업은 계속 실행됩니다.
- **Rust 서버**는 요청자의 세션과 방 멤버십을 검증합니다. PostgreSQL이 메시지와 동기화 이벤트의 원본입니다.
- **로컬 데모**는 같은 계약을 쓰는 테스트 서버에 두 앱을 연결합니다. 실제 서버의 PostgreSQL 스키마와 인증 코드는 `ctalk-server`에서 확인할 수 있습니다.

## 메시지 한 건의 흐름

```mermaid
sequenceDiagram
    participant A as 발신자 앱
    participant S as 서버
    participant P as PostgreSQL
    participant B as 수신자 Rust
    participant L as SQLite
    participant V as 수신자 화면

    A->>A: 메시지를 Pending으로 표시
    A->>S: WebSocket 메시지 명령과 commandId
    S->>S: 세션·방 권한 확인
    S->>P: 메시지·이벤트·처리 결과를 같은 트랜잭션으로 저장
    P-->>S: Commit
    S-->>A: ACK
    S-->>B: 방 이벤트
    B->>L: 이벤트와 동기화 위치를 함께 저장
    L-->>V: Commit 이후 화면 갱신
```

코드에서 따라가기 · [UI 상태](../apps/desktop/src/messenger/store.ts) → [Tauri 명령](../apps/desktop/src-tauri/src/main.rs) → [클라이언트](../crates/ctalk-client/src/lib.rs) → [서버 명령](../crates/ctalk-server/src/messaging.rs)
