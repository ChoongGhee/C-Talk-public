config=/etc/ctalk
tls=$config/tls
passfile=$config/pgpass
service=ctalk-server
server=/usr/local/bin/$service

fail() { printf '%s\n' "$*" >&2; exit 1; }

require_root() {
    [ "$(uname -s)" = Linux ] && [ "$(id -u)" -eq 0 ] || fail 'Run as root on the Linux server.'
}

setting() {
    value=$(tr -d '\015' < "${2:-$config/server.env}" | sed -n "s/^$1=//p")
    case "$value" in
        \"*\") value=${value#\"}; value=${value%\"} ;;
        \'*\') value=${value#\'}; value=${value%\'} ;;
    esac
    printf '%s\n' "$value"
}

database_url() {
    db=$(setting DATABASE_URL "${1:-$config/server.env}")
    case "$db" in
        postgres://*:*@*|postgresql://*:*@*) fail 'Move the DB password out of DATABASE_URL into pgpass.' ;;
        postgres://?*|postgresql://?*) printf '%s\n' "$db" ;;
        *) fail 'Set a PostgreSQL URL in /etc/ctalk/server.env.' ;;
    esac
}

check_database() (
    DATABASE_URL="$2" PGPASSFILE="$passfile" timeout 12 "$1" check-database
)

postgres_candidate() {
    LC_ALL=C apt-cache policy postgresql |
        awk '/Candidate:/ && $2 ~ /^[0-9]+([+.-]|$)/ { match($2, /^[0-9]+/); print substr($2, RSTART, RLENGTH); exit }'
}

ensure_packages() {
    if [ ! -s "$passfile" ] && [ -z "$(local_postgres_major)" ]; then
        command -v apt-get >/dev/null || fail 'Install a supported PostgreSQL instance first.'
        apt-get install -y --no-upgrade postgresql
    fi
}

ensure_database() {
    db=$(database_url)
    if [ ! -s "$passfile" ]; then
        [ "$db" = 'postgres://ctalk@127.0.0.1:5432/ctalk' ] ||
            fail 'Configure pgpass for the existing DATABASE_URL.'
        systemctl enable postgresql
        systemctl start postgresql
        role=$(runuser -u postgres -- psql -X -d postgres -Atqc "SELECT 1 FROM pg_roles WHERE rolname='ctalk'")
        existing=$(runuser -u postgres -- psql -X -d postgres -Atqc "SELECT 1 FROM pg_database WHERE datname='ctalk'")
        [ -z "$role$existing" ] || fail 'The ctalk role or database already exists. Configure its credentials in /etc/ctalk/pgpass.'
        secret=$(openssl rand -hex 32)
        printf "SET password_encryption = 'scram-sha-256'; CREATE ROLE ctalk LOGIN PASSWORD '%s';\n" "$secret" |
            runuser -u postgres -- psql -X -d postgres -v ON_ERROR_STOP=1 >/dev/null
        printf '127.0.0.1:5432:ctalk:ctalk:%s\n' "$secret" > "$passfile"
        unset secret
    fi
    if check_database "$1" "$db" >/dev/null 2>&1; then
        return
    fi
    if [ "$db" = 'postgres://ctalk@127.0.0.1:5432/ctalk' ] &&
        systemctl cat postgresql.service >/dev/null 2>&1; then
        systemctl enable postgresql
        systemctl start postgresql
        existing=$(runuser -u postgres -- psql -X -d postgres -Atqc "SELECT 1 FROM pg_database WHERE datname='ctalk'")
        if [ -z "$existing" ]; then
            runuser -u postgres -- createdb -O ctalk ctalk
            runuser -u postgres -- psql -X -d postgres -v ON_ERROR_STOP=1 -qc 'REVOKE CONNECT ON DATABASE ctalk FROM PUBLIC;'
        fi
    fi
    check_database "$1" "$db" >/dev/null
}

validate_host() {
    case "$1" in
        ''|.*|*..*|*.|*[!A-Za-z0-9.-]*) fail 'Use a DNS name or IPv4 address.' ;;
        *[!0-9.]*) san=DNS ;;
        *) validate_ipv4 "$1"; san=IP ;;
    esac
}

validate_ipv4() {
    case "$1" in ''|*[!0-9.]*) fail 'Provide a valid IPv4 address.' ;; esac
    printf '%s\n' "$1" | awk -F. 'NF != 4 { exit 1 } { for (i=1;i<=4;i++) if ($i !~ /^(0|[1-9][0-9]?[0-9]?)$/ || $i > 255) exit 1 }' ||
        fail 'Provide a valid IPv4 address.'
}

validate_port() {
    case "$1" in ''|*[!0-9]*) fail 'Use a port from 1 to 65535.' ;; esac
    [ "${#1}" -le 5 ] && [ "$1" -ge 1 ] && [ "$1" -le 65535 ] || fail 'Use a port from 1 to 65535.'
}

certificate_san() {
    openssl x509 -in "$1" -noout -text |
        awk '/X509v3 Subject Alternative Name:/ { getline; sub(/^[[:space:]]+/, ""); print }'
}

