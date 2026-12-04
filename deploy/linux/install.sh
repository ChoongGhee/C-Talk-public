#!/bin/sh
set -eu

if [ "$#" -lt 1 ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    printf 'Usage: sudo sh deploy/linux/install.sh /path/to/ctalk-server [--check] [--host <DNS-or-IPv4> [bind-IPv4] [--port <1-65535>]]\n' >&2
    exit 2
fi

deploy_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$deploy_dir/setup.sh"
. "$deploy_dir/systemd.sh"
. "$deploy_dir/preflight.sh"
require_root
binary=$(CDPATH= cd -- "$(dirname -- "$1")" && printf '%s/%s' "$(pwd)" "$(basename -- "$1")")
shift
check_only=no
if [ "${1:-}" = --check ]; then
    check_only=yes
    shift
fi
hostname=
address=
requested_port=
if [ "$#" -gt 0 ]; then
    [ "$1" = --host ] && [ "$#" -ge 2 ] || fail 'Use --host <DNS-or-IPv4> [bind-IPv4] [--port <port>].'
    hostname=$2
    validate_host "$hostname"
    shift 2
    if [ "$san" = IP ]; then address=$hostname; else address=127.0.0.1; fi
    case "${1:-}" in
        ''|--port) ;;
        *) address=$1; shift ;;
    esac
    validate_ipv4 "$address"
    if [ "$#" -ne 0 ]; then
        [ "$#" -eq 2 ] && [ "$1" = --port ] || fail 'Use --port <1-65535>.'
        requested_port=$2
        validate_port "$requested_port"
    fi
fi
environment_file=$config/server.env
if [ -f "$environment_file" ]; then
    bind=$(setting CTALK_BIND)
elif [ -n "$hostname" ]; then
    environment_file=$deploy_dir/../../.env.example
    bind=$address:${requested_port:-443}
else
    environment_file=$deploy_dir/../../.env.example
    bind=$(setting CTALK_BIND "$environment_file")
fi
port=${bind##*:}
validate_port "$port"
if [ -n "$requested_port" ] && [ "$port" -ne "$requested_port" ]; then
    fail 'The existing server.env defines the port. Edit CTALK_BIND to change it.'
fi
preflight
[ "$check_only" = no ] || exit 0

unit=$(mktemp)
trap 'rm -f -- "$unit" "$unit.env" "$unit.host"' 0
if [ "$pgpass_mode" = credential ]; then
    owner=root
    cp -- "$deploy_dir/ctalk-server.service" "$unit"
else
    owner=ctalk
    sed -e '/^LoadCredential=/d' \
        -e "s#^Environment=PGPASSFILE=.*#Environment=PGPASSFILE=$passfile#" \
        "$deploy_dir/ctalk-server.service" > "$unit"
fi
if [ "$systemd_major" -lt 240 ]; then
    sed -i 's/^Type=exec$/Type=simple/' "$unit"
fi
if [ "$systemd_major" -lt 232 ]; then
    sed -i 's/^ProtectSystem=strict$/ProtectSystem=full/' "$unit"
fi

getent group ctalk >/dev/null || groupadd --system ctalk
id -u ctalk >/dev/null 2>&1 || useradd --system --gid ctalk --no-create-home --shell /usr/sbin/nologin ctalk

install -d -o root -g ctalk -m 0750 /etc/ctalk /etc/ctalk/tls
install -d -o ctalk -g ctalk -m 0750 /var/lib/ctalk
if [ ! -e /etc/ctalk/server.env ]; then
    if [ -n "$hostname" ]; then
        sed "s/^CTALK_BIND=.*/CTALK_BIND=$address:${requested_port:-443}/" "$deploy_dir/../../.env.example" > "$unit.env"
        install -o root -g root -m 0600 "$unit.env" /etc/ctalk/server.env
        rm -f -- "$unit.env"
    else
        install -o root -g root -m 0600 "$deploy_dir/../../.env.example" /etc/ctalk/server.env
    fi
fi
if [ "$port" -lt 1024 ]; then
    sed -i '/^NoNewPrivileges=/a AmbientCapabilities=CAP_NET_BIND_SERVICE\nCapabilityBoundingSet=CAP_NET_BIND_SERVICE' "$unit"
fi
if [ -f "$passfile" ]; then
    chmod 0600 "$passfile"
    chown "$owner:$owner" "$passfile"
else
    install -o "$owner" -g "$owner" -m 0600 /dev/null "$passfile"
fi
if [ -n "$hostname" ]; then
    ensure_packages
    ensure_database "$binary"
    prepare_tls "$hostname" install "${bind%:*}"
    printf '%s\n' "$hostname" > "$unit.host"
    install -m 0600 "$unit.host" "$config/server-host"
    rm -f -- "$unit.host"
fi
install -D -o root -g root -m 0755 -- "$binary" "$server.next"
mv -f -- "$server.next" "$server"
install -D -o root -g root -m 0644 "$unit" /etc/systemd/system/ctalk-server.service
systemctl daemon-reload

printf 'Configured systemd %s with %s PostgreSQL credential access.\n' "$systemd_major" "$pgpass_mode"
if [ -n "$hostname" ]; then
    systemctl enable "$service"
    systemctl restart "$service"
    readiness || fail 'HTTPS readiness failed. Check journalctl -u ctalk-server -n 30.'
    printf 'Confirm this server certificate fingerprint in C:Talk:\n'
    openssl x509 -in "$(setting CTALK_TLS_CERT)" -noout -sha256 -fingerprint
    printf 'Create the first account with: sudo sh %s/create-user.sh <login> "<display name>" ADMIN\n' "$deploy_dir"
else
    printf 'Set /etc/ctalk/server.env, /etc/ctalk/pgpass, and the TLS certificate and key before starting ctalk-server.\n'
fi
