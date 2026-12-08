#!/bin/sh
set -eu

deploy_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$deploy_dir/setup.sh"
require_root

backup() {
    for tool in pg_dump pg_restore; do
        if ! command -v "$tool" >/dev/null; then
            printf '%s\n' 'Install PostgreSQL backup tools matching the DB server major version, or back up on the DB host.' >&2
            return 1
        fi
    done
    umask 077
    install -d -m 0700 /var/backups/ctalk || return 1
    dir=$(mktemp -d /var/backups/ctalk/backup.XXXXXXXX) || return 1
    db=$(database_url) || return 1
    PGPASSFILE=$passfile pg_dump --no-password --format=custom --file="$dir/ctalk.dump" "$db" || return 1
    pg_restore --list "$dir/ctalk.dump" >/dev/null || return 1
    tar -C / -czf "$dir/config.tar.gz" etc/ctalk || return 1
    if [ -x "$server" ]; then cp -- "$server" "$dir/ctalk-server" || return 1; fi
    (cd "$dir" && sha256sum ./* > SHA256SUMS.txt) || return 1
    printf 'Backup: %s\n' "$dir"
}

export_logs() {
    shared=
    if [ "${1:-}" = --shared ]; then shared=--shared; shift; fi
    [ "$#" -le 2 ] || fail 'Usage: sudo sh deploy/linux/manage.sh export-logs [--shared] [since] [until]'
    since=${1:-1 hour ago}
    until=${2:-now}
    umask 077
    install -d -m 0700 /var/lib/ctalk/diagnostics
    destination=$(mktemp -d /var/lib/ctalk/diagnostics/export.XXXXXXXX)
    trap 'rm -f "$destination/journal.tmp"' EXIT
    journalctl --unit "$service" _COMM=ctalk-server --since "$since" --until "$until" \
        --lines 10000 --output=cat --no-pager > "$destination/journal.tmp" ||
        fail 'Unable to export the requested journal range.'
    "$server" filter-diagnostic-logs ${shared:+"$shared"} < "$destination/journal.tmp" > "$destination/server.jsonl" ||
        fail 'Unable to filter server diagnostic records. Update the server binary with this script.'
    rm -f "$destination/journal.tmp"
    trap - EXIT
    {
        printf 'Export UTC: %s\nSince: %s\nUntil: %s\n' "$(date -u +%FT%TZ)" "$since" "$until"
        "$server" --version 2>/dev/null || printf 'Server version unavailable\n'
        systemctl show "$service" -p ActiveState -p SubState -p MainPID -p Result -p ExecMainStatus || :
        if [ -z "$shared" ]; then
            printf 'Configured listen address: %s\n' "$(setting CTALK_BIND)"
        fi
        if leaf=$(setting CTALK_TLS_CERT) && [ -r "$leaf" ]; then
            if [ -z "$shared" ]; then
                openssl x509 -in "$leaf" -noout -dates -sha256 -fingerprint || :
                certificate_san "$leaf" || :
            else
                openssl x509 -in "$leaf" -noout -dates -sha256 -fingerprint || :
            fi
        fi
        if db=$(database_url) && check_database "$server" "$db" >/dev/null 2>&1; then
            printf 'PostgreSQL: reachable\n'
        else
            printf 'PostgreSQL: unavailable\n'
        fi
        printf 'Startup metadata is available in captured server_ready journal entries.\n'
    } > "$destination/metadata.txt"
    printf 'Diagnostic export: %s\n' "$destination"
}

case "${1:-}" in
    setup-attachments)
        [ "$#" -eq 1 ] || fail 'Usage: sudo sh deploy/linux/manage.sh setup-attachments'
        exec sh "$deploy_dir/setup-attachments.sh"
        ;;
    status|start|stop|restart) systemctl "$1" "$service" ;;
    logs) journalctl -u "$service" -n 100 --no-pager ;;
    export-logs) shift; export_logs "$@" ;;
    backup) backup ;;
    update)
        [ "$#" -ge 2 ] && [ -f "$2" ] && [ -x "$2" ] ||
            fail 'Usage: sudo sh deploy/linux/manage.sh update /path/to/ctalk-server [--repair-private-ca <existing IPv4>]'
        binary=$2
        repair=no
        if [ "$#" -eq 4 ] && [ "$3" = --repair-private-ca ]; then
            name=$4
            validate_host "$name"
            [ "$san" = IP ] || fail 'Use the existing IPv4 address from the server certificate.'
            if [ -s "$config/server-host" ] && [ "$(cat "$config/server-host")" != "$name" ]; then
                fail 'Use the server identity recorded in /etc/ctalk/server-host.'
            fi
            leaf=$(setting CTALK_TLS_CERT)
            key=$(setting CTALK_TLS_KEY)
            [ "$leaf" = "$tls/server-cert.pem" ] && [ "$key" = "$tls/server-key.pem" ] ||
                fail 'Private CA repair requires the standard C:Talk TLS paths.'
            [ -f "$leaf" ] && [ -f "$key" ] && [ -s "$passfile" ] ||
                fail 'Private CA repair requires an existing C:Talk certificate pair and DB configuration.'
            certificate_san "$leaf" |
                tr ',' '\n' | sed 's/^[[:space:]]*//' | grep -Fxq "IP Address:$name" ||
                fail 'Choose the IP address already present in the server certificate SAN.'
            if ! verify_certificate "$leaf" "$key" "$tls/server-ca.pem" "$name"; then
                repair=yes
            fi
        elif [ "$#" -eq 2 ]; then
            [ -s "$config/server-host" ] || fail 'Run install.sh with --host once to record the current server identity.'
            name=$(cat "$config/server-host")
        else
            fail 'Usage: sudo sh deploy/linux/manage.sh update /path/to/ctalk-server [--repair-private-ca <existing IPv4>]'
        fi
        sh "$deploy_dir/install.sh" "$binary" --check --host "$name"
        was_active=no
        if systemctl is-active --quiet "$service"; then
            was_active=yes
            systemctl stop "$service"
        fi
        if ! backup; then
            [ "$was_active" = no ] || systemctl start "$service"
            fail 'Update cancelled because the backup failed.'
        fi
        if [ "$repair" = yes ]; then
            bind=$(setting CTALK_BIND)
            prepare_tls "$name" replace "${bind%:*}"
            printf 'Private CA replaced. Redistribute the public CA to clients: %s\n' "$tls/server-ca.pem"
        fi
        if ! sh "$deploy_dir/install.sh" "$binary" --host "$name"; then
            systemctl stop "$service"
            fail 'Update failed. Restore the matching database snapshot and binary before restarting.'
        fi
        ;;
    renew-cert)
        [ -s "$config/server-host" ] || fail 'Run install.sh with --host once to record the current server identity.'
        name=$(cat "$config/server-host")
        [ -f "$tls/private/ca-key.pem" ] ||
            fail 'Ask the existing CA to issue a new certificate and install the approved leaf and key.'
        backup
        bind=$(setting CTALK_BIND)
        prepare_tls "$name" renew "${bind%:*}"
        systemctl restart "$service"
        readiness || fail 'Renewal readiness failed. Restore the TLS pair from the backup before restarting.'
        openssl x509 -in "$(setting CTALK_TLS_CERT)" -noout -sha256 -fingerprint
        ;;
    *) fail 'Usage: sudo sh deploy/linux/manage.sh {status|start|stop|restart|logs|export-logs|backup|update|renew-cert|setup-attachments}' ;;
esac
