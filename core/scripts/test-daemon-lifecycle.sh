#!/usr/bin/env bash

set -euo pipefail

ROOT=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
TMP=$(mktemp -d)
trap 'sudo rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin" "$TMP/install" "$TMP/systemd" "$TMP/runtime-systemd" "$TMP/state" "$TMP/run"
LOG=$TMP/commands.log
SCENARIO=active
DOCKER_ROOT=$TMP/docker-root
export SCENARIO
export LOG
export DOCKER_ROOT
: > "$LOG"

cat > "$TMP/bin/docker" <<'EOF'
#!/bin/sh
echo "docker $*" >> "$LOG"
[ ! -e "$PLOYZ_RUN_DIR/checkin" ] && [ ! -e "$PLOYZ_RUN_DIR/worker" ] && [ ! -e "$PLOYZ_RUN_DIR/daemon" ] && [ ! -e "$PLOYZ_RUN_DIR/dns" ] || {
    echo "unsafe cleanup: active check-in, upgrade worker, daemon or dns" | tee -a "$LOG" >&2
    exit 1
}
if flock -n "$PLOYZ_RUN_DIR/.install.lock" true; then
    echo "unsafe cleanup: no installation ownership" | tee -a "$LOG" >&2
    exit 1
fi
case "$*" in
    'ps -aq --filter label=ployz.managed') echo managed-container ;;
    'ps -aq --filter name=^/ployz-corrosion$') echo corrosion-container ;;
    'network ls -q --filter name=^ployz$') echo ployz-network ;;
    'info --format {{.DockerRootDir}}') echo "$DOCKER_ROOT" ;;
    'rm -f '*)
        grep -Eq '^systemctl stop .*ployz-volume-plugin\.(socket|service)' "$LOG" && {
            echo "volume plugin stopped before managed containers were removed" >&2
            exit 1
        }
        [ -x "$INSTALL_BIN_DIR/ployzd" ] || {
            echo "daemon removed before managed containers were removed" >&2
            exit 1
        }
        ;;
esac
EOF
cat > "$TMP/bin/systemctl" <<'EOF'
#!/bin/sh
echo "systemctl $*" >> "$LOG"
case "$*" in
    'list-units '*)
        [ "$SCENARIO" != list-failure ] || exit 1
        case "$*" in
            *'ployz-upgrade-*.service')
                [ ! -e "$PLOYZ_RUN_DIR/worker" ] || echo 'ployz-upgrade-test.service loaded active running Upgrade'
                ;;
            *'ployz-checkin.service')
                [ ! -e "$PLOYZ_RUN_DIR/checkin" ] || echo 'ployz-checkin.service loaded active running Check-in'
                ;;
            *'ployz.service')
                [ ! -e "$PLOYZ_RUN_DIR/daemon" ] || echo 'ployz.service loaded active running Daemon'
                ;;
            *'ployz.socket')
                [ ! -e "$PLOYZ_RUN_DIR/daemon" ] || echo 'ployz.socket loaded active listening Socket'
                ;;
            *'ployz-dns.service')
                [ ! -e "$PLOYZ_RUN_DIR/dns" ] || echo 'ployz-dns.service loaded active running Internal DNS'
                ;;
        esac
        ;;
    'stop ployz-checkin.service')
        [ "$SCENARIO" != checkin-stop-failure ] || exit 1
        rm -f "$PLOYZ_RUN_DIR/checkin"
        ;;
    'stop ployz-upgrade-test.service')
        [ "$SCENARIO" != worker-stop-failure ] || exit 1
        rm -f "$PLOYZ_RUN_DIR/worker"
        ;;
    'stop ployz.service')
        grep -Fxq 'systemctl stop ployz.socket' "$LOG" || {
            echo "daemon stopped while its socket could still restart it" >&2
            exit 1
        }
        [ "$SCENARIO" != daemon-stop-failure ] || exit 1
        rm -f "$PLOYZ_RUN_DIR/daemon"
        # An accepted worker can appear after the initial worker stop.
        [ "$SCENARIO" != late ] || touch "$PLOYZ_RUN_DIR/worker"
        ;;
    'stop ployz-dns.service')
        grep -Fxq 'systemctl stop ployz.service' "$LOG" || {
            echo "dns stopped while the daemon could still recreate it" >&2
            exit 1
        }
        rm -f "$PLOYZ_RUN_DIR/dns"
        ;;
esac
exit 0
EOF
cat > "$TMP/bin/ip" <<'EOF'
#!/bin/sh
echo "ip $*" >> "$LOG"
if [ "$SCENARIO" = wireguard-delete-failure ] && [ "$*" = 'link delete ployz-wg' ]; then
    [ -e "$PLOYZ_DATA_DIR/receipt" ] || exit 2
    exit 1
