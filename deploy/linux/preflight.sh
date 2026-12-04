check_pass() { printf 'PASS  %s\n' "$*"; }
check_warn() { printf 'WARN  %s\n' "$*"; }
check_fail() { fail "FAIL  $*"; }

local_postgres_major() {
    if command -v pg_lsclusters >/dev/null 2>&1; then
        pg_lsclusters -h | awk '$3 == 5432 { sub(/\..*$/, "", $1); print $1; exit }'
    fi
}

preflight_database() {
    db=$(database_url "$environment_file")
    if [ -s "$passfile" ]; then
        db_version=$(check_database "$binary" "$db") ||
            check_fail 'PostgreSQL is unreachable or credentials were rejected. Check DATABASE_URL, pgpass and the DB service.'
        case "$db_version" in ''|*[!0-9]*) check_fail 'Could not read the PostgreSQL server version.' ;; esac
        [ "$db_version" -ge 120000 ] ||
            check_fail 'PostgreSQL 12+ compatibility floor. Provision a supported PostgreSQL 15+ instance and update the connection settings.'
        check_pass "PostgreSQL authenticated (server_version_num=$db_version)"
        if [ "$db_version" -lt 150000 ]; then
            check_warn 'Existing PostgreSQL 12–14 is accepted for upgrade compatibility. Plan a move to a supported version.'
        fi
        return
    fi
    [ "$db" = 'postgres://ctalk@127.0.0.1:5432/ctalk' ] ||
        check_fail 'Set the external PostgreSQL credentials in /etc/ctalk/pgpass (mode 0600).'
    major=$(local_postgres_major)
    if [ -z "$major" ] && command -v apt-cache >/dev/null 2>&1; then
        major=$(postgres_candidate)
    fi
    if [ -z "$major" ] || [ "$major" -lt 15 ]; then
        check_fail "New installs use supported PostgreSQL 15+. Local cluster/package: ${major:-unavailable}. Set DATABASE_URL and /etc/ctalk/pgpass for an existing supported PostgreSQL host. See deploy/linux/README.md."
    fi
    check_pass "PostgreSQL $major available for local bootstrap"
}

preflight() {
    for tool in systemctl sed tr awk grep timeout mktemp install runuser getent stat id uname hostname; do
        command -v "$tool" >/dev/null 2>&1 || check_fail "Required command missing: $tool."
    done
    [ "$(uname -m)" = x86_64 ] || check_fail 'Use the x86_64 Linux release on an x86_64 host.'
    os=$(sed -n 's/^PRETTY_NAME=//p' /etc/os-release 2>/dev/null | head -n 1)
    check_pass "${os:-Linux} x86_64, kernel $(uname -r)"
    libc=$(getconf GNU_LIBC_VERSION 2>/dev/null) || libc='not reported'
    check_pass "Host libc: $libc"
    detect_systemd || check_fail 'Check the active systemd manager.'
    check_pass "systemd $systemd_major ($pgpass_mode credential access)"
    if ! binary_version=$(timeout 10 "$binary" --version 2>&1); then
        printf '%s\n' "$binary_version" >&2
        check_fail 'Server binary cannot run. Use the static Linux x86_64 release.'
    fi
    case "$binary_version" in 'ctalk-server '*) check_pass "$binary_version" ;; *) check_fail 'Expected a C:Talk server binary.' ;; esac

    if ! timeout 3 getent hosts "$(hostname)" >/dev/null 2>&1; then
        check_warn 'Host name does not resolve. Compare hostname, /etc/hostname and /etc/hosts. Have the administrator correct the OS configuration.'
    else
        check_pass 'Host name resolves'
    fi
    for destination in "$config" "$server" /etc/systemd/system /var/lib/ctalk; do
        parent=$destination
        while [ ! -e "$parent" ]; do parent=${parent%/*}; done
        [ -w "$parent" ] || check_fail "Installation path is not writable: $parent"
    done
    if [ -L "$passfile" ] || { [ -e "$passfile" ] && [ ! -f "$passfile" ]; }; then
        check_fail "Expected a regular password file: $passfile"
    fi
    check_pass 'Installation paths and credential file type'
    [ -n "$hostname" ] || { check_warn 'Manual staging selected; TLS and PostgreSQL configuration required before start.'; return; }

    for tool in openssl curl; do
        command -v "$tool" >/dev/null 2>&1 || check_fail "Install the approved $tool package before automatic setup."
    done
    check_pass "$(openssl version); $(curl --version | head -n 1)"
    if command -v psql >/dev/null 2>&1; then
        check_pass "$(psql --version) (optional administration client)"
    else
        check_warn 'psql unavailable. A preconfigured PostgreSQL can be checked directly with the C:Talk server.'
    fi
    if [ -f "$config/server-host" ] && [ "$(cat "$config/server-host")" != "$hostname" ]; then
        check_fail 'The selected hostname differs from the existing server identity.'
    fi
    if command -v ss >/dev/null 2>&1 && sockets=$(ss -ltn); then
        if printf '%s\n' "$sockets" | awk -v port="$port" '$4 ~ (":" port "$") { busy=1 } END { exit !busy }'; then
            if [ -f "$config/server-host" ] && systemctl is-active --quiet "$service"; then
                check_warn "TCP $port is in use while the existing C:Talk service is active."
            else
                check_fail "TCP $port is already in use. Stop the conflicting service or select a different port."
            fi
        else
            check_pass "TCP $port is available"
        fi
    else
        check_warn 'Could not verify port occupancy with ss (iproute2).'
    fi
    preflight_database
}