verify_certificate() (
    leaf=$1
    key=$2
    ca=$3
    name=$4
    validate_host "$name"
    openssl x509 -in "$leaf" -checkend 0 -noout >/dev/null || exit 1
    cert_pub=$(openssl x509 -in "$leaf" -pubkey -noout) || exit 1
    key_pub=$(openssl pkey -in "$key" -pubout) || exit 1
    [ "$cert_pub" = "$key_pub" ] ||
        fail 'The TLS certificate and private key do not match.'
    [ -f "$ca" ] || ca=/etc/ssl/certs/ca-certificates.crt
    "${binary:-$server}" check-certificate "$leaf" "$ca" "$name" || exit 1
    openssl x509 -in "$leaf" -checkend 2592000 -noout >/dev/null ||
        printf 'The TLS certificate expires in less than 30 days.\n' >&2
)

prepare_tls() (
    name=$1
    mode=$2
    address=${3:-}
    validate_host "$name"
    leaf=$(setting CTALK_TLS_CERT)
    key=$(setting CTALK_TLS_KEY)
    ca=$tls/server-ca.pem
    private=$tls/private/ca-key.pem
    [ -n "$leaf" ] && [ -n "$key" ] || fail 'CTALK_TLS_CERT and CTALK_TLS_KEY are required.'
    if [ "$mode" = install ] && { [ -e "$leaf" ] || [ -e "$key" ]; }; then
        [ -f "$leaf" ] && [ -f "$key" ] || fail 'Complete the existing TLS certificate/key pair.'
        verify_certificate "$leaf" "$key" "$ca" "$name"
        runuser -u ctalk -- test -r "$key" && runuser -u ctalk -- test -r "$leaf" ||
            fail 'The ctalk service account must be able to read the certificate and key.'
        exit 0
    fi
    [ "$leaf" = "$tls/server-cert.pem" ] && [ "$key" = "$tls/server-key.pem" ] ||
        fail 'Provide an existing certificate pair at the configured TLS paths.'
    tmp=$(mktemp -d)
    trap 'rm -f -- "$tmp/key" "$tmp/ca-key" "$tmp/ca" "$tmp/csr" "$tmp/leaf" "$tmp/ext" "$tmp/ca.cnf"; rmdir -- "$tmp"' 0
    umask 077
    if [ "$mode" != replace ] && { [ -e "$ca" ] || [ -e "$private" ] || [ "$mode" = renew ]; }; then
        [ -f "$ca" ] && [ -f "$private" ] ||
            fail 'Install the signed leaf certificate from your CA. Its private key is managed outside C:Talk.'
        signing_ca=$ca
        signing_key=$private
        if [ "$mode" = renew ]; then
            issued=$(openssl x509 -in "$leaf" -noout -startdate)
            issued_at=$(date -u -d "${issued#notBefore=}" +%s)
            "${binary:-$server}" check-certificate "$leaf" "$ca" "$name" "$issued_at"
        fi
    else
        cat > "$tmp/ca.cnf" <<'EOF'
[req]
distinguished_name=dn
[dn]
[ca]
basicConstraints=critical,CA:TRUE,pathlen:0
keyUsage=critical,keyCertSign,cRLSign
subjectKeyIdentifier=hash
EOF
        openssl req -x509 -newkey rsa:3072 -nodes -sha256 -days 3650 -subj '/CN=C:Talk Private CA' \
            -config "$tmp/ca.cnf" -extensions ca \
            -keyout "$tmp/ca-key" -out "$tmp/ca" 2>/dev/null
        signing_ca=$tmp/ca
        signing_key=$tmp/ca-key
    fi
    openssl x509 -in "$signing_ca" -checkend 31536000 -noout >/dev/null ||
        fail 'The CA must remain valid for at least one year before signing a new leaf.'
    extra_san=
    if [ -n "$address" ] && [ "$address" != "$name" ] && [ "$address" != 0.0.0.0 ]; then
        validate_ipv4 "$address"
        extra_san=",IP:$address"
    fi
    printf 'subjectAltName=%s:%s%s\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\n' "$san" "$name" "$extra_san" > "$tmp/ext"
    openssl req -new -newkey rsa:3072 -nodes -subj "/CN=$name" -keyout "$tmp/key" -out "$tmp/csr" 2>/dev/null
    openssl x509 -req -in "$tmp/csr" -CA "$signing_ca" -CAkey "$signing_key" \
        -set_serial "0x$(openssl rand -hex 16)" -days 365 -sha256 -extfile "$tmp/ext" -out "$tmp/leaf"
    verify_certificate "$tmp/leaf" "$tmp/key" "$signing_ca" "$name"
    if [ "$signing_ca" != "$ca" ]; then
        install -d -o root -g root -m 0700 "$tls/private"
        install -m 0600 "$signing_key" "$private"
        install -m 0644 "$signing_ca" "$ca"
    fi
    install -o root -g ctalk -m 0640 "$tmp/key" "$key"
    install -o root -g ctalk -m 0640 "$tmp/leaf" "$leaf"
)

readiness() {
    name=$(cat "$config/server-host")
    bind=$(setting CTALK_BIND)
    address=${bind%:*}
    port=${bind##*:}
    [ "$address" != 0.0.0.0 ] || address=127.0.0.1
    if [ -f "$tls/server-ca.pem" ]; then set -- --cacert "$tls/server-ca.pem"; else set --; fi
    attempt=0
    until curl --noproxy '*' -fsS --max-time 3 "$@" --resolve "$name:$port:$address" \
        "https://$name:$port/readyz" >/dev/null 2>&1; do
        attempt=$((attempt + 1))
        [ "$attempt" -lt 20 ] || return 1
        sleep 1
    done
    printf 'Ready: https://%s:%s\n' "$name" "$port"
}