fi
exit 0
EOF
for command in getent userdel groupdel; do
    cp "$TMP/bin/ip" "$TMP/bin/$command"
done
chmod 0755 "$TMP/bin"/*

run_uninstall() {
    sudo env PATH="$TMP/bin:$PATH" LOG="$LOG" SCENARIO="$SCENARIO" DOCKER_ROOT="$DOCKER_ROOT" PLOYZ_AUTO_CONFIRM=true \
        INSTALL_BIN_DIR="$TMP/install" INSTALL_SYSTEMD_DIR="$TMP/systemd" RUNTIME_SYSTEMD_DIR="$TMP/runtime-systemd" \
        PLOYZ_DATA_DIR="$TMP/state" PLOYZ_RUN_DIR="$TMP/run" PLOYZ_CHECKIN_DIR="$TMP/checkin" \
        PLOYZ_FLEET_TOKEN_FILE="$TMP/etc/fleet-token" bash "$ROOT/scripts/uninstall.sh"
}

for SCENARIO in incompatible-failure symlink-failure dangling-failure fifo-failure directory-failure active late absent checkin-stop-failure worker-stop-failure list-failure daemon-stop-failure wireguard-delete-failure busy; do
    : > "$LOG"
    mkdir -p "$TMP/state" "$TMP/run"
    touch "$TMP/state/receipt" "$TMP/run/socket"
    mkdir -p "$TMP/checkin" "$TMP/etc"
    touch "$TMP/checkin/key" "$TMP/checkin/status.json" "$TMP/etc/fleet-token" "$TMP/etc/config.yaml"
    if [ "$SCENARIO" != absent ]; then touch "$TMP/run/checkin" "$TMP/run/worker" "$TMP/run/daemon" "$TMP/run/dns"; fi
    touch "$TMP/systemd/ployz-checkin.service"
    touch "$TMP/runtime-systemd/ployz-dns.service" "$TMP/runtime-systemd/ployz-observe.service"
    cat > "$TMP/install/ployzd" <<'EOF'
#!/bin/sh
[ "$*" = "--data-dir $PLOYZ_DATA_DIR check-state" ] || exit 2
[ "$SCENARIO" != incompatible-failure ] || exit 1
if [ "$SCENARIO" = active ]; then echo true; else echo false; fi
EOF
    touch "$TMP/install/ployz-uninstall" "$TMP/install/ployz-corrosion"
    printf 'CLI retained\n' > "$TMP/install/ployz"
    chmod 0755 "$TMP/install/ployzd" "$TMP/install/ployz-uninstall"
    touch "$TMP/docker" "$TMP/images" "$TMP/volumes" "$TMP/docker-config"
    mkdir -p "$DOCKER_ROOT/ployz-observe/v1/containers" "$DOCKER_ROOT/containers"

    if [ "$SCENARIO" = symlink-failure ]; then
        printf 'protected target\n' | sudo tee "$TMP/protected-target" >/dev/null
        sudo chmod 0600 "$TMP/protected-target"
        ln -s "$TMP/protected-target" "$TMP/run/.install.lock"
    fi
    case "$SCENARIO" in
        dangling-failure) ln -s "$TMP/missing-target" "$TMP/run/.install.lock" ;;
        fifo-failure) mkfifo "$TMP/run/.install.lock" ;;
        directory-failure) mkdir "$TMP/run/.install.lock" ;;
        active) printf 'existing lock\n' > "$TMP/run/.install.lock" ;;
    esac
    if [ "$SCENARIO" = active ]; then
        # An enrolled disk whose install line's key still waits, as after a crash before enrollment spent it.
        printf '{"state":"waiting","key":{"kind":"device","key":"%064d"}}\n' 0 > "$TMP/state-first-key.json"
    fi
    if [ "$SCENARIO" = busy ]; then
        exec {lock_fd}>"$TMP/run/.install.lock"
        flock -n "$lock_fd"
    fi
    result=0
    run_uninstall || result=$?
    case "$SCENARIO" in
        incompatible-failure) [ ! -s "$LOG" ] ;;
        checkin-stop-failure|worker-stop-failure|list-failure) ;;
        *) [ "$(sudo stat -c %u "$TMP/run")" = 0 ] || {
            echo "runtime directory is not root-controlled" >&2
            exit 1
        } ;;
    esac
    # Restore test access only after uninstall has exited.
    sudo chown "$(id -u):$(id -g)" "$TMP/run"
    [ ! -e "$TMP/missing-target" ]
    if [ "$SCENARIO" = active ]; then
        [ "$(sudo cat "$TMP/run/.install.lock")" = 'existing lock' ]
    fi
    if [ "$SCENARIO" = symlink-failure ]; then
        [ "$(sudo cat "$TMP/protected-target")" = 'protected target' ] || {
            echo "uninstall truncated the symlink target" >&2
            exit 1
        }
    fi
    if [ "$result" -eq 0 ]; then
        case "$SCENARIO" in *failure|busy) echo "unexpected uninstall success: $SCENARIO" >&2; exit 1 ;; esac
        [ ! -e "$TMP/systemd/ployz-checkin.service" ]
        if [ "$SCENARIO" != absent ]; then
            grep -Fxq 'systemctl stop ployz-checkin.service' "$LOG"
        fi
        grep -Eq '^systemctl disable .*ployz-checkin.service' "$LOG"
        [ ! -e "$TMP/install/ployzd" ]
        [ ! -e "$TMP/install/ployz-uninstall" ]
        [ ! -e "$TMP/runtime-systemd/ployz-dns.service" ]
        [ ! -e "$TMP/runtime-systemd/ployz-observe.service" ]
        [ ! -e "$TMP/state" ]
        # A reinstall must check in as a new host, not as the Server this one was.
        [ ! -e "$TMP/checkin" ]
        [ ! -e "$TMP/etc/fleet-token" ]
        # Keep the lock inode: unlinking it lets a concurrent installer bypass ownership.
        [ "$(ls -A "$TMP/run")" = .install.lock ]
        sudo flock -n "$TMP/run/.install.lock" true
        grep -Fq 'docker rm -f managed-container' "$LOG"
        grep -Fq 'docker rm -f corrosion-container' "$LOG"
        grep -Fq 'docker network rm ployz-network' "$LOG"
        grep -Fxq 'ip link delete ployz-wg' "$LOG"
        grep -Fxq 'ip link delete ployz' "$LOG"
        grep -Fxq 'systemctl stop ployz-observe.service' "$LOG"
        [ ! -e "$DOCKER_ROOT/ployz-observe" ]
        [ -d "$DOCKER_ROOT/containers" ]
        if [ "$SCENARIO" = active ]; then
            # The data directory is gone, and its First Key stays spent beside it.
            sudo grep -q '"state":"spent"' "$TMP/state-first-key.json" || {
                echo "uninstall left an enrolled disk's First Key waiting" >&2
                exit 1
            }
        fi
    else
        case "$SCENARIO" in *failure|busy) ;; *) echo "unexpected uninstall failure: $SCENARIO" >&2; exit 1 ;; esac
        [ -e "$TMP/install/ployzd" ] && [ -e "$TMP/install/ployz-uninstall" ]
        [ -e "$TMP/state/receipt" ] && [ -e "$TMP/run/socket" ] && [ -e "$TMP/runtime-systemd/ployz-dns.service" ]
        [ -e "$TMP/runtime-systemd/ployz-observe.service" ]
        [ -e "$TMP/checkin/key" ]
        [ -e "$TMP/etc/fleet-token" ]
        if [ "$SCENARIO" = wireguard-delete-failure ]; then
            grep -Fxq 'ip link delete ployz-wg' "$LOG"
        elif grep -q '^docker ' "$LOG"; then
            exit 1
        fi
    fi
    if grep -q '^unsafe cleanup:' "$LOG"; then exit 1; fi
    if [ "$SCENARIO" = busy ]; then exec {lock_fd}>&-; fi
    [ "$(cat "$TMP/install/ployz")" = 'CLI retained' ]
    [ -e "$TMP/install/ployz-corrosion" ]
    [ -e "$TMP/etc/config.yaml" ]
    [ -f "$TMP/docker" ] && [ -f "$TMP/images" ] && [ -f "$TMP/volumes" ] && [ -f "$TMP/docker-config" ]
    sudo rm -rf "$TMP/run" "$TMP/state" "$TMP/state-first-key.json" "$TMP/state-first-key.lock" "$TMP/checkin" "$TMP/etc"
done

for flag in --help -h; do
    : > "$LOG"
    output=$(PLOYZ_AUTO_CONFIRM=false bash "$ROOT/scripts/uninstall.sh" "$flag" </dev/null)
    if [[ "$output" != *"Usage:"* || "$output" == *"Uninstall cancelled"* ]]; then
        echo "uninstall $flag did not print help" >&2
        exit 1
    fi
    [ ! -s "$LOG" ]
done

echo "destructive daemon uninstall contract passed"
