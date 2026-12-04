# Linux 서버 배포

Windows 클라이언트는 승인된 내부망의 서버 주소와 서비스 포트로 HTTPS와 WSS에 연결한다. PostgreSQL은 서버의 루프백에서만 수신한다. 설치가 끝난 서버는 GitHub나 인터넷에 연결하지 않아도 동작한다.

## 새 서버 자동 설치

배포 패키지를 푼 디렉터리에서 실행한다. `192.0.2.10`을 Windows 클라이언트가 접속할 실제 서버 IPv4로 바꾼다.

```sh
sudo sh deploy/linux/install.sh ./ctalk-server --host 192.0.2.10
sudo sh deploy/linux/create-user.sh initial-admin 'C:Talk 관리자' ADMIN
sudo sh deploy/linux/manage.sh status
```

신규 자동 설치는 HTTPS 443 포트를 사용한다. 충돌 시 `--host 192.0.2.10 --port 18443`처럼 지정한다. DNS 이름과 실제 bind IPv4를 함께 지정하면 새 인증서 SAN에 두 값을 넣는다. 신규 DNS 설치에서 bind IPv4를 생략하면 루프백을 사용한다.

자동 설치는 PostgreSQL 접속, TLS, systemd 서비스와 HTTPS 준비 상태를 확인한다. 서비스가 시작될 때 SQLx가 마이그레이션을 적용한다.

사내 CA를 사용하려면 그 CA가 서명한 서버 인증서와 개인키를 먼저 배치한다. 신뢰할 공개 CA는 `/etc/ctalk/tls/server-ca.pem`에 두거나 Linux 시스템 신뢰 체계를 사용한다. 기존 인증서가 없는 새 설치는 Private CA와 지정 주소를 SAN에 넣은 서버 인증서를 생성한다. `server-key.pem`과 `tls/private/ca-key.pem`은 서버에 보관한다.

설치와 갱신 완료 시 서버 인증서 지문을 표시한다. Windows 설치에서는 TLS 연결에서 이 인증서를 받아 비교하므로 운영자는 파일 대신 지문을 승인된 별도 채널로 전달한다. 기본 설치 경로의 인증서 지문은 다음과 같이 다시 확인할 수 있다.

```sh
sudo openssl x509 -in /etc/ctalk/tls/server-cert.pem -noout -sha256 -fingerprint
```

## 기존 서버 업그레이드

기존 DB, 계정, 서버 설정과 인증서를 재사용한다. IP로 접속 중인 서버는 기존 IP를 `--host`에 지정한다. 서버 인증서의 SAN에 그 IP가 있어야 한다.

