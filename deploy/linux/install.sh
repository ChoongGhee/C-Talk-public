#!/bin/sh
set -eu

if [ "$#" -lt 1 ] || [ ! -f "$1" ] || [ ! -x "$1" ]; then
    printf 'Usage: sudo sh deploy/linux/install.sh /path/to/ctalk-server [--host <DNS-or-IPv4> [bind-IPv4]]\n' >&2
    exit 2
fi

deploy_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$deploy_dir/setup.sh"
. "$deploy_dir/systemd.sh"
require_root
binary=$1
shift
hostname=
if [ "$#" -gt 0 ]; then
    [ "$1" = --host ] && [ "$#" -ge 2 ] && [ "$#" -le 3 ] || fail 'Use --host <DNS-or-IPv4> [bind-IPv4].'
    hostname=$2
    validate_host "$hostname"
    if [ "$san" = IP ]; then address=${3:-$hostname}; else address=${3:-127.0.0.1}; fi
    case "$address" in ''|*[!0-9.]*) fail 'Provide a bind IPv4 address.' ;; esac
fi
detect_systemd

passfile=/etc/ctalk/pgpass
if [ -L "$passfile" ] || { [ -e "$passfile" ] && [ ! -f "$passfile" ]; }; then
    printf 'Expected a regular password file at %s.\n' "$passfile" >&2
    exit 1
fi

unit=$(mktemp)
trap 'rm -f -- "$unit"' 0
if [ "$pgpass_mode" = credential ]; then
    owner=root
    cp -- "$deploy_dir/ctalk-server.service" "$unit"
else
    owner=ctalk
    sed -e '/^LoadCredential=/d' \
        -e "s#^Environment=PGPASSFILE=.*#Environment=PGPASSFILE=$passfile#" \
        "$deploy_dir/ctalk-server.service" > "$unit"
fi

getent group ctalk >/dev/null || groupadd --system ctalk
id -u ctalk >/dev/null 2>&1 || useradd --system --gid ctalk --no-create-home --shell /usr/sbin/nologin ctalk

install -d -o root -g ctalk -m 0750 /etc/ctalk /etc/ctalk/tls
install -d -o ctalk -g ctalk -m 0750 /var/lib/ctalk
if [ ! -e /etc/ctalk/server.env ]; then
    if [ -n "$hostname" ]; then
        sed "s/^CTALK_BIND=127.0.0.1:/CTALK_BIND=$address:/" "$deploy_dir/../../.env.example" > "$unit.env"
        install -o root -g root -m 0600 "$unit.env" /etc/ctalk/server.env
        rm -f -- "$unit.env"
    else
        install -o root -g root -m 0600 "$deploy_dir/../../.env.example" /etc/ctalk/server.env
    fi
fi
if [ -f "$passfile" ]; then
    chmod 0600 "$passfile"
    chown "$owner:$owner" "$passfile"
else
    install -o "$owner" -g "$owner" -m 0600 /dev/null "$passfile"
fi
if [ -n "$hostname" ]; then
    if [ -f "$config/server-host" ] && [ "$(cat "$config/server-host")" != "$hostname" ]; then
        fail 'This installation already uses a different server identity. See the deployment guide.'
    fi
    ensure_packages
    ensure_database
    prepare_tls "$hostname" install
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
    [ ! -f "$tls/server-ca.pem" ] || printf 'Public CA for Windows: %s\n' "$tls/server-ca.pem"
    printf 'Create the first account with: sudo sh %s/create-user.sh <login> "<display name>" ADMIN\n' "$deploy_dir"
else
    printf 'Set /etc/ctalk/server.env, /etc/ctalk/pgpass, and the TLS certificate and key before starting ctalk-server.\n'
fi
