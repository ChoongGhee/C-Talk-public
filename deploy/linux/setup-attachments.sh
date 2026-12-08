#!/bin/sh
set -eu
set +x

deploy_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
. "$deploy_dir/setup.sh"
. "$deploy_dir/systemd.sh"
require_root
detect_systemd
environment=$config/server.env
[ -f "$environment" ] && id -u ctalk >/dev/null 2>&1 || fail 'Install the C:Talk server first.'
if ! command -v mount.cifs >/dev/null; then
    command -v apt-get >/dev/null || fail 'Install the cifs-utils package first.'
    apt-get install -y --no-upgrade cifs-utils
fi

exec 3<>/dev/tty || fail 'Run this command in an interactive terminal.'
ask() {
    printf '%s' "$1" >&3
    IFS= read -r answer <&3 || fail 'SMB setup cancelled.'
}
ask 'SMB share (//server/share or \\server\share): '
share=$(printf '%s' "$answer" | tr '\\' '/')
case "$share/" in
    //?*/?*/*) ;;
    *) fail 'Enter //server/share, optionally followed by a subfolder.' ;;
esac
case "${share#//}/" in
    *//*|*/../*|*/./*|*[%\"\']*) fail 'Use a normalized SMB share path.' ;;
esac
case "$share" in *[[:cntrl:]]*) fail 'The SMB path contains a control character.' ;; esac
remote=${share#//}
validate_host "${remote%%/*}"

suggested=$(setting CTALK_ATTACHMENT_DIR)
suggested=${suggested:-/srv/ctalk/attachments}
ask "Linux mount path under /srv or /mnt [$suggested]: "
destination=${answer:-$suggested}
case "$destination" in
    /srv/?*|/mnt/?*) ;;
    *) fail 'Choose a dedicated directory under /srv or /mnt.' ;;
esac
case "$destination" in *[!A-Za-z0-9/_.-]*|*/) fail 'Use an absolute mount path without spaces.' ;; esac
[ "$(readlink -m -- "$destination")" = "$destination" ] || fail 'Use a normalized mount path without symbolic links.'
mount_unit=$(systemd-escape --path --suffix=mount "$destination")
unit=/etc/systemd/system/$mount_unit
dropin=/etc/systemd/system/$service.service.d/90-ctalk-attachments.conf
marker='# Managed by C:Talk setup-attachments.sh'
credentials=$config/smb-managed.credentials
findmnt --fstab --mountpoint "$destination" >/dev/null 2>&1 && fail 'This path is registered in /etc/fstab. Choose a different mount path for C:Talk.'
for managed in "$unit" "$dropin"; do
    if [ -e "$managed" ] && ! grep -Fxq "$marker" "$managed"; then
        fail "Preserving the existing systemd file: $managed"
    fi
done
if [ -f "$dropin" ] && ! grep -Fxq "After=$mount_unit" "$dropin"; then
    fail "An existing managed mount uses $suggested. Reuse that local path to change its SMB share or credentials."
fi
if mountpoint -q "$destination"; then
    [ -f "$unit" ] || fail 'The mount path is already in use. Choose a different directory.'
elif [ -e "$destination" ]; then
    [ -d "$destination" ] && [ -z "$(find "$destination" -mindepth 1 -maxdepth 1 -print -quit)" ] ||
        fail 'Choose an empty directory for the mount.'
fi

umask 077
scratch=$(mktemp -d "$config/.attachments.XXXXXXXX")
probe=$(mktemp -d /run/ctalk-smb.XXXXXXXX)
tty_state=
restore=no
mount_was_active=no
server_was_active=no
systemctl is-active --quiet "$mount_unit" && mount_was_active=yes
systemctl is-active --quiet "$service" && server_was_active=yes
cleanup() {
    result=$?
    [ -z "$tty_state" ] || stty "$tty_state" <&3
    if [ "$restore" = yes ]; then
        printf '%s\n' 'Setup failed. Restoring the previous C:Talk configuration.' >&2
        systemctl stop "$mount_unit" >/dev/null 2>&1 || :
        for key in credentials unit dropin environment; do
            case "$key" in
                credentials) path=$credentials ;;
                unit) path=$unit ;;
                dropin) path=$dropin ;;
                environment) path=$environment ;;
            esac
            if [ -f "$scratch/old-$key" ]; then cp -p -- "$scratch/old-$key" "$path" || :
            else rm -f -- "$path" || :; fi
        done
        systemctl daemon-reload || :
        [ "$mount_was_active" = no ] || systemctl start "$mount_unit" || :
        if [ "$server_was_active" = yes ]; then systemctl restart "$service" || :
        else systemctl stop "$service" || :; fi
    fi
    if mountpoint -q "$probe"; then umount "$probe" || :; fi
    rmdir -- "$probe" 2>/dev/null || :
    rm -f -- "$scratch/new-credentials" "$scratch/new-environment" "$scratch"/old-*
    rmdir -- "$scratch"
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

