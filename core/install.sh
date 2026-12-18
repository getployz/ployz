#!/bin/sh

set -eu

PLOYZ_GITHUB_URL=${PLOYZ_GITHUB_URL:-https://github.com/getployz/ployz}
# Passes GitHub's release assets through over IPv6, for a server that can't connect to github.com.
PLOYZ_FALLBACK_URL=${PLOYZ_FALLBACK_URL:-https://ployz.sh}
PLOYZ_CHANNEL_URL=${PLOYZ_CHANNEL_URL:-https://ployz.sh}
ENROLL=
VERSION_ARG=
# `sh -s -- [VERSION] join CODE [FLAG...]` installs, then adds this server with the install code; the flags after
# the code go to `ployz server add`.
JOIN=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --enroll) ENROLL=1 ;;
        join) JOIN=1; shift; break ;;
        *) VERSION_ARG=${VERSION_ARG:-$1} ;;
    esac
    shift
done
PLOYZ_VERSION=${PLOYZ_VERSION:-${VERSION_ARG:-stable}}
INSTALL_BIN_DIR=${INSTALL_BIN_DIR:-/usr/local/bin}
PLOYZ_RELEASE_PUBLIC_KEYS=${PLOYZ_RELEASE_PUBLIC_KEYS:-RWTNGOGCZ4e3WGAYER3C3IPgx1GyuYNe1zMivQNzjvDmN23dZ6gYmyGt}
# Same grammar as scripts/release-tag.sh; this file is fetched alone, so it cannot source it.
RELEASE_NUMBER='(0|[1-9][0-9]{0,18})'
STABLE_VERSION="$RELEASE_NUMBER\.$RELEASE_NUMBER\.$RELEASE_NUMBER"
RELEASE_VERSION="$STABLE_VERSION(-beta\.$RELEASE_NUMBER)?"

error() {
    echo "ERROR: $1" >&2
    exit 1
}

download() {
    curl -sSL --retry 3 --connect-timeout 10 --speed-time 30 --speed-limit 1 "$@"
}

# curl's exit codes for a request that couldn't connect, timed out or was cut off.
network_failure() {
    case $1 in 6|7|18|28|35|52|55|56|92) return 0 ;; *) return 1 ;; esac
}

cli_archive() {
    case "$1:$2" in
        Linux:x86_64) echo ployz_linux_amd64.tar.gz ;;
        Linux:aarch64) echo ployz_linux_arm64.tar.gz ;;
        Darwin:x86_64) echo ployz_macos_amd64.tar.gz ;;
        Darwin:arm64) echo ployz_macos_arm64.tar.gz ;;
        *) return 1 ;;
    esac
}

verify_checksum() {
    archive=$1
    checksums=$2
    directory=$3
    grep "  ${archive}$" "$checksums" > "$directory/archive.sha256" || return 1
    if command -v sha256sum >/dev/null 2>&1; then
        (cd "$directory" && sha256sum -c archive.sha256)
    elif command -v shasum >/dev/null 2>&1; then
        (cd "$directory" && shasum -a 256 -c archive.sha256)
    else
        return 1
    fi
}

