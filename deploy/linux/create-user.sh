#!/bin/sh
set -eu

if [ "$#" -ne 3 ] || [ "$(id -u)" -ne 0 ]; then
    printf 'Usage: sudo sh deploy/linux/create-user.sh LOGIN DISPLAY_NAME USER|ADMIN\n' >&2
    exit 2
fi

deploy_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$deploy_dir/setup.sh"
. "$deploy_dir/systemd.sh"
detect_systemd

set -- "$server" create-user "$@"
if [ "$systemd_major" -lt 240 ]; then
    db=$(database_url)
    exec runuser -u ctalk -- env "DATABASE_URL=$db" "PGPASSFILE=$passfile" "$@"
fi
if [ "$pgpass_mode" = credential ]; then
    set -- "--property=LoadCredential=postgres-pgpass:$passfile" "$@"
    passfile=/run/credentials/ctalk-bootstrap.service/postgres-pgpass
fi

exec systemd-run --unit=ctalk-bootstrap --wait --pty --collect \
    --property=User=ctalk --property=Group=ctalk --property=ProtectSystem=strict \
    --property=EnvironmentFile=/etc/ctalk/server.env \
    "--setenv=PGPASSFILE=$passfile" "$@"
