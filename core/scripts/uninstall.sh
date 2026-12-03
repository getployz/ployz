#!/usr/bin/env bash

set -euo pipefail

PLOYZ_AUTO_CONFIRM=${PLOYZ_AUTO_CONFIRM:-false}
INSTALL_BIN_DIR=${INSTALL_BIN_DIR:-/usr/local/bin}
INSTALL_SYSTEMD_DIR=${INSTALL_SYSTEMD_DIR:-/etc/systemd/system}
RUNTIME_SYSTEMD_DIR=${RUNTIME_SYSTEMD_DIR:-/run/systemd/system}
PLOYZ_USER=ployz
PLOYZ_DATA_DIR=${PLOYZ_DATA_DIR:-/var/lib/ployz}
PLOYZ_RUN_DIR=${PLOYZ_RUN_DIR:-/run/ployz}
PLOYZ_CHECKIN_DIR=${PLOYZ_CHECKIN_DIR:-/var/lib/ployz-checkin}
PLOYZ_FLEET_TOKEN_FILE=${PLOYZ_FLEET_TOKEN_FILE:-/etc/ployz/fleet-token}

log() { echo "$1"; }
error() { echo "ERROR: $1" >&2; exit 1; }

confirm() {
    [ "$PLOYZ_AUTO_CONFIRM" = true ] && return
    read -r -p "$1 [y/N] " response
    case "$response" in y|Y|yes|YES|Yes) return ;; *) return 1 ;; esac
}

