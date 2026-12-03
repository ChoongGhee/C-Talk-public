# PostgreSQL 백업 및 복구

백업에는 메시지와 계정·세션 정보가 들어간다. 승인된 접근 제한 저장소에 보관하고 보관 기간과 외부 반출은 조직 정책을 따른다. TLS 키와 `/etc/ctalk/server.env`, `/etc/ctalk/pgpass`는 별도 비밀 저장소에 보관한다. 백업과 함께 서버 소스 커밋과 PostgreSQL 메이저 버전을 기록한다.

## 백업

아래 명령은 운영 DB에 대한 백업 권한이 있는 계정으로 실행한다. PostgreSQL 서버의 메이저 버전과 같은 클라이언트 도구를 사용한다. 무인 실행 시에는 접근 권한 `0600`인 PostgreSQL 암호 파일을 사용한다. [PostgreSQL 비밀번호 파일](https://www.postgresql.org/docs/17/libpq-pgpass.html)

```sh
umask 077
backup_dir=$(mktemp -d /var/backups/ctalk/backup.XXXXXXXX)
pg_dump --host=127.0.0.1 --username=ctalk --format=custom \
  --file="$backup_dir/ctalk.dump" ctalk &&
pg_restore --list "$backup_dir/ctalk.dump" >/dev/null &&
(cd "$backup_dir" && sha256sum ctalk.dump > SHA256SUMS.txt)
```

`/var/backups/ctalk`는 백업을 수행하는 OS 계정만 쓰고 읽을 수 있게 사전에 만든다. 명령이 모두 성공한 백업 디렉터리를 승인된 보관소로 복사한다. [pg_dump](https://www.postgresql.org/docs/17/app-pgdump.html)

## 빈 DB에 복구하고 검증

백업 디렉터리에서 체크섬을 확인한다. 관리자가 새 DB를 생성하고 서비스 계정을 소유자로 지정한다. 복구 대상은 예제의 `ctalk_restore`처럼 현재 서비스 DB와 다른 빈 DB를 사용한다.

```sh
sha256sum -c SHA256SUMS.txt &&
sudo -u postgres createdb --owner=ctalk ctalk_restore &&
sudo -u postgres psql -d postgres -v ON_ERROR_STOP=1 \
  -c 'REVOKE CONNECT ON DATABASE ctalk_restore FROM PUBLIC;' &&
pg_restore --host=127.0.0.1 --username=ctalk --dbname=ctalk_restore \
  --no-owner --no-privileges --single-transaction --exit-on-error ctalk.dump
```

복구용 DB에 허용된 로컬 접속 규칙이 필요하다. 각 명령이 성공한 뒤 `_sqlx_migrations`, `users`, `rooms`, `messages`, `room_events`의 건수와 최근 데이터 범위를 백업 시점과 대조한다. 격리된 시험 서버에서 백업과 호환되는 서버 버전으로 `/readyz`, 로그인, 이력 조회를 확인한다. [pg_restore](https://www.postgresql.org/docs/17/app-pgrestore.html)

운영 전환은 승인된 점검 시간에 수행한다. 운영 서비스를 중지하고 기존 DB를 보존한 뒤, 복구된 DB에서 기존 세션을 철회하고 `DATABASE_URL`과 `pgpass`의 DB 이름을 전환한다. 백업 이후 메시지는 복구본에 없을 수 있으므로 기존 클라이언트 캐시의 동기화 결과를 확인한 뒤 사용을 재개한다. 서비스가 복구본에 새 데이터를 받기 시작했다면, 기존 DB로 되돌리기 전에 그 변경분의 보존 방법을 결정한다.
