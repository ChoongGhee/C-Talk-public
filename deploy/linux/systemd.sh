detect_systemd() {
    manager_version=$(systemctl show --property=Version --value) || {
        printf 'Could not read the running systemd version.\n' >&2
        return 1
    }
    version_prefix=${manager_version#v}
    systemd_major=${version_prefix%%[!0-9]*}
    if [ -z "$systemd_major" ] || [ "$systemd_major" -lt 240 ]; then
        printf 'C:Talk requires systemd 240 or later. Detected: %s\n' "$manager_version" >&2
        return 1
    fi

    pgpass_mode=direct
    if [ "$systemd_major" -ge 247 ]; then
        pgpass_mode=credential
    fi
}
