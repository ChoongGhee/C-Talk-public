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
    Native <-->|개발 검증| Fixture["crates/ctalk-test-server<br/>합성 계정 · 임시 데이터"]
    Fixture --> Contract
```

- **React**는 방을 선택하고 SQLite 조회 결과와 갱신을 표시합니다. 서버 접속과 DB 쓰기는 Rust가 맡습니다.
- **Tauri**는 IPC와 창·트레이·알림을 연결합니다. 채팅방을 바꾸거나 창을 숨겨도 로그인 세션의 수신 작업은 계속 실행됩니다.
- **Rust 서버**는 요청자의 세션과 방 멤버십을 검증합니다. PostgreSQL이 메시지와 동기화 이벤트의 원본입니다.
- **개발 검증**에는 같은 계약을 쓰는 테스트 서버를 사용합니다. PostgreSQL 스키마와 인증 코드는 `ctalk-server`에서 확인할 수 있습니다.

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

## 공지와 Thread

```mermaid
flowchart LR
    A[공지 UUID] --> T[Thread]
    T --> M[댓글 순번과 작성자]
    T --> R[참여 이력별 읽음 위치]
    M --> E[방 이벤트의 threadChange]
    E --> C[(계정별 SQLite)]
    T -->|이전 댓글 조회| P[50건 단위 페이지]
```

- 첫 댓글을 등록할 때 같은 트랜잭션에서 Thread를 생성합니다. 한 방의 같은 대상에는 Thread가 하나만 존재합니다. 현재 지원하는 대상은 공지이며, 고정 해제 후에도 원래 공지 UUID와 대화가 유지됩니다.
- `thread.message.create`는 대상의 종류와 ID를 받습니다. `thread.message.edit`과 `thread.message.delete`는 Thread ID와 댓글 ID를 받습니다. 서버가 방 참여 여부를 확인하며 작성자만 수정·삭제합니다. 재시도는 같은 명령 ID를 사용합니다.
- 변경은 `room.updated`의 선택 필드 `threadChange`로 전달됩니다. 방 이벤트 커서만 전진합니다. 일반 메시지 순번·읽음 수는 그대로 유지됩니다. 삭제한 댓글은 순번과 삭제 시각을 남기고 본문을 비웁니다. 댓글 수는 삭제 항목을 제외합니다.
- `thread.read.advance`는 본인의 해당 Thread 읽음 위치만 앞으로 옮깁니다. 방을 나가면 읽음 위치가 초기화됩니다. 댓글 알림과 구독 기능은 제공하지 않습니다.
- `GET /api/v1/rooms/{roomId}/threads/announcement/{id}`는 현재 참여자의 읽음 위치와 최근 50개 항목을 반환합니다. Thread가 없으면 `null`입니다. 응답의 `nextBefore`를 다음 조회의 `before`로 지정합니다. 앱의 `native_thread_page`에서 `cached: true`는 로컬 최신 페이지 전용입니다. 캐시가 없거나 불완전하면 서버에 다시 조회해야 합니다.
- PostgreSQL [0021](../crates/ctalk-server/migrations/0021_threads.sql)과 SQLite [스키마 4](../crates/ctalk-client/src/storage/threads.sql)를 사용합니다. 방별 최근 Thread 32개, Thread별 최신 50개 항목을 캐시합니다. 방 재동기화에서 이벤트 구간을 건너뛰면 해당 캐시를 비웁니다. 스키마 3까지만 지원하는 구형 앱은 업그레이드된 캐시를 열 수 없습니다.
- 합성 계정용 간이 시험 서버는 Thread를 제공하지 않습니다. [통합 테스트](../crates/ctalk-server/src/tests/messaging/threads.rs)는 격리된 PostgreSQL과 실제 서버의 TLS 및 WebSocket 경로를 사용합니다.

## 대화 이력 가져오기와 시간순 조회

```mermaid
flowchart LR
  File[Dooray / Hiworks] --> Map[계정 매핑과 초대 대상 확인]
  Map --> Tx[방 권한 확인 및 중복 제거]
  Tx --> PG[(원본 작성 시각과 신규 순번 저장)]
  PG --> Sync[방 목록 갱신 후 스냅샷 동기화]
  Sync --> Cache[(SQLite)] --> Timeline[작성 시각순 대화]