ask 'SMB username: '
username=$answer
[ -n "$username" ] || fail 'Enter the SMB username.'
ask 'SMB domain [press Enter if unused]: '
domain=$answer
tty_state=$(stty -g <&3)
stty -echo <&3
ask 'SMB password (hidden): '
password=$answer
stty "$tty_state" <&3
tty_state=
printf '\n' >&3
[ -n "$password" ] || fail 'Enter the SMB password.'
case "$username$domain$password" in *[[:cntrl:]]*) fail 'SMB credentials cannot contain control characters.' ;; esac
{
    printf 'username=%s\npassword=%s\n' "$username" "$password"
    if [ -n "$domain" ]; then printf 'domain=%s\n' "$domain"; fi
} > "$scratch/new-credentials"
unset answer password

options=vers=3.0,uid=$(id -u ctalk),gid=$(id -g ctalk),forceuid,forcegid,file_mode=0600,dir_mode=0700,nosuid,nodev,noexec
check_write() {
    file=$(runuser -u ctalk -- mktemp "$1/.ctalk-write.XXXXXXXX") || fail 'The SMB account cannot create a file in the share.'
    runuser -u ctalk -- rm -- "$file" || fail 'The SMB account cannot remove its test file from the share.'
}
printf '%s\n' 'Testing SMB connection and write permissions...'
timeout 30 mount -t cifs "$share" "$probe" -o "credentials=$scratch/new-credentials,$options" ||
    fail 'SMB mount failed. Check the shared path, username, password, and SMB access from the C:Talk server.'
check_write "$probe"
umount "$probe"

for key in credentials unit dropin environment; do
    case "$key" in
        credentials) path=$credentials ;;
        unit) path=$unit ;;
        dropin) path=$dropin ;;
        environment) path=$environment ;;
    esac
    if [ -e "$path" ]; then cp -p -- "$path" "$scratch/old-$key"; fi
done
restore=yes
if ! mountpoint -q "$destination"; then
    (umask 022; mkdir -p -- "$(dirname -- "$destination")")
    [ -d "$destination" ] || mkdir -- "$destination"
    chown root:root "$destination"
    chmod 000 "$destination"
fi
install -o root -g root -m 0600 "$scratch/new-credentials" "$credentials"
install -d -m 0755 "$(dirname -- "$dropin")"
write_path=ReadWritePaths
[ "$systemd_major" -ge 231 ] || write_path=ReadWriteDirectories
{
    printf '%s\n[Unit]\nDescription=C:Talk SMB attachment storage\n' "$marker"
    printf '[Mount]\nWhat=%s\nWhere=%s\nType=cifs\nOptions=credentials=%s,%s,_netdev\nDirectoryMode=0000\nTimeoutSec=30s\n' \
        "$share" "$destination" "$credentials" "$options"
} > "$unit"
{
    printf '%s\n[Unit]\nWants=%s\nAfter=%s\n[Service]\n%s=%s\n' \
        "$marker" "$mount_unit" "$mount_unit" "$write_path" "$destination"
} > "$dropin"
chmod 0644 "$unit" "$dropin"
awk '!/^[[:space:]]*CTALK_ATTACHMENT_DIR[[:space:]]*=/' "$environment" > "$scratch/new-environment"
printf 'CTALK_ATTACHMENT_DIR=%s\n' "$destination" >> "$scratch/new-environment"
install -o root -g root -m 0600 "$scratch/new-environment" "$environment"
systemctl daemon-reload
systemctl restart "$mount_unit"
[ "$(findmnt -n -o FSTYPE --mountpoint "$destination")" = cifs ] || fail 'The systemd mount is not a CIFS share.'
check_write "$destination"
systemctl restart "$service"
systemctl is-active --quiet "$service" || fail 'C:Talk did not start. Check journalctl -u ctalk-server.'
if [ -s "$config/server-host" ]; then
    readiness || fail 'C:Talk did not answer HTTPS readiness checks. Check journalctl -u ctalk-server.'
fi
restore=no
printf 'C:Talk attachment storage ready: %s\n' "$destination"
