# 채팅 첨부파일 저장소와 전송 계약

## 대화형 설정

C:Talk Linux 서버에서 배포 패키지를 푼 뒤 실행한다.

```sh
sudo sh deploy/linux/manage.sh setup-attachments
```

SMB 공유 경로(`//server/share` 또는 Windows에서 보는 `\\server\share`), Linux 마운트 경로, 쓰기가 가능한 SMB 계정·비밀번호를 입력한다. 도메인을 쓰지 않으면 Enter로 건너뛴다. 마운트 경로 기본값은 `/srv/ctalk/attachments`다. 공유에는 SMB 3.0을 사용한다. 클라이언트는 기존 C:Talk 서버 주소로 연결한다.

스크립트는 임시 마운트에서 쓰기 권한을 확인한 뒤 systemd 마운트, C:Talk 환경 파일, 서비스 설정을 적용하고 서버를 재시작한다. 인증 정보는 Linux 서버의 `/etc/ctalk/smb-managed.credentials`에 root 전용으로 저장한다. 기존 수동 마운트를 사용하는 서버는 그 설정을 계속 사용할 수 있다. 스크립트로 전환할 때는 기존 마운트와 겹치지 않는 전용 경로를 고른다.

## 수동 설정

1. C:Talk Linux 서버에 CIFS 마운트 도구를 준비한다. 첨부 전용 공유를 사용하고 공유 ACL에서 C:Talk 전용 SMB 계정과 백업 운영 계정에 필요한 권한을 부여한다. 클라이언트는 C:Talk HTTPS를 통해 원본에 접근한다. [mount.cifs 매뉴얼](https://man7.org/linux/man-pages/man8/mount.cifs.8.html)
2. 승인된 SMB 계정과 비밀번호는 서버의 `/etc/ctalk/smb.credentials`에 `username=…`, `password=…` 형식으로 저장한다. 필요한 경우 `domain=…`을 추가한다. 소유권은 `root:root`, 권한은 `0600`을 사용한다. 메신저 서비스에는 마운트 경로를 전달한다.
3. 첫 설정에서 마운트하기 전에 `sudo install -d -m 0755 /srv/ctalk`와 `sudo mkdir -m 0000 /srv/ctalk/attachments`로 경로를 만든다. 하위 마운트 지점은 마운트가 없을 때 `ctalk` 사용자가 쓸 수 없게 유지한다. `/etc/fstab`에 실제 공유 주소를 사용해 CIFS 항목을 추가한다. 아래는 SMB 3.0 예시다.

```fstab
//files.example.test/ctalk-files /srv/ctalk/attachments cifs credentials=/etc/ctalk/smb.credentials,vers=3.0,uid=ctalk,gid=ctalk,forceuid,forcegid,file_mode=0600,dir_mode=0700,nosuid,nodev,noexec,_netdev,nofail 0 0
```

4. `sudo mount /srv/ctalk/attachments`로 마운트하고 `findmnt --target /srv/ctalk/attachments`와 `sudo -u ctalk test -w /srv/ctalk/attachments`로 유형과 쓰기 권한을 확인한다. `/etc/ctalk/server.env`에 `CTALK_ATTACHMENT_DIR=/srv/ctalk/attachments`를 추가한다.
5. `sudo systemctl edit ctalk-server`로 아래 내용을 적용한다. systemd 229에서는 `ReadWritePaths=`를 `ReadWriteDirectories=`로 바꾼다. `sudo systemctl daemon-reload`와 `sudo systemctl restart ctalk-server`로 반영한다. [systemd 마운트 단위](https://freedesktop.org/software/systemd/man/latest/systemd.mount.html) · [systemd 229 실행 설정](https://github.com/systemd/systemd/blob/v229/man/systemd.exec.xml)

```ini
[Unit]
Wants=srv-ctalk-attachments.mount
After=srv-ctalk-attachments.mount

[Service]
ReadWritePaths=/srv/ctalk/attachments
```

첨부 기능은 `CTALK_ATTACHMENT_DIR`를 지정할 때 활성화된다. PostgreSQL 메타데이터와 SMB 원본은 같은 복구 시점 기준으로 백업한다. 삭제된 메시지의 다운로드 권한은 즉시 종료되며 원본 보존과 물리 삭제는 운영 정책을 따른다. 강제 종료나 DB 커밋 결과 유실 뒤에는 연결되지 않은 UUID 파일이 남을 수 있으므로 공유 운영 정책에서 보존 및 정리 절차를 정한다.

## 앱 전송 계약

요청은 기존 세션의 Bearer 인증을 사용한다. 주소는 `/api/v1/rooms/{roomId}/attachments/{attachmentId}`이며 `attachmentId`는 클라이언트가 생성한 UUID v4다.

| 요청 | 동작 |
| --- | --- |
| `PUT` | `name`과 `sizeBytes`를 쿼리로 보내고 본문에는 파일 원본을 스트리밍한다. 한 파일은 1 GiB 미만이며 파일명은 UTF-8 255바이트 이하다. 처음 저장하면 201, 동일한 ID·방·계정·이름·크기·바이트를 재전송하면 200으로 `AttachmentView`를 돌려준다. 수신 전후 방 참여 권한을 확인한다. |
| `GET` | 현재 방 참여자가 게시된 첨부를 내려받는다. `Content-Length`와 UTF-8 파일명을 제공한다. PNG·JPEG·GIF·WebP는 파일 헤더로 분류하고 나머지는 일반 바이너리로 제공한다. |
| `DELETE` | 업로드한 계정이 게시 전 첨부 초안을 삭제한다. 성공 응답은 204다. |

```mermaid
sequenceDiagram
    participant C as 클라이언트
    participant S as C:Talk 서버
    participant F as SMB 저장소
    participant D as PostgreSQL
    C->>S: HTTPS PUT (파일 원본)
    S->>F: UUID 경로에 스트리밍 저장
    S->>D: 완료된 첨부 메타데이터 등록
    S-->>C: AttachmentView
    C->>S: message.create (attachmentIds)
    S->>D: 메시지·첨부 연결·이벤트를 같은 트랜잭션으로 기록
    S-->>C: ACK와 채팅방 이벤트
```

- `message.create`로 같은 방·업로더·현재 참여 이력의 게시 전 첨부를 최대 10개 연결한다. 첨부만 보내려면 `text: ""`를 지정한다. 방이 없는 1:1 대화에서는 발송 시 `room.create`(direct)로 대상 방을 확보한 뒤 첨부를 올린다.
- 진행률은 업로드의 보낸 바이트와 `sizeBytes`, 다운로드의 읽은 바이트와 `Content-Length`로 계산한다. 서버 동시 전송 한도는 업로드 4건과 다운로드 8건이다. 재시도는 같은 첨부 ID로 처음부터 전송한다. 분할 업로드와 중단 지점 재개는 후속 범위다.
- 이력 내보내기는 첨부 메타데이터를 포함한다. 파일만 들어 있는 메시지에는 파일명을 텍스트로 남겨 기존 가져오기 형식으로 읽을 수 있게 한다.

Windows 앱에서 작성창의 첨부 버튼, 파일 끌어놓기 또는 `Ctrl+V` 이미지 붙여넣기를 사용한다. 전송이 실패하면 작성창에서 다시 시도할 수 있다. PNG·JPEG·GIF·WebP는 12 MiB까지 미리보기와 원본 크기 뷰어를 지원한다. 앱 환경설정에서 다운로드 폴더를 바꿀 수 있다. 다운로드가 끝난 파일은 기본 프로그램으로 열 수 있으며 같은 이름의 기존 파일은 보존한다. WebView2가 재생할 수 있는 MP4·WebM은 앱에서 재생할 수 있다. 큰 영상은 임시 파일에 전송이 끝난 뒤 재생하며, 닫으면 임시 파일을 정리한다.

## 커스텀 이모지

커스텀 이모지와 커스텀 GIF는 기존 첨부 저장소를 함께 사용한다. 로그인한 사용자는 이모지 선택기의 **커스텀 → 이모지 등록**에서 PNG·GIF·WebP를 공용 이모지 카탈로그에 추가할 수 있다. 이모지는 서버당 최대 128개, 파일당 최대 256 KiB이며 원본 비율로 표시된다.

공용 GIF 카탈로그는 GIF 원본만 허용한다. 서버당 최대 64개, 파일당 최대 4 MiB로 전체 등록 파일 용량은 최대 256 MiB다. GIF 메시지는 등록 파일을 공유하며 일반 첨부파일과 같은 방 접근 권한을 적용한다. 두 카탈로그의 디코딩 안전 한도는 캔버스 8,388,608픽셀로, RGBA 한 프레임이 약 32 MiB인 크기다.

이미 등록된 이름은 카탈로그 내에서 변경하거나 덮어쓸 수 없다. 서버를 백업하거나 옮길 때 PostgreSQL과 첨부 저장소를 함께 복사한다.

Windows에서 GIF를 붙여넣으면 클립보드에 있는 GIF 원본을 우선한다. Windows에서 직접 읽는 GIF는 12 MiB까지 지원한다. 복사한 앱이 정적 이미지만 제공하면 정적 이미지로 첨부되므로 애니메이션을 보내려면 원본 GIF 파일을 첨부한다.