```

- 이름이 유일하면 이전 이메일 주소가 바뀌어도 연결할 수 있다. 동명이인은 계정을 직접 확인한다. 새 그룹이나 방장이 관리하는 그룹에서만 확인한 작성자를 초대하며 기존 대화가 공유된다.
- 서버를 먼저 갱신한다. 기존 요청은 초대 목록 없이 동작한다. 가져온 이력이 있는 방은 `importCount`가 바뀔 때 최신 구간을 다시 받는다. `chronological=true` 조회는 방 안에서 순번으로 기준 메시지를 찾고 UTC 밀리초와 순번으로 앞뒤를 정한다. 연속 순번 범위는 선언하지 않는다.
- 기존 메시지 및 이벤트 순번은 유지한다. 과거 이력 행으로 읽음 위치를 전진시키지 않는다. 기존 미연결 작성자를 일괄 변경하지 않는다.

## 공지 상세와 댓글

```mermaid
flowchart LR
  Banner[공지 배너 / 이력] --> Detail[방 안의 공지 상세]
  Detail --> Create[Tracked Command]
  Create --> Thread[(공지 Thread)]
  Thread --> Sync[방 이벤트 동기화]
  Sync --> Detail
  Thread --> Count[공지 이력 댓글 수]
  Count --> Detail
```

- 공지 ID로 Thread를 조회하고 댓글을 등록한다. 고정 해제된 공지도 같은 ID를 사용한다.
- 방 이벤트 커서가 갱신되면 열린 패널의 공지와 댓글을 다시 조회한다. 열린 이전 페이지의 수정·삭제도 반영한다.
- 공지 이력 응답의 선택 필드 `commentCount`에는 삭제된 댓글을 제외한 개수가 들어간다. 구버전 서버에는 기존 공지 상세를 표시하고 댓글 작성은 지원하지 않는다.

## 대화방 파일 드롭

```mermaid
flowchart LR
  Drop[대화 이력 / 입력창] --> Validate[첨부 파일 검증]
  Validate --> Draft[대화별 첨부 대기 목록]
  Validate --> Notice[일시적인 검증 안내]
  Draft --> Send[보내기 / 기존 업로드 파이프라인]
  Send --> Retry[전송 실패 및 재시도]
```

- 드롭 이벤트는 대화 영역에서 한 번 처리한다. 대화방 목록과 참여자 패널은 첨부 대상에서 제외한다.
- 검증 안내는 6초 후 또는 닫기 선택 시 사라진다. 전송 실패와 재시도 상태는 첨부 대기 목록에서 관리한다.
- 파일 선택과 비동기 GIF 읽기 결과는 완료할 때 시작 계정과 대화 세대를 확인한다.

## 복수 선택 투표

```mermaid
flowchart LR
  UI[선택 / 해제] --> Command[poll.choice.set]
  Command --> DB[(PostgreSQL)]
  DB --> View[MessageUpdated]
  View --> Cache[(SQLite 메시지)]
  Cache --> UI
  DB --> Own[본인 선택 조회]
  Own --> UI
```

- 서버에 0023 마이그레이션을 적용하고 클라이언트를 갱신한다. 기존 투표는 단일 선택이다. 방 정보의 `multiplePolls`가 참이면 복수 선택 생성을 제공한다.
- `poll.create.multiple`의 `anonymous`로 공개 범위를 선택한다. `poll.choice.set`은 항목 ID와 목표 상태를 받으며 ID가 null이고 active가 false이면 모두 취소한다. 단일 선택은 기존 명령을 사용한다.
- 참여자 수는 사용자 ID별로 한 번씩 집계한다. 항목 비율의 분모는 참여자 수다. 익명 투표 결과 이벤트에서는 투표자와 명령 ID를 제외하고 본인 선택은 인증된 본인의 `poll/votes` 조회로 복구한다.