v0.1.2의 자동 설치는 `/etc/ctalk/tls/server-ca.pem` 또는 Linux 시스템 신뢰 저장소를 사용해 기존 인증서 체인을 검사한다. 사설 CA를 사용하고 `unable to get local issuer certificate`가 표시되면, 기존 Windows 클라이언트에 배포한 것과 같은 공개 CA를 위 경로에 준비한다. 중간 인증기관이 있다면 서버 인증서 파일에 중간 인증서 체인도 포함한다. [OpenSSL 인증서 검증](https://docs.openssl.org/1.1.1/man1/verify/)

공개 CA 파일이 있어도 검증이 실패하면 발급 CA가 맞는지와 인증서 형식을 확인한다. 기존 CA에 `Basic Constraints` 같은 확장이 중복된 경우에는 정상 발급된 CA 체인을 준비한다. [RFC 5280의 인증서 확장 규칙](https://www.rfc-editor.org/rfc/rfc5280.html#section-4.1.2.9)

아래 예제는 공개 CA가 서버 인증서를 직접 서명한 배포용이다. `192.0.2.10`을 기존 접속 IP로 바꾸고, 인증서 경로가 다르면 `/etc/ctalk/server.env`의 `CTALK_TLS_CERT` 값을 사용한다.

```sh
sudo openssl verify -purpose sslserver -verify_ip 192.0.2.10 \
  -CAfile /etc/ctalk/tls/server-ca.pem /etc/ctalk/tls/server-cert.pem
```

`OK`가 나오면 백업한 뒤 동일한 IP로 설치한다. 이 과정에서 `server-host`가 기록되며 이후 버전은 `manage.sh update`로 올릴 수 있다.

```sh
sudo sh deploy/linux/manage.sh backup &&
sudo sh deploy/linux/install.sh ./ctalk-server --host 192.0.2.10
```

## 관리 명령

기존 C:Talk 사설 CA로 TLS 검증이 계속 실패하는 경우, 관리 도구의 복구 옵션으로 백업과 재발급을 한 번에 진행할 수 있다. 아래 IP를 기존 서버 인증서의 SAN에 기록된 실제 IPv4로 바꾼다.

```sh
sudo sh deploy/linux/manage.sh update ./ctalk-server --repair-private-ca 192.0.2.10
```

이 옵션은 기존 C:Talk 기본 TLS 경로를 쓰는 사설 CA 서버용이다. 먼저 DB·설정·이전 바이너리를 백업한다. 기존 인증서 검증이 실패하면 새 Private CA와 서버 인증서를 발급하고 새 바이너리 기동과 HTTPS 준비 상태를 확인한다. 유효한 인증서는 그대로 사용하므로 같은 명령을 다시 실행해도 CA를 재발급하지 않는다. CA가 교체되면 Windows가 사용하는 공개 `server-ca.pem`도 새 파일로 교체한 뒤 앱을 트레이에서 종료하고 다시 실행한다. 사내 CA가 서명한 인증서는 사내 발급 절차를 따른다.

| 관리 명령 | 용도 |
| --- | --- |
| `sudo sh deploy/linux/manage.sh status` | 서비스 상태 |
| `sudo sh deploy/linux/manage.sh start` / `stop` / `restart` | 서비스 제어 |
| `sudo sh deploy/linux/manage.sh logs` | 최근 로그 |
| `sudo sh deploy/linux/manage.sh backup` | DB, 설정, 이전 바이너리 백업 |
| `sudo sh deploy/linux/manage.sh renew-cert` | C:Talk Private CA로 발급한 인증서 갱신 |
| `sudo sh deploy/linux/manage.sh update ./ctalk-server` | 서비스를 멈추고 백업한 다음 새 바이너리·마이그레이션 적용 |

사내 CA 인증서는 해당 CA에서 갱신한다. 서버 주소를 변경할 때는 변경된 SAN을 포함한 인증서와 승인된 bind 설정을 적용하고, `/etc/ctalk/server-host`와 Windows의 배포 설정도 새 이름으로 갱신한다.

업데이트가 실패하면 서비스는 중지 상태로 남는다. `/var/backups/ctalk`에 출력된 백업의 바이너리·설정을 복원하고, 마이그레이션이 적용됐다면 [DB 복구 절차](backup-and-recovery.md)에 따라 빈 DB에 복원한 뒤 전환한다. 인증서 갱신에 실패하면 백업의 서버 인증서와 키를 함께 복원한 뒤 서비스를 재시작한다. 백업에는 자격 증명과 개인키가 포함되므로 접근을 제한한다.

폐쇄망은 PostgreSQL 서버·클라이언트, OpenSSL, curl 및 OS 의존성을 사내 패키지 저장소 또는 설치 이미지로 전달한다. 필수 패키지가 설치된 서버에서는 자동 설치에 인터넷이 필요 없다. 배포 바이너리를 사용하면 Rust 설치도 필요 없다.

## 빌드와 오프라인 전달

빌드 호스트에 Rust, C 컴파일러, 링커를 준비한다. 예를 들어 Debian·Ubuntu 계열의 빌드 호스트에서는 `sudo apt-get install build-essential ca-certificates`를 실행한다. 설치 스크립트는 실행 중인 systemd 240 이상에서 동작 방식을 버전에 맞게 선택한다. 배포용 바이너리는 대상과 같은 CPU 아키텍처와 배포판에서 만들고 `file target/release/ctalk-server`와 `ldd target/release/ctalk-server`로 형식과 동적 라이브러리를 확인한다.

```sh
cargo build --locked --release -p ctalk-server
sudo sh deploy/linux/install.sh target/release/ctalk-server
```

빌드 호스트만 인터넷에 접근할 수 있는 경우, 호환되는 Linux 바이너리와 같은 커밋의 소스 패키지를 승인된 매체로 전달한다. `git archive --format=tar.gz -o ctalk-server-source.tar.gz HEAD`로 추적 파일만 보관할 수 있다. 대상 호스트에서 오프라인 빌드하려면 인터넷 사용이 가능한 호스트에서 `cargo vendor --locked vendor`를 실행하고 출력된 Cargo 설정을 `.cargo/config.toml`에 반영한다. 소스와 `vendor/`를 함께 전달한 뒤 Rust·C 빌드 도구가 준비된 대상에서 `cargo build --offline --locked --release -p ctalk-server`를 실행한다. [Cargo vendor](https://doc.rust-lang.org/cargo/commands/cargo-vendor.html)

## PostgreSQL 초기화

배포판 도구로 PostgreSQL을 설치·초기화하고 부팅 시 시작하도록 설정한다. 예를 들어 Debian·Ubuntu에서는 `sudo apt-get install postgresql postgresql-client`와 `sudo systemctl enable --now postgresql`을 사용한다. PostgreSQL 관리자 권한으로 전용 로그인과 소유 DB를 만든다. 비밀번호는 대화형 입력으로 지정한다.

```sh
sudo -u postgres createuser --login --no-superuser --no-createdb --no-createrole --pwprompt ctalk
sudo -u postgres createdb --owner=ctalk ctalk
sudo -u postgres psql -d postgres -v ON_ERROR_STOP=1 -c 'REVOKE CONNECT ON DATABASE ctalk FROM PUBLIC;'
```

`SHOW config_file`과 `SHOW hba_file`로 해당 클러스터의 설정을 확인한다. `listen_addresses`는 전용 PoC 인스턴스에서 `localhost`로 유지한다. `pg_hba.conf`에는 `host ctalk ctalk 127.0.0.1/32 scram-sha-256` 규칙을 적용하고 먼저 일치하는 기존 규칙이 없는지 확인한다. Windows 클라이언트에 PostgreSQL 포트를 개방할 필요가 없다. [PostgreSQL 연결 설정](https://www.postgresql.org/docs/17/runtime-config-connection.html) · [접근 규칙](https://www.postgresql.org/docs/17/auth-pg-hba-conf.html)

## 외부 설정 및 TLS

설치 스크립트는 서비스 파일과 전용 Linux 계정을 준비한다. 기존 `/etc/ctalk/server.env`와 `/etc/ctalk/pgpass` 내용은 유지한다. 첫 설치에서는 설정 예제와 빈 비밀번호 파일을 만든다.

- `DATABASE_URL`에는 로컬 PostgreSQL 주소와 전용 역할을 지정한다. 비밀번호는 `host:port:database:user:password` 형식으로 `/etc/ctalk/pgpass`에 입력한다. 비밀번호 파일 권한은 두 방식 모두 `0600`이다. systemd 240~246에서는 `ctalk`가 소유한 파일을 직접 읽는다. systemd 247 이상에서는 `root` 소유의 파일을 systemd가 읽기 전용 자격 증명으로 제공한다. `/etc/ctalk/server.env`는 `root:root`와 `0600`을 유지한다. [PostgreSQL 비밀번호 파일](https://www.postgresql.org/docs/17/libpq-pgpass.html) · [systemd 자격 증명](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#Credentials)
- `CTALK_BIND`에는 승인된 서버 인터페이스 IP와 서비스 포트를 지정한다. 예제는 로컬 확인용 루프백 값이다. 승인된 클린룸 PC에서 이 서비스 포트에 접근할 수 있도록 대상 호스트의 방화벽 정책을 적용한다.
- `CTALK_SESSION_MAX_SECONDS`는 새 로그인 세션의 최대 수명을 초 단위로 정한다. 생략 시 43,200초(12시간)이며 300~604,800초 범위에서 설정할 수 있다. 실행 중인 클라이언트는 5분 갱신 창 안에서 같은 세션을 연장한다. 이미 발급된 세션은 발급 당시의 상한을 따른다.
- 서버 인증서와 중간 인증서 체인을 `CTALK_TLS_CERT` 위치에, 서버 키를 `CTALK_TLS_KEY` 위치에 둔다. 두 파일을 `root:ctalk`, 권한 `0640`으로 설치한다. 인증서 SAN에는 클라이언트가 접속하는 IP 또는 DNS 이름이 있어야 한다.
- Windows 설치 마법사의 **서버 연결 설정**에서 IP와 포트를 입력하고 지문을 확인한다. 기존 수동 CA 설정은 계속 사용할 수 있다. 서버 업데이트 시 기존 포트와 인증서는 유지되며 `renew-cert`로 서버 인증서를 교체한 뒤에는 Windows 설치 마법사에서 새 지문을 승인한다.

## 시작, 상태 확인 및 업데이트

PostgreSQL이 준비되면 초기 관리자를 만든다. CLI와 서버 시작 시 미적용 SQLx 마이그레이션이 순서대로 실행된다. 이후 일반 사용자는 CLI에서 `USER` 역할로 추가한다.

```sh
sudo sh deploy/linux/create-user.sh sample-admin 'Example Administrator' ADMIN
sudo systemd-analyze verify /etc/systemd/system/ctalk-server.service
sudo systemctl enable --now ctalk-server
sudo systemctl status ctalk-server
sudo journalctl -u ctalk-server -n 100 --no-pager
```

`/healthz`는 프로세스 응답을, `/readyz`는 DB 연결을 확인한다. 아래의 호스트명은 설치 환경의 인증서 SAN에 맞게 바꾼다. Windows 클라이언트에서 로그인한 후 채팅방에서 메시지 하나를 주고받아 WSS 연결도 확인한다.

```sh
curl --fail --show-error --cacert /path/to/ca.pem https://chat.example.invalid:18443/healthz
curl --fail --show-error --cacert /path/to/ca.pem https://chat.example.invalid:18443/readyz
```

프로세스 실패 시 systemd가 5초 뒤 재시작한다. 운영 로그는 journald에서 관리하고 해당 호스트의 보관 정책을 적용한다. 관리자 화면의 CPU·RAM은 호스트 값이며, 디스크는 서버 바이너리가 있는 파일시스템이다. DB가 별도 볼륨이면 DB 볼륨도 별도로 확인한다. 업데이트 전에는 DB를 백업하고 서비스를 중지한 뒤 설치 스크립트로 바이너리를 교체한다. 시작 후 두 상태 경로와 버전 호환을 확인한다. [systemd 서비스](https://www.freedesktop.org/software/systemd/man/latest/systemd.service.html)

### v0.1.0에서 업데이트

Ubuntu 20.04에서 `Unknown key name 'LoadCredential'` 또는 `%d` 관련 오류가 발생하면 `v0.1.1` 패키지를 풀고 아래를 실행한다. 설치 스크립트가 서비스 파일을 바꾸고 데몬 설정을 다시 읽는다. 기존 DB와 TLS 설정이 끝난 서버에는 기존 계정으로 로그인한다.

```sh
cd ctalk-0.1.1
cargo build --locked --release -p ctalk-server
sudo systemctl stop ctalk-server
sudo sh deploy/linux/install.sh target/release/ctalk-server
sudo systemctl enable --now ctalk-server
sudo systemctl status ctalk-server --no-pager
```