# A minisign signature in legacy mode is pure Ed25519, which OpenSSL 3 verifies directly:
# line 2 holds "Ed", the key id and the signature over checksums.txt; line 4 signs that
# signature followed by the trusted comment.
verify_signature_openssl() {
    public_key=$1
    checksums=$2
    signature=$3
    comment=$4
    directory=$5
    printf '%s' "$public_key" | openssl base64 -d -A > "$directory/key.bin" || return 1
    sed -n 2p "$signature" | tr -d '\r\n' | openssl base64 -d -A > "$directory/sig.bin" || return 1
    sed -n 4p "$signature" | tr -d '\r\n' | openssl base64 -d -A > "$directory/global.bin" || return 1
    [ "$(wc -c < "$directory/key.bin")" -eq 42 ] || return 1
    [ "$(wc -c < "$directory/sig.bin")" -eq 74 ] || return 1
    [ "$(wc -c < "$directory/global.bin")" -eq 64 ] || return 1
    [ "$(head -c 2 "$directory/key.bin")" = Ed ] || return 1
    [ "$(head -c 2 "$directory/sig.bin")" = Ed ] || return 1
    dd if="$directory/key.bin" of="$directory/key.id" bs=1 skip=2 count=8 2>/dev/null || return 1
    dd if="$directory/sig.bin" of="$directory/sig.id" bs=1 skip=2 count=8 2>/dev/null || return 1
    cmp -s "$directory/key.id" "$directory/sig.id" || return 1
    # Ed25519 SubjectPublicKeyInfo header, then the 32-byte public key.
    printf '\060\052\060\005\006\003\053\145\160\003\041\000' > "$directory/key.der"
    dd if="$directory/key.bin" bs=1 skip=10 2>/dev/null >> "$directory/key.der" || return 1
    dd if="$directory/sig.bin" of="$directory/sig.ed25519" bs=1 skip=10 2>/dev/null || return 1
    cp "$directory/sig.ed25519" "$directory/global.msg"
    printf '%s' "$comment" >> "$directory/global.msg"
    openssl pkeyutl -verify -pubin -keyform DER -inkey "$directory/key.der" -rawin \
        -in "$checksums" -sigfile "$directory/sig.ed25519" >/dev/null 2>&1 || return 1
    openssl pkeyutl -verify -pubin -keyform DER -inkey "$directory/key.der" -rawin \
        -in "$directory/global.msg" -sigfile "$directory/global.bin" >/dev/null 2>&1 || return 1
    [ "$(sed -n 3p "$signature")" = "trusted comment: $comment" ]
}

has_openssl3() {
    command -v openssl >/dev/null 2>&1 && openssl pkeyutl -help 2>&1 | grep -q -- -rawin
}

# Returns 2 when this host has no tool that can check the signature.
verify_signature() {
    checksums=$1
    signature=$2
    version=$3
    directory=$4
    comment="ployz v$version"
    if has_openssl3; then
        for public_key in $PLOYZ_RELEASE_PUBLIC_KEYS; do
            if verify_signature_openssl "$public_key" "$checksums" "$signature" "$comment" "$directory"; then
                return 0
            fi
        done
    elif command -v minisign >/dev/null 2>&1; then
        for public_key in $PLOYZ_RELEASE_PUBLIC_KEYS; do
            if trusted=$(minisign -V -Q -P "$public_key" -m "$checksums" -x "$signature" 2>/dev/null) &&
                [ "$trusted" = "$comment" ]; then
                return 0
            fi
        done
    else
        return 2
    fi
    return 1
}

# grep matches per line, so a value holding any whitespace never matches.
matches_version() {
    case "$1" in *[![:graph:]]*) return 1 ;; esac
    echo "$1" | grep -Eq "^$2\$"
}

channel_version_from_file() {
    version=$(cat "$1")
    matches_version "$version" "v?$2" || return 1
    echo "$version"
}

resolve_install() {
    requested=${1#v}
    case "$requested" in
        stable) pattern=$STABLE_VERSION ;;
        beta) pattern=$RELEASE_VERSION ;;
        *)
            printf '%s\n' "$requested"
            return 0
            ;;
    esac
    dest=$(mktemp)
    if ! download -f -o "$dest" "$PLOYZ_CHANNEL_URL/$requested" || ! resolved=$(channel_version_from_file "$dest" "$pattern"); then
        rm -f "$dest"
        error "$requested channel is unavailable"
    fi
    rm -f "$dest"
    printf '%s\n' "${resolved#v}"
}

# busybox's `ip` ignores a `default` selector and lists every route, so match the line instead.
has_default_route() {
    ip "$1" route show 2>/dev/null | grep -q '^default'
}

