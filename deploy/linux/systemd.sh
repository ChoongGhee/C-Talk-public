detect_systemd() {
    manager_properties=$(systemctl show --property=Version) || {
        printf 'Could not read the running systemd version.\n' >&2
        return 1
    }
    manager_version=$(printf '%s\n' "$manager_properties" | sed -n 's/^Version=//p')
    version_prefix=${manager_version#v}
    systemd_major=${version_prefix%%[!0-9]*}
    if [ -z "$systemd_major" ] || [ "$systemd_major" -lt 229 ]; then
        printf 'C:Talk requires a running systemd 229 or later. Detected: %s\n' "${manager_version:-unknown}" >&2
        return 1
    fi

    pgpass_mode=direct
    if [ "$systemd_major" -ge 247 ]; then
        pgpass_mode=credential
    fi
}