safe_owned_directory() {
    case "$1" in /var/lib/ployz|/var/lib/ployz-checkin|/run/ployz|/tmp/*) return ;; *) return 1 ;; esac
}

# Whether this disk's Machine record names an enrollment, or a joining or participating body
# (also inside a reset). Read without ployzd, which is gone by the time this runs.
record_enrolled() {
    local record="$PLOYZ_DATA_DIR/machine.json"
    [ -f "$record" ] || return 1
    tr -d ' \t\n' < "$record" | grep -Eq '"enrollment":[{]|"phase":"(joining|participating)"'
}

# An enrolled disk's First Key ends Spent, so a later install line can't make this Server trust
# a new key without someone confirming it at this Server's terminal. It sits beside the data
# directory, which keeps it through the removal below.
spend_first_key() {
    local file="$PLOYZ_DATA_DIR-first-key.json" lock="$PLOYZ_DATA_DIR-first-key.lock"
    record_enrolled || return 0
    if [ -L "$file" ] || [ -L "$lock" ]; then
        error "Refusing symlink First Key file: $file"
    fi
    exec {first_key_lock}<>"$lock"
    if command -v flock >/dev/null 2>&1; then
        flock "$first_key_lock" || error "Cannot lock $lock; uninstall aborted before deleting Machine state"
    fi
    grep -q '"state": *"spent"' "$file" 2>/dev/null && return 0
    printf '{"state":"spent","at":%s}\n' "$(($(date +%s) * 1000))" > "$file.tmp"
    sync "$file.tmp" 2>/dev/null || sync
    mv -f "$file.tmp" "$file"
    sync "$(dirname "$file")" 2>/dev/null || sync
}

# Take an earlier release's container network fence out of the host firewall: both jumps to
# PLOYZ-FENCE, then its chain, PLOYZ-PREVIEW and each preview's PLOYZ-PV-* chain.
remove_fence() {
    if command -v iptables >/dev/null 2>&1; then
        while iptables -w -t filter -D DOCKER-USER -o ployz -j PLOYZ-FENCE 2>/dev/null; do :; done
        while iptables -w -t filter -D DOCKER-USER -i ployz -o ployz-wg -j PLOYZ-FENCE 2>/dev/null; do :; done
        local chain chains
        chains=$(iptables -w -t filter -S 2>/dev/null | awk '$1 == "-N" && ($2 == "PLOYZ-FENCE" || $2 == "PLOYZ-PREVIEW" || $2 ~ /^PLOYZ-PV-/) {print $2}')
        for chain in $chains; do iptables -w -t filter -F "$chain" 2>/dev/null || true; done
        for chain in $chains; do iptables -w -t filter -X "$chain" 2>/dev/null || true; done
    fi
    if command -v ip6tables >/dev/null 2>&1; then
        while ip6tables -w -t filter -D DOCKER-USER -i ployz -o ployz -j DROP 2>/dev/null; do :; done
    fi
}

stop_loaded_units() {
    local units unit rest
    units=$(systemctl list-units --all --plain --no-legend "$1") || error "Cannot inspect $1; uninstall aborted"
    while read -r unit rest; do
        [ -n "$unit" ] || continue
        systemctl stop "$unit" || error "Cannot stop $unit; uninstall aborted"
    done <<< "$units"
}

main() {
    case "${1:-}" in
        --help|-h)
            cat <<'EOF'
Usage: ployz-uninstall [--help|-h]

Remove Ployz state and managed containers from this Machine.
Retain Docker, images, named volumes, and Docker configuration.
Run with sudo or as root. Set PLOYZ_AUTO_CONFIRM=true to skip confirmation.
EOF
            return
            ;;
    esac
    [ "$EUID" -eq 0 ] || error "Run this uninstaller with sudo or as root"
    safe_owned_directory "$PLOYZ_DATA_DIR" || error "Refusing unsafe data directory: $PLOYZ_DATA_DIR"
    safe_owned_directory "$PLOYZ_RUN_DIR" || error "Refusing unsafe run directory: $PLOYZ_RUN_DIR"
    safe_owned_directory "$PLOYZ_CHECKIN_DIR" || error "Refusing unsafe check-in directory: $PLOYZ_CHECKIN_DIR"
    case "$PLOYZ_FLEET_TOKEN_FILE" in /etc/ployz/fleet-token|/tmp/*) ;; *) error "Refusing unsafe Fleet Token file: $PLOYZ_FLEET_TOKEN_FILE" ;; esac
    log "This removes Ployz state and managed containers but retains Docker, images, and named volumes."
    if ! confirm "Continue with destructive Ployz uninstall?"; then
        log "Uninstall cancelled"
        return
    fi

    stop_loaded_units ployz-checkin.service
    stop_loaded_units 'ployz-upgrade-*.service'
    # Share MutationGate's flock so installation cannot race destructive cleanup.
    umask 077
    [ ! -L "$PLOYZ_RUN_DIR" ] || error "Refusing symlink runtime directory: $PLOYZ_RUN_DIR"
    mkdir -p "$PLOYZ_RUN_DIR"
    # Remove the service account's ability to swap the lock between inspection and open.
    chown root:root "$PLOYZ_RUN_DIR"
    chmod 0750 "$PLOYZ_RUN_DIR"
    local lock_path="$PLOYZ_RUN_DIR/.install.lock"
    if [ -L "$lock_path" ] || { [ -e "$lock_path" ] && [ ! -f "$lock_path" ]; }; then
        error "Refusing symlink or non-regular installation lock: $lock_path"
    fi
    exec {installation_lock}<>"$lock_path"
    flock -n "$installation_lock" || error "Ployz mutation or installation is active; retry uninstall"
    spend_first_key
    # Stop the socket first: while it listens, any connect restarts the daemon.
    stop_loaded_units ployz.socket
    stop_loaded_units ployz.service
    # Catch an accepted worker launched during the first stop, now blocked on our lock.
    stop_loaded_units 'ployz-upgrade-*.service'
    stop_loaded_units ployz-dns.service
    systemctl stop ployz-observe.service 2>/dev/null || true
    if command -v docker >/dev/null 2>&1; then
        readarray -t containers < <(docker ps -aq --filter label=ployz.managed)
        if [ "${#containers[@]}" -gt 0 ]; then
            docker rm -f "${containers[@]}"
        fi
        readarray -t corrosion < <(docker ps -aq --filter name=^/ployz-corrosion$)
        if [ "${#corrosion[@]}" -gt 0 ]; then
            docker rm -f "${corrosion[@]}"
        fi
        readarray -t network < <(docker network ls -q --filter name=^ployz$)
        if [ "${#network[@]}" -gt 0 ]; then
            docker network rm "${network[@]}"
        fi
        local docker_root
        docker_root=$(docker info --format '{{.DockerRootDir}}' 2>/dev/null || true)
        if [ -n "$docker_root" ] && [ -d "$docker_root/ployz-observe" ] && [ ! -L "$docker_root/ployz-observe" ]; then
            rm -rf -- "$docker_root/ployz-observe"
        fi
    fi

    if command -v ip >/dev/null 2>&1; then
        local link
        for link in ployz-wg ployz; do
            if ip link show "$link" >/dev/null 2>&1; then
                ip link delete "$link" || error "Cannot remove $link; uninstall aborted before deleting Machine state"
            elif [ -e "/sys/class/net/$link" ]; then
                error "Cannot inspect $link; uninstall aborted before deleting Machine state"
            fi
        done
    elif [ -e /sys/class/net/ployz-wg ] || [ -e /sys/class/net/ployz ]; then
        error "ip is required to remove Ployz networking; uninstall aborted before deleting Machine state"
    fi

    systemctl stop ployz-volume-plugin.socket ployz-volume-plugin.service 2>/dev/null || true
    systemctl disable ployz-checkin.service ployz.service ployz.socket ployz-volume-plugin.socket ployz-volume-plugin.service ployz-observe.service ployz-fence.service 2>/dev/null || true
    # Docker requires the fence unit through this drop-in; left behind, Docker never starts.
    rm -f "$INSTALL_SYSTEMD_DIR/docker.service.d/ployz-fence.conf"
    rm -f "$INSTALL_SYSTEMD_DIR/ployz-checkin.service" \
        "$INSTALL_SYSTEMD_DIR/ployz.service" \
        "$INSTALL_SYSTEMD_DIR/ployz.socket" \
        "$INSTALL_SYSTEMD_DIR/ployz-observe.service" \
        "$INSTALL_SYSTEMD_DIR/ployz-volume-plugin.socket" \
        "$INSTALL_SYSTEMD_DIR/ployz-volume-plugin.service" \
        "$INSTALL_SYSTEMD_DIR/ployz-fence.service" \
        "$RUNTIME_SYSTEMD_DIR/ployz-dns.service" \
        "$RUNTIME_SYSTEMD_DIR/ployz-observe.service"
    systemctl daemon-reload
    remove_fence
    rm -f "$INSTALL_BIN_DIR/ployzd"

    rm -rf "$PLOYZ_DATA_DIR"
    # Left by a host that waited to join with a Fleet Token, before releases dropped them.
    rm -rf "$PLOYZ_CHECKIN_DIR"
    rm -f "$PLOYZ_FLEET_TOKEN_FILE"
    # Preserve the locked inode until reboot; replacing it would bypass exclusion.
    find "$PLOYZ_RUN_DIR" -mindepth 1 -maxdepth 1 ! -name .install.lock -exec rm -rf -- {} +
    if id "$PLOYZ_USER" >/dev/null 2>&1; then userdel "$PLOYZ_USER"; fi
    if getent group "$PLOYZ_USER" >/dev/null 2>&1; then groupdel "$PLOYZ_USER"; fi
    rm -f "$INSTALL_BIN_DIR/ployz-uninstall"
    log "Ployz uninstalled; Docker, images, named volumes, and Docker configuration retained"
}

main "$@"