# Why the release host didn't answer. github.com has no IPv6 address, so a server with only an
# IPv6 route can never reach it.
unreachable() {
    host=${PLOYZ_GITHUB_URL#*://}
    host=${host%%/*}
    if [ "$host" = github.com ] && command -v ip >/dev/null 2>&1 &&
        ! has_default_route -4 && has_default_route -6; then
        error "Can't reach $host, which serves Ployz releases: this server has no IPv4 route, and github.com has no IPv6 address. Give the server outbound IPv4, or NAT64 and DNS64: https://ployz.dev/docs/servers/add-a-server#ipv6-only-servers"
    fi
    error "Can't reach $host, which serves Ployz releases. Check this server's outbound internet access."
}

fetch_asset_or_fall_back() {
    code=0
    status=$(download -w '%{http_code}' -o "$tmp_dir/$1" "$base_url/$1" 2> "$tmp_dir/curl.err") || code=$?
    primary_code=$code
    if ! network_failure "$code" || [ "$base_url" != "$PLOYZ_GITHUB_URL/releases/download/v$version" ]; then
        cat "$tmp_dir/curl.err" >&2
    else
        if [ "$code" = 6 ] || [ "$code" = 7 ]; then
            echo "Can't reach $PLOYZ_GITHUB_URL; downloading from $PLOYZ_FALLBACK_URL" >&2
        else
            echo "$PLOYZ_GITHUB_URL is slow from here; downloading from $PLOYZ_FALLBACK_URL" >&2
        fi
        base_url="$PLOYZ_FALLBACK_URL/releases/download/v$version"
        code=0
        status=$(download -w '%{http_code}' -o "$tmp_dir/$1" "$base_url/$1") || code=$?
    fi
    case $primary_code:$code in
        [67]:[67]) unreachable ;;
        *:0) ;;
        *)
            if network_failure "$code"; then
                echo "ERROR: Couldn't reach GitHub or ployz.sh. Run the command again" >&2
                echo "  $1 from $PLOYZ_GITHUB_URL and $PLOYZ_FALLBACK_URL (curl exit $primary_code, $code)" >&2
                exit 1
            fi
            status=
            ;;
    esac
}

install_cli() {
    [ -d "$INSTALL_BIN_DIR" ] ||
        error "$INSTALL_BIN_DIR is not a directory. Create it first, or set INSTALL_BIN_DIR to a directory that exists."
    tmp_dir=$(mktemp -d)
    trap 'rm -rf "$tmp_dir"' EXIT
    trap 'exit 130' HUP INT TERM
    version=$(resolve_install "$PLOYZ_VERSION")
    matches_version "$version" "$RELEASE_VERSION" || error "Invalid version: $PLOYZ_VERSION"

    archive=$(cli_archive "$(uname -s)" "$(uname -m)") || \
        error "Unsupported platform: $(uname -s) $(uname -m)"
    if [ -x "$INSTALL_BIN_DIR/ployz" ] && [ "$("$INSTALL_BIN_DIR/ployz" --version 2>/dev/null)" = "$version" ]; then
        echo "ployz $version is already installed"
        return 0
    fi
    base_url="$PLOYZ_GITHUB_URL/releases/download/v$version"

    # Every release has checksums.txt, so a 404 for it means the release doesn't exist.
    # A file:// mirror, as verify-release.sh uses, answers 000 when curl succeeds.
    fetch_asset_or_fall_back checksums.txt
    case "$status" in
        2??|000) ;;
        404) error "There's no Ployz release $version. Releases: $PLOYZ_GITHUB_URL/releases" ;;
        *) error "Failed to download checksums.txt${status:+ (HTTP $status)}" ;;
    esac
    fetch_asset_or_fall_back "$archive"
    case "$status" in
        2??|000) ;;
        *) error "Failed to download $archive" ;;
    esac
    fetch_asset_or_fall_back checksums.txt.minisig
    case "$status" in
        2??|000) ;;
        *) error "Failed to download checksums.txt.minisig; ployz $version may predate signed releases" ;;
    esac
    status=0
    verify_signature "$tmp_dir/checksums.txt" "$tmp_dir/checksums.txt.minisig" "$version" "$tmp_dir" || status=$?
    case $status in
        0) ;;
        2) error "Cannot verify the release signature: install OpenSSL 3 or minisign, then rerun" ;;
        *) error "Release signature verification failed: checksums.txt is not signed by the Ployz release key for v$version" ;;
    esac
    verify_checksum "$archive" "$tmp_dir/checksums.txt" "$tmp_dir" || error "Checksum verification failed"
    tar -xzf "$tmp_dir/$archive" -C "$tmp_dir" ployz || error "Release archive is incomplete"
    if [ ! -f "$tmp_dir/ployz" ] || [ -L "$tmp_dir/ployz" ] || [ ! -x "$tmp_dir/ployz" ]; then
        error "Release binary ployz is invalid"
    fi
    installed_version=$("$tmp_dir/ployz" --version) || error "Cannot run ployz"
    [ "$installed_version" = "$version" ] || error "Release binary ployz has version $installed_version, expected $version"

    # On a Server the CLI can be part of the installed release. Ask the signed
    # daemon from this release before replacing it, even for a join line.
    case "$version:$archive" in
        0.[5-9].*:ployz_linux_*|0.[1-9][0-9].*:ployz_linux_*|[1-9]*:ployz_linux_*)
            if [ -e /var/lib/ployz ] || [ -L /var/lib/ployz ]; then
                daemon=ployzd_v1_${archive#ployz_}
                curl -fsSL -o "$tmp_dir/$daemon" "$base_url/$daemon" || error "Failed to download $daemon"
                verify_checksum "$daemon" "$tmp_dir/checksums.txt" "$tmp_dir" || error "Daemon checksum verification failed"
                tar -xzf "$tmp_dir/$daemon" -C "$tmp_dir" ployzd || error "Daemon archive is incomplete"
                if [ "$(id -u)" = 0 ]; then
                    "$tmp_dir/ployzd" check-state >/dev/null
                else
                    sudo "$tmp_dir/ployzd" check-state >/dev/null
                fi
            fi
            ;;
    esac

    if [ -w "$INSTALL_BIN_DIR" ]; then
        install -m 0755 "$tmp_dir/ployz" "$INSTALL_BIN_DIR/"
    else
        sudo install -m 0755 "$tmp_dir/ployz" "$INSTALL_BIN_DIR/"
    fi
    echo "Installed ployz to $INSTALL_BIN_DIR/ployz"
}

# An old install line passes --enroll or PLOYZ_FLEET_TOKEN. Refuse it before installing anything, so it doesn't
# look like it worked.
FLEET_TOKEN_GONE="Ployz Cloud no longer adds Servers from a Fleet Token. Run \`ployz server add --command\` where you're signed in, or choose Add server in Ployz Cloud, and run the line it prints on this server."
[ -z "$ENROLL${PLOYZ_FLEET_TOKEN:-}" ] || error "$FLEET_TOKEN_GONE"
case "${PLOYZ_ENROLL_TOKEN:-}" in
    pflt_*) error "PLOYZ_ENROLL_TOKEN holds a Fleet Token. $FLEET_TOKEN_GONE" ;;
esac
[ -z "$JOIN" ] || [ "$#" -gt 0 ] || error "join needs the code from your install command. Copy it from Ployz Cloud again."
install_cli
[ -n "$JOIN" ] || exit 0
rm -rf "$tmp_dir"
trap - EXIT
if [ "$(id -u)" = 0 ]; then
    exec "$INSTALL_BIN_DIR/ployz" server add --code "$@" < /dev/null
fi
exec sudo "$INSTALL_BIN_DIR/ployz" server add --code "$@" < /dev/null
