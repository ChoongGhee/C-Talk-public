# 설계와 알고리즘

[프로젝트 개요](../README.md) · [아키텍처](ARCHITECTURE.md)

## 수신과 저장을 분리한 이유

```mermaid
flowchart LR
    WS["WebSocket Receiver"] --> RX["수신 큐"]
    RX --> Apply["방별 순서 확인"]
    Apply --> Jobs["SQLite 작업 큐<br/>최대 4,096건"]
    Jobs --> Writer["전용 Writer 1개<br/>최대 20ms 또는 100건"]
    Writer --> Tx["SQLite WAL<br/>메시지와 Cursor를 같은 트랜잭션으로 저장"]
    Tx --> Notify["커밋 후 UI와 알림 갱신"]
```

- 디스크 쓰기를 네트워크 수신과 분리해 느린 저장이 화면 조작을 막는 구간을 줄였습니다.
- 읽기 연결을 분리해 SQLite에 쓰는 중에도 최근 대화를 조회합니다.
- 서버도 연결별로 송신 큐를 분리합니다. 밀린 연결에는 재동기화가 필요하다는 상태를 보내고 닫습니다.

[수신 처리](../crates/ctalk-client/src/sync.rs) · [SQLite Writer](../crates/ctalk-client/src/storage/mod.rs) · [서버 송신 큐](../crates/ctalk-server/src/socket.rs)

## 순서와 중복 처리

```mermaid
flowchart TD
    Receive["실시간 이벤트 또는 Batch Sync"] --> Check{"현재 방의 Cursor와 비교"}
    Check -->|이미 적용됨| Skip["건너뜀"]
    Check -->|다음 순번| Apply["이벤트 저장과 Cursor 갱신"]
    Check -->|순번 누락| Batch["놓친 이벤트 조회"]
    Batch -->|이력 사용 가능| Receive
    Batch -->|Cursor 만료| Snap["방 Snapshot 적용"]
```

- **Message Sequence**는 대화 표시 순서, **Event Sequence**는 수정·반응·읽음 등 변경의 적용 순서입니다.
- **Read Cursor**는 참여자가 실제로 확인한 위치입니다. 수신 위치와 읽음 위치를 별도로 저장합니다.
- 명령은 클라이언트가 만든 `commandId`로 구분합니다. 서버의 처리 결과를 확인할 수 없으면 같은 ID로 조회해 결과를 복구합니다.

[동기화 계약](../crates/ctalk-protocol/src/sync.rs) · [서버 동기화](../crates/ctalk-server/src/synchronization.rs) · [서버 스키마](../crates/ctalk-server/migrations/0002_messaging.sql)

## 로그인 수명주기

```mermaid
stateDiagram-v2
    [*] --> SignedOut
    SignedOut --> Connected: HTTPS 인증 성공과 WSS 연결
    Connected --> Connected: 세션 만료 전 갱신
    Connected --> Reconnecting: 네트워크 단절
    Reconnecting --> Connected: 같은 세션으로 재연결과 방 동기화
    Connected --> SignedOut: 로그아웃 또는 세션 종료 확정
    Reconnecting --> SignedOut: 세션 종료 확정
```

- 토큰 갱신은 Rust의 세션 작업에서 관리합니다. 일반 네트워크 오류는 재시도하고 서버가 만료·철회를 확정하면 로그인 화면으로 돌아갑니다.
- 서버는 비밀번호 해시와 세션 토큰의 다이제스트를 저장합니다. 요청 시 세션과 작업별 권한을 검사합니다.

[클라이언트 세션](../crates/ctalk-client/src/lib.rs) · [서버 인증](../crates/ctalk-server/src/auth.rs)
