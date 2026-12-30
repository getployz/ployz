//! Fake ZFS command adapter for volume-plugin route tests.
//!
//! Marker files in the fixture directory stand for datasets; `props/<dataset>/<property>`
//! files stand for properties, and `props/<dataset>/snapshots` for a dataset's snapshots
//! (`name<TAB>guid<TAB>creation` per line, newest first). A stream is a substream BEGIN
//! record, then one line of text. A `zfs receive` skips the record and reads
//! the line: `snapshot <name> <guid>` lands that snapshot; `break` leaves a resume
//! token behind and fails like an interrupted stream. The `readonly-lost` marker stands for
//! a ZFS that does not keep `readonly=on` on the received copy, however it is set, and
//! `props/receive-fails` a receive that fails outright. `props/late`, holding a marker and
//! a count, makes that marker's dataset appear once the count of dataset listings has run,
//! as a dataset made between a read and an act. `props/no-room` stands for a Pool so full
//! that it takes no bookmark. `props/unsynced` holds properties that show only after a
//! `zpool sync`. Like ZFS,
//! a command naming a dataset no marker stands for fails with `dataset does not exist`.
//!
//! The Trash is the `trash` directory: it stands for `tank/ployz-trash`, and each
//! `trash/<id>` directory for one entry, with a `trash/<id>/fs` marker when the entry is a
//! slot holding a copy. A rename into the Trash moves a dataset's marker and its `props`
//! there; a rename out of it moves them back.
//!
//! The `fenced-root` marker stands for `tank/ployz-fenced` and `fenced` for
//! `tank/ployz-fenced/data`, the Volume's fenced copy. A rename of `tank/ployz/data` there
//! takes its props along, and refuses while `props/busy-mount` stands for an open file.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// One ordinary writable Pool for plugin tests that do not exercise Pool growth.
pub(super) const USABLE_POOL: &str = "tank\t4294967296\t0\t4294967296\tONLINE\toff\n";

/// The `slot` marker's mirror slot bound: 3 GiB of the 4 GiB [`USABLE_POOL`].
pub(super) const SLOT_BOUND_BYTES: u64 = 3 * 1024 * 1024 * 1024;

/// Creates fake `zpool` and `zfs` programs backed by marker files in `directory`.
pub(super) fn fake_zfs(directory: &Path, pools: &str) -> (PathBuf, PathBuf) {
    fake_zfs_seeding(directory, pools, "seed")
}

/// [`fake_zfs`] whose `seed-*` markers stand for the Volume named `seed`.
pub(super) fn fake_zfs_seeding(directory: &Path, pools: &str, seed: &str) -> (PathBuf, PathBuf) {
    let script = directory.join("fake-zfs");
    let commands = directory.join("commands");
    let root = directory.join("root");
    let readonly_root = directory.join("readonly-root");
    let incompatible_root = directory.join("incompatible-root");
    let volume = directory.join("volume");
    let readonly_volume = directory.join("readonly-volume");
    let incompatible_volume = directory.join("incompatible-volume");
    let unbounded_volume = directory.join("unbounded-volume");
    let descendant = directory.join("descendant");
    let sibling = directory.join("sibling");
    let mounted = directory.join("mounted");
    let destroy_fails = directory.join("destroy-fails");
    let rename_fails = directory.join("rename-fails");
    let inherit_fails = directory.join("inherit-fails");
    let list_fails = directory.join("list-fails");
    let hold_list = directory.join("hold-list");
    let list_held = directory.join("list-held");
    let slot = directory.join("slot");
    let mirror_root = directory.join("mirror-root");
    let mirror = directory.join("mirror");
    let mirror_fs = directory.join("mirror-fs");
    let readonly_lost = directory.join("readonly-lost");
    let fenced_root = directory.join("fenced-root");
    let fenced = directory.join("fenced");
    let seed_slot = directory.join("seed-slot");
    let seed_fs = directory.join("seed-fs");
    let seed_volume = directory.join("seed-volume");
    let seed_child = directory.join("seed-child");
    let seed_slot_child = directory.join("seed-slot-child");
    let props = directory.join("props");
    let trash = directory.join("trash");
    let next_guid = directory.join("next-guid");
    let script_body = format!(
        r#"#!/bin/sh
set -eu
name=${{0##*/}}
printf '%s %s\n' "$name" "$*" >> '{commands}'
# props/pools, when a test writes it, stands for the Pools in place of the given ones.
if [ "$name" = zpool ]; then
  # A label scan finds what props/importable lists, and otherwise says so on stderr as ZFS does.
  if [ "$1" = import ]; then
    if [ -e '{props}/importable' ]; then cat '{props}/importable'; else echo 'no pools available to import' >&2; fi
    exit 0
  fi
  if [ "$1" = sync ]; then
    [ ! -d '{props}/unsynced' ] || cp -R '{props}/unsynced/.' '{props}/'
    exit 0
  fi
  pools() {{ if [ -e '{props}/pools' ]; then cat '{props}/pools'; else printf '{pools}'; fi; }}
  # A listing with guids gives each Pool the guid its name's checksum makes, and this line's
  # comment unless props/earlier names it as a Pool Ployz 0.4 or earlier made.
  case "$*" in
    'list -Hp -o name,guid,'*) pools | while IFS="$(printf '\t')" read -r pool rest || [ -n "$pool" ]; do
        comment=ployz-v1
        ! grep -qx "$pool" '{props}/earlier' 2>/dev/null || comment=-
        printf '%s\t%s\t%s\t%s\n' "$pool" "$(printf %s "$pool" | cksum | cut -d' ' -f1)" "$rest" "$comment"
      done ;;
    *) pools ;;
  esac
  exit 0
fi
# ZFS refuses a user property (a name with a colon) holding anything but a-z, 0-9 and :._-
check_property() {{
  case "$1" in *:*) case "$1" in *[!abcdefghijklmnopqrstuvwxyz0123456789:._-]*)
    echo "invalid property '$1'" >&2; exit 1 ;;
  esac ;; esac
}}
prop() {{
  check_property "$2"
  f='{props}'/"$1/$2"
  # A write truncates before it fills, so a concurrent read can catch the file empty; no property is.
  # A concurrent receive can remove the file between reads, which reads as unset, as in ZFS.
  value=$(cat "$f" 2>/dev/null) || value=
  while [ -z "$value" ] && [ -e "$f" ]; do sleep 0.01; value=$(cat "$f" 2>/dev/null) || value=; done
  printf '%s\n' "${{value:-$3}}"
}}
# Sets property file $1 to $2 in one rename, so a test reading the file while a pull sets it
# sees the old value or the new one, never an empty file.
put() {{
  mkdir -p "${{1%/*}}"
  printf '%s\n' "$2" > '{props}'/.put.$$
  mv '{props}'/.put.$$ "$1"
}}
# A dataset made by `create` gets a guid no earlier dataset had.
new_guid() {{
  if [ -e '{next_guid}' ]; then guid=$(cat '{next_guid}'); else guid=100; fi
  printf '%s\n' "$((guid + 1))" > '{next_guid}'
}}
exists() {{
  case "$1" in
    tank) ;;
    tank/ployz-trash) [ -d '{trash}' ] ;;
    tank/ployz-trash/*/fs) [ -e '{trash}'/"${{1#tank/ployz-trash/}}" ] ;;
    tank/ployz-trash/*/*) false ;;
    tank/ployz-trash/*) [ -d '{trash}'/"${{1#tank/ployz-trash/}}" ] ;;
    tank/ployz) [ -e '{root}' ] ;;
    tank/ployz/data) [ -e '{volume}' ] ;;
    tank/ployz/data/child) [ -e '{descendant}' ] ;;
    tank/ployz/sibling) [ -e '{sibling}' ] ;;
    tank/ployz/{seed}) [ -e '{seed_volume}' ] ;;
    tank/ployz/{seed}/child) [ -e '{seed_child}' ] ;;
    tank/ployz-mirror) [ -e '{slot}' ] || [ -e '{mirror_root}' ] || [ -e '{mirror}' ] || [ -e '{seed_slot}' ] ;;
    tank/ployz-mirror/copy|tank/ployz-mirror/copy/fs) [ -e '{slot}' ] ;;
    tank/ployz-mirror/data) [ -e '{mirror}' ] ;;
    tank/ployz-mirror/data/fs) [ -e '{mirror}' ] && [ -e '{mirror_fs}' ] ;;
    tank/ployz-mirror/{seed}) [ -e '{seed_slot}' ] ;;
    tank/ployz-mirror/{seed}/fs) [ -e '{seed_slot}' ] && [ -e '{seed_fs}' ] ;;
    tank/ployz-mirror/{seed}/other) [ -e '{seed_slot}' ] && [ -e '{seed_slot_child}' ] ;;
    tank/ployz-fenced) [ -e '{fenced_root}' ] ;;
    tank/ployz-fenced/data) [ -e '{fenced}' ] ;;
    *) false ;;
  esac
}}
# Every dataset the Trash holds, its parent first.
trash_datasets() {{
  [ -d '{trash}' ] || return 0
  printf 'tank/ployz-trash\n'
  for e in '{trash}'/*; do
    [ -d "$e" ] || continue
    printf 'tank/ployz-trash/%s\n' "${{e##*/}}"
    [ ! -e "$e/fs" ] || printf 'tank/ployz-trash/%s/fs\n' "${{e##*/}}"
  done
}}
# Moves the props of dataset $1, and of its children, to dataset $2.
move_props() {{
  rm -rf '{props}'/"$2"
  if [ -d '{props}'/"$1" ]; then
    mkdir -p '{props}'/"${{2%/*}}"
    mv '{props}'/"$1" '{props}'/"$2"
    find '{props}'/"$2" \( -name snapshots -o -name holds -o -name bookmarks \) -type f | while read -r f; do
      sed -e "s|^$1/|$2/|" -e "s|^$1\([@#]\)|$2\1|" "$f" > "$f.new"; mv "$f.new" "$f"
    done
  fi
  if [ -e '{props}'/received/"$1" ]; then
    mkdir -p '{props}'/received/"${{2%/*}}"; mv '{props}'/received/"$1" '{props}'/received/"$2"
  fi
}}
# Sets property $2 of dataset $1 to $3 unless the dataset sets it already.
keep() {{
  [ -e '{props}'/"$1/$2" ] || put '{props}'/"$1/$2" "$3"
}}
# Writes a substream BEGIN record naming guid $1.
begin() {{
  head -c 8 /dev/zero
  printf '\254\313\272\365\002\000\000\000\001\000\000\000\000\000\000\000'
  head -c 16 /dev/zero
  g=$1; i=0
  while [ "$i" -lt 8 ]; do printf "\\$(printf %03o $((g & 255)))"; g=$((g >> 8)); i=$((i + 1)); done
  head -c 264 /dev/zero
}}
require() {{
  exists "${{1%%@*}}" || {{ echo "cannot open '${{1%%@*}}': dataset does not exist" >&2; exit 1; }}
}}
# A test writes the exact argument line of the one command that must fail next into
# props/fail-command; the command fails once and the marker goes with it. A count in
# props/fail-skip lets that many matching runs through first. Each marker is read once,
# and a marker removed meanwhile reads as absent.
if fail=$(cat '{props}/fail-command' 2>/dev/null) && [ "$fail" = "$*" ]; then
  skip=$(cat '{props}/fail-skip' 2>/dev/null || echo 0)
  if [ "$skip" -gt 0 ]; then
    echo $((skip - 1)) > '{props}/fail-skip'
  else
    rm -f '{props}/fail-command' '{props}/fail-skip'
    echo "injected failure: $*" >&2
    exit 1
  fi
fi
# A test writes the exact argument line of one command into props/stall-command; that
# command waits until the marker goes, and writes props/stalled once it waits, so a test
# can tell a stall that began after it wrote the marker from that command's earlier runs.
if stall=$(cat '{props}/stall-command' 2>/dev/null) && [ "$stall" = "$*" ]; then
  printf '%s\n' "$*" > '{props}/stalled'
  while [ -e '{props}/stall-command' ]; do sleep 0.01; done
fi
case "$*" in
  'list -H -o name -t filesystem')
    # props/list-cut, and props/datasets-cut below: ZFS stopped iterating, said so on
    # stderr, and still exited 0.
    if [ -e '{props}/list-cut' ]; then
      printf 'tank\ntank/ployz\n'; echo 'cannot iterate filesystems: I/O error' >&2; exit 0
    fi
    for d in tank tank/ployz tank/ployz/data tank/ployz/data/child tank/ployz/sibling tank/ployz/{seed} tank/ployz-mirror tank/ployz-mirror/copy tank/ployz-mirror/copy/fs tank/ployz-mirror/data tank/ployz-mirror/data/fs tank/ployz-mirror/{seed} tank/ployz-mirror/{seed}/fs tank/ployz-fenced tank/ployz-fenced/data; do
      ! exists "$d" || printf '%s\n' "$d"
    done
    trash_datasets
    ;;
  'list -H -p -t snapshot -o name,userrefs -r '*)
    require "$9"
    f='{props}'/"$9/snapshots"
    h='{props}'/"$9/holds"
    if [ -e "$f" ]; then
      cut -f1 "$f" | while IFS= read -r snap; do
        count=0
        if [ -e "$h" ]; then count=$(grep -c "^$snap	" "$h" || true); fi
        printf '%s\t%s\n' "$snap" "$count"
      done
    fi
    ;;
  'holds -H '*)
    shift 2
    for held in "$@"; do
      require "$held"
      h='{props}'/"${{held%%@*}}/holds"
      if [ -e "$h" ]; then
        grep "^$held	" "$h" | while IFS="$(printf '\t')" read -r snap tag; do
          printf '%s\t%s\t0\n' "$snap" "$tag"
        done || true
      fi
    done
    ;;
  'list -H -o name -t bookmark -r '*)
    require "$8"
    [ ! -d '{props}'/"$8" ] || find '{props}'/"$8" -name bookmarks -type f -exec cat {{}} +
    ;;
  'bookmark '*)
    require "$2"
    b='{props}'/"${{2%%@*}}/bookmarks"
    if [ -e '{props}/no-room' ]; then echo "cannot create bookmark '$3': out of space" >&2; exit 1; fi
    grep -q "^$2	" '{props}'/"${{2%%@*}}/snapshots" || {{ echo "cannot create bookmark '$3': snapshot does not exist" >&2; exit 1; }}
    if [ -e "$b" ] && grep -qxF "$3" "$b"; then echo "cannot create bookmark '$3': bookmark exists" >&2; exit 1; fi
    printf '%s\n' "$3" >> "$b"
    ;;
  'destroy '*'#'*)
    b='{props}'/"${{2%%#*}}/bookmarks"
    grep -qxF "$2" "$b" || {{ echo "bookmark '$2' does not exist." >&2; exit 1; }}
    grep -vxF "$2" "$b" > "$b.new" || true
    mv "$b.new" "$b"
    ;;
  'hold '*)
    require "$3"
    h='{props}'/"${{3%%@*}}/holds"
    if [ -e "$h" ] && grep -q "^$3	$2$" "$h"; then echo "cannot hold snapshot '$3': tag already exists on this dataset" >&2; exit 1; fi
    printf '%s\t%s\n' "$3" "$2" >> "$h"
    ;;
  'release '*)
    require "$3"
    h='{props}'/"${{3%%@*}}/holds"
    if [ -e "$h" ]; then
      grep -v "^$3	$2$" "$h" > "$h.new" || true
      mv "$h.new" "$h"
    fi
    ;;
  'list -H -o name,guid -t snapshot -d 1 '*)
    require "$9"
    f='{props}'/"$9/snapshots"
    [ ! -e "$f" ] || cut -f1,2 "$f"
    ;;
  'list -Hp -o name,refquota,used,usedbydataset,referenced,mountpoint,mounted,readonly -r tank')
    if [ -e '{list_fails}' ]; then echo 'pool is busy' >&2; exit 1; fi
    late=
    if [ -e '{props}/late' ]; then
      read -r late_marker late_count < '{props}/late'
      if [ "$late_count" -le 1 ]; then rm -f '{props}/late'; late=$late_marker
      else printf '%s %s\n' "$late_marker" $((late_count - 1)) > '{props}/late'; fi
    fi
    if [ -e '{props}/datasets-cut' ]; then
      printf 'tank\t0\t0\t0\t0\t/tank\tyes\toff\n'; echo 'cannot iterate filesystems: I/O error' >&2; exit 0
    fi
    # props/datasets-cut-later: this listing finishes, and the next one stops early.
    [ ! -e '{props}/datasets-cut-later' ] || mv '{props}/datasets-cut-later' '{props}/datasets-cut'
    # props/datasets-empty: ZFS printed nothing at all and exited 0; -later from the next one.
    [ ! -e '{props}/datasets-empty' ] || exit 0
    [ ! -e '{props}/datasets-empty-later' ] || mv '{props}/datasets-empty-later' '{props}/datasets-empty'
    if [ -e '{hold_list}' ]; then
      touch '{list_held}'
      while [ -e '{hold_list}' ]; do sleep 0.01; done
    fi
    printf 'tank\t0\t0\t0\t0\t/tank\tyes\toff\n'
    if [ -e '{root}' ]; then
      if [ -e '{incompatible_root}' ]; then root_mountpoint=/tank/ployz; else root_mountpoint=/var/lib/ployz-volumes; fi
      if [ -e '{readonly_root}' ]; then root_readonly=on; else root_readonly=off; fi
      printf 'tank/ployz\t0\t%s\t0\t0\t%s\tno\t%s\n' "$(prop tank/ployz used 0)" "$root_mountpoint" "$root_readonly"
    fi
    if [ -e '{volume}' ]; then
      if [ -e '{mounted}' ]; then state=yes; else state=no; fi
      if [ -e '{incompatible_volume}' ]; then volume_mountpoint=/srv/data; else volume_mountpoint=/var/lib/ployz-volumes/data; fi
      if [ -e '{unbounded_volume}' ]; then refquota=none; else refquota=$(prop tank/ployz/data refquota 1073741824); fi
      if [ -e '{readonly_volume}' ]; then volume_readonly=on; else volume_readonly=off; fi
      printf 'tank/ployz/data\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$refquota" "$(prop tank/ployz/data used 966367642)" "$(prop tank/ployz/data usedbydataset 966367642)" "$(prop tank/ployz/data referenced 966367642)" "$volume_mountpoint" "$state" "$volume_readonly"
    fi
    if [ -e '{descendant}' ]; then
      printf 'tank/ployz/data/child\t536870912\t0\t0\t0\t/var/lib/ployz-volumes/data/child\tno\toff\n'
    fi
    if [ -e '{sibling}' ]; then
      printf 'tank/ployz/sibling\t1073741824\t%s\t%s\t%s\t/var/lib/ployz-volumes/sibling\tno\toff\n' "$(prop tank/ployz/sibling used 0)" "$(prop tank/ployz/sibling usedbydataset 0)" "$(prop tank/ployz/sibling referenced 0)"
    fi
    if [ -e '{seed_volume}' ]; then
      printf 'tank/ployz/{seed}\t%s\t0\t0\t0\t/var/lib/ployz-volumes/{seed}\tno\t%s\n' "$(prop tank/ployz/{seed} refquota 1073741824)" "$(prop tank/ployz/{seed} readonly off)"
    fi
    if [ -e '{seed_child}' ]; then
      printf 'tank/ployz/{seed}/child\t0\t0\t0\t0\t/var/lib/ployz-volumes/{seed}/child\tno\toff\n'
    fi
    if [ -e '{slot}' ] || [ -e '{mirror_root}' ] || [ -e '{mirror}' ] || [ -e '{seed_slot}' ]; then
      printf 'tank/ployz-mirror\t0\t0\t0\t0\t/var/lib/ployz-mirror\tno\ton\n'
    fi
    if [ -e '{slot}' ]; then
      printf 'tank/ployz-mirror/copy\t{slot_bound}\t0\t0\t0\t/var/lib/ployz-mirror/copy\tno\ton\n'
      printf 'tank/ployz-mirror/copy/fs\t{slot_bound}\t0\t0\t0\t/var/lib/ployz-mirror/copy/fs\tno\ton\n'
    fi
    if [ -e '{mirror}' ]; then
      printf 'tank/ployz-mirror/data\t%s\t0\t0\t0\t/var/lib/ployz-mirror/data\tno\ton\n' "$(prop tank/ployz-mirror/data refquota {slot_bound})"
      if [ -e '{mirror_fs}' ]; then
        printf 'tank/ployz-mirror/data/fs\t%s\t%s\t%s\t%s\t/var/lib/ployz-mirror/data/fs\tno\t%s\n' "$(prop tank/ployz-mirror/data/fs refquota {slot_bound})" "$(prop tank/ployz-mirror/data/fs used 0)" "$(prop tank/ployz-mirror/data/fs usedbydataset 0)" "$(prop tank/ployz-mirror/data/fs referenced 0)" "$(prop tank/ployz-mirror/data/fs readonly on)"
      fi
    fi
    if [ -e '{seed_slot}' ]; then
      printf 'tank/ployz-mirror/{seed}\t%s\t0\t0\t0\t/var/lib/ployz-mirror/{seed}\tno\ton\n' "$(prop tank/ployz-mirror/{seed} refquota {slot_bound})"
      if [ -e '{seed_fs}' ]; then
        printf 'tank/ployz-mirror/{seed}/fs\t%s\t%s\t%s\t0\t/var/lib/ployz-mirror/{seed}/fs\tno\t%s\n' "$(prop tank/ployz-mirror/{seed}/fs refquota {slot_bound})" "$(prop tank/ployz-mirror/{seed}/fs used 0)" "$(prop tank/ployz-mirror/{seed}/fs usedbydataset 0)" "$(prop tank/ployz-mirror/{seed}/fs readonly on)"
      fi
      if [ -e '{seed_slot_child}' ]; then
        printf 'tank/ployz-mirror/{seed}/other\t0\t0\t0\t0\t/var/lib/ployz-mirror/{seed}/other\tno\ton\n'
      fi
    fi
    if [ -e '{fenced_root}' ]; then
      printf 'tank/ployz-fenced\t0\t0\t0\t0\tnone\tno\ton\n'
    fi
    if [ -e '{fenced}' ]; then
      printf 'tank/ployz-fenced/data\t%s\t%s\t%s\t%s\tnone\tno\ton\n' "$(prop tank/ployz-fenced/data refquota 1073741824)" "$(prop tank/ployz-fenced/data used 966367642)" "$(prop tank/ployz-fenced/data usedbydataset 966367642)" "$(prop tank/ployz-fenced/data referenced 966367642)"
    fi
    for d in $(trash_datasets); do
      if [ "$d" = tank/ployz-trash ]; then printf 'tank/ployz-trash\t0\t0\t0\t0\tnone\tno\toff\n'; continue; fi
      printf '%s\t%s\t%s\t%s\t%s\tnone\tno\t%s\n' "$d" "$(prop "$d" refquota 0)" "$(prop "$d" used 0)" "$(prop "$d" usedbydataset 0)" "$(prop "$d" referenced 0)" "$(prop "$d" readonly off)"
    done
    [ -z "$late" ] || touch '{fixtures}'/"$late"
    ;;
  'list -Hp -t snapshot -o name,guid,creation -S createtxg -d 1 '*)
    require "${{11}}"
    f='{props}'/"${{11}}/snapshots"
    # props/<dataset>/snapshots-cut: ZFS lost the newest snapshot mid-iteration, said so on
    # stderr, and still exited 0.
    if [ -e "$f-cut" ]; then
      tail -n +2 "$f"; echo 'cannot iterate snapshots: I/O error' >&2; exit 0
    fi
    [ ! -e "$f" ] || cat "$f"
    ;;
  'list -Hp -t snapshot -o name,guid,creation,userrefs -S createtxg -d 1 '*)
    require "${{11}}"
    f='{props}'/"${{11}}/snapshots"
    h='{props}'/"${{11}}/holds"
    [ -e "$f" ] || exit 0
    while IFS="$(printf '\t')" read -r snap guid created; do
      held=0
      if [ -e "$h" ]; then held=$(grep -c "^$snap	" "$h" || true); fi
      printf '%s\t%s\t%s\t%s\n' "$snap" "$guid" "$created" "$held"
    done < "$f"
    ;;
  'get -H -o property,value -s local all '*)
    d='{props}'/"$8"
    [ -d "$d" ] || exit 0
    for f in "$d"/*; do
      [ -f "$f" ] || continue
      case "${{f##*/}}" in snapshots|holds|bookmarks) continue ;; esac
      printf '%s\t%s\n' "${{f##*/}}" "$(cat "$f")"
    done
    ;;
  'get -H -o value guid '*)
    require "$6"
    prop "$6" guid 1
    ;;
  'get -H -r -t filesystem -o name,property,value,source '*)
    require "$9"
    for d in tank/ployz tank/ployz/data tank/ployz/data/child tank/ployz/sibling tank/ployz/{seed}; do
      case "$d" in "$9"|"$9"/*) ;; *) continue ;; esac
      exists "$d" || continue
      for p in $(printf '%s' "$8" | tr ',' ' '); do
        if [ "$p" = guid ]; then
          printf '%s\tguid\t%s\t-\n' "$d" "$(prop "$d" guid 1)"
        elif [ -e '{props}'/"$d/$p" ]; then
          printf '%s\t%s\t%s\tlocal\n' "$d" "$p" "$(prop "$d" "$p" -)"
        elif [ -e '{props}'/inherited/"$d/$p" ]; then
          printf '%s\t%s\t%s\tinherited from tank\n' "$d" "$p" "$(cat '{props}'/inherited/"$d/$p")"
        else
          printf '%s\t%s\t-\t-\n' "$d" "$p"
        fi
      done
    done
    ;;
  'list -Hp -t snapshot -o name,guid,creation,userrefs -S createtxg -r '*)
    require "${{10}}"
    for d in tank/ployz tank/ployz/data tank/ployz/data/child tank/ployz/sibling tank/ployz/{seed}; do
      case "$d" in "${{10}}"|"${{10}}"/*) ;; *) continue ;; esac
      exists "$d" || continue
      f='{props}'/"$d/snapshots"
      h='{props}'/"$d/holds"
      [ -e "$f" ] || continue
      while IFS="$(printf '\t')" read -r snap guid created; do
        count=0
        if [ -e "$h" ]; then count=$(grep -c "^$snap	" "$h" || true); fi
        printf '%s\t%s\t%s\t%s\n' "$snap" "$guid" "$created" "$count"
      done < "$f"
    done
    ;;
  'get -r -H -s local -o value '*)
    require "$9"
    check_property "$8"
    for d in tank/ployz tank/ployz/data tank/ployz/data/child tank/ployz/sibling tank/ployz/{seed} tank/ployz-mirror tank/ployz-mirror/copy tank/ployz-mirror/copy/fs tank/ployz-mirror/data tank/ployz-mirror/data/fs tank/ployz-mirror/{seed} tank/ployz-mirror/{seed}/fs $(trash_datasets); do
      case "$d" in "$9"|"$9"/*) ;; *) continue ;; esac
      exists "$d" || continue
      f='{props}'/"$d/$8"
      [ ! -e "$f" ] || prop "$d" "$8" -
    done
    ;;
  'get -r -H -s local -o name,value '*)
    require "$9"
    check_property "$8"
    for d in tank/ployz tank/ployz/data tank/ployz/data/child tank/ployz/sibling tank/ployz/{seed} $(trash_datasets); do
      case "$d" in "$9"|"$9"/*) ;; *) continue ;; esac
      exists "$d" || continue
      f='{props}'/"$d/$8"
      [ ! -e "$f" ] || printf '%s\t%s\n' "$d" "$(prop "$d" "$8" -)"
    done
    ;;
  'get -H -s local -o value '*)
    require "$8"
    # props/get-cut/<dataset>: ZFS couldn't read the dataset's properties, said so on
    # stderr, and still exited 0.
    [ ! -e '{props}'/get-cut/"$8" ] || {{ echo "cannot get property: I/O error" >&2; exit 0; }}
    check_property "$7"
    f='{props}'/"$8/$7"
    [ ! -e "$f" ] || prop "$8" "$7" -
    ;;
  'get -H -o value '*)
    require "$6"
    # props/inherited/<dataset>/<property> stands for a value the dataset inherits.
    if [ -e '{props}'/"$6/$5" ] || [ ! -e '{props}'/inherited/"$6/$5" ]; then
      prop "$6" "$5" -
    else
      cat '{props}'/inherited/"$6/$5"
    fi
    ;;
  'get -Hp -o value,source '*)
    require "$6"
    [ ! -e '{props}'/get-cut/"$6" ] || {{ echo "cannot get property: I/O error" >&2; exit 0; }}
    # props/source-cut/<dataset>: the row ends partway through its source.
    [ ! -e '{props}'/source-cut/"$6" ] || {{ printf -- '-\tloc\n'; exit 0; }}
    v=$(prop "$6" "$5" -)
    if [ "$v" = - ]; then printf -- '-\t-\n'; else printf '%s\tlocal\n' "$v"; fi
    ;;
  'get -Hp -o name,property,value,source guid,ployz:origin '*)
    require "$6"
    require "$7"
    fs=$7
    guid=$(grep "^$6	" '{props}'/"$fs/snapshots" | cut -f2)
    [ -n "$guid" ] || {{ echo "cannot open '$6': dataset does not exist" >&2; exit 1; }}
    v=$(prop "$fs" ployz:origin -)
    printf '%s\tguid\t%s\t-\n' "$6" "$guid"
    if [ "$v" = - ]; then
      printf '%s\tployz:origin\t-\t-\n%s\tployz:origin\t-\t-\n' "$6" "$fs"
    else
      # props/received/<dataset> stands for a value `zfs receive -p` wrote.
      if [ -e '{props}'/received/"$fs" ]; then source=received; else source=local; fi
      printf '%s\tployz:origin\t%s\tinherited from %s\n%s\tployz:origin\t%s\t%s\n' "$6" "$v" "$fs" "$fs" "$v" "$source"
    fi
    ;;
  'get -Hp -o value written@'*)
    require "$6"
    prop "$6" "$5" 1
    ;;
  'get -Hp -o value refquota tank/ployz/data')
    require "$6"
    if [ -e '{unbounded_volume}' ]; then echo none; else prop "$6" "$5" 1073741824; fi
    ;;
  'get -Hp -o value refquota tank/ployz-mirror/data/fs')
    require "$6"
    prop "$6" "$5" {slot_bound}
    ;;
  'get -Hp -o value '*)
    require "$6"
    prop "$6" "$5" -
    ;;
  'set readonly=on tank/ployz-mirror/data/fs')
    if [ -e '{props}/fail-properties' ]; then echo 'property unavailable' >&2; exit 1; fi
    require tank/ployz-mirror/data/fs
    [ -e '{readonly_lost}' ] || put '{props}/tank/ployz-mirror/data/fs/readonly' on
    ;;
  'set readonly=on tank/ployz/data')
    require "$3"
    touch '{readonly_volume}'
    put '{props}/tank/ployz/data/readonly' on ;;
  'set readonly=off tank/ployz/data')
    require "$3"
    rm -f '{readonly_volume}'
    put '{props}/tank/ployz/data/readonly' off ;;
  'set refreservation='*' tank/ployz-trash')
    # `pool-full` stands for a Pool with no space left: only freeing the slack makes room.
    case "$2" in
      refreservation=none) [ "$(prop tank/ployz-trash refreservation none)" = none ] || touch '{props}/pool-freed' ;;
      *) if [ -e '{props}/pool-full' ]; then echo "cannot set property for 'tank/ployz-trash': size is greater than available space" >&2; exit 1; fi ;;
    esac
    put '{props}'/tank/ployz-trash/refreservation "${{2#*=}}"
    ;;
  'set '*)
    require "$3"
    check_property "${{2%%=*}}"
    put '{props}'/"$3/${{2%%=*}}" "${{2#*=}}"
    ;;
  'inherit '*)
    if [ -e '{inherit_fails}' ]; then echo 'property unavailable' >&2; exit 1; fi
    require "$3"
    rm -f '{props}'/"$3/$2"
    ;;
  'snapshot '*)
    require "$2"
    f='{props}'/"${{2%%@*}}/snapshots"
    mkdir -p "${{f%/*}}"
    if [ -e "$f" ] && grep -q "^$2	" "$f"; then echo "cannot create snapshot '$2': dataset already exists" >&2; exit 1; fi
    if [ -e "$f" ]; then count=$(wc -l < "$f"); else count=0; fi
    {{ printf '%s\t%s\t%s\n' "$2" "$((1000 + count))" "$((1700000000 + count))"; [ ! -e "$f" ] || cat "$f"; }} > "$f.new"
    mv "$f.new" "$f"
    ;;
  'create -o canmount=off -o readonly=off -o mountpoint=/var/lib/ployz-volumes tank/ployz') touch '{root}' ;;
  'create -o refquota=1 tank/ployz/data') touch '{volume}' ;;
  'create -o refquota=1073741824 tank/ployz/data') touch '{volume}' ;;
  'create -o refquota=1073741824 -o ployz:origin='*' tank/ployz/data')
    touch '{volume}'
    put '{props}/tank/ployz/data/ployz:origin' "${{5#ployz:origin=}}" ;;
  'create -o canmount=off -o mountpoint=/var/lib/ployz-mirror -o readonly=on tank/ployz-mirror')
    if exists tank/ployz-mirror; then echo "cannot create 'tank/ployz-mirror': dataset already exists" >&2; exit 1; fi
    touch '{mirror_root}'
    ;;
  'create -o canmount=off -o readonly=on -o refquota='*' -o ployz:trash-restoring='*' tank/ployz-mirror/data')
    if [ -e '{mirror}' ]; then echo "cannot create 'tank/ployz-mirror/data': dataset already exists" >&2; exit 1; fi
    touch '{mirror}'
    mkdir -p '{props}/tank/ployz-mirror/data'
    printf '%s\n' "${{7#refquota=}}" > '{props}/tank/ployz-mirror/data/refquota'
    printf '%s\n' "${{9#ployz:trash-restoring=}}" > '{props}/tank/ployz-mirror/data/ployz:trash-restoring'
    ;;
  'create -o canmount=off -o readonly=on -o refquota='*' tank/ployz-mirror/data')
    if [ -e '{mirror}' ]; then echo "cannot create 'tank/ployz-mirror/data': dataset already exists" >&2; exit 1; fi
    touch '{mirror}'
    mkdir -p '{props}/tank/ployz-mirror/data'
    printf '%s\n' "${{7#refquota=}}" > '{props}/tank/ployz-mirror/data/refquota'
    new_guid
    printf '%s\n' "$guid" > '{props}/tank/ployz-mirror/data/guid'
    ;;
  'create -o canmount=off -o readonly=on -o refquota='*' -o ployz:pull-origin='*' -o ployz:copy-step='*' -o ployz:pull='*' tank/ployz-mirror/{seed}')
    if [ -e '{seed_slot}' ]; then echo "cannot create 'tank/ployz-mirror/{seed}': dataset already exists" >&2; exit 1; fi
    touch '{seed_slot}'
    mkdir -p '{props}/tank/ployz-mirror/{seed}'
    printf '%s\n' "${{7#refquota=}}" > '{props}/tank/ployz-mirror/{seed}/refquota'
    printf '%s\n' "${{9#ployz:pull-origin=}}" > '{props}/tank/ployz-mirror/{seed}/ployz:pull-origin'
    printf '%s\n' "${{11#ployz:copy-step=}}" > '{props}/tank/ployz-mirror/{seed}/ployz:copy-step'
    printf '%s\n' "${{13#ployz:pull=}}" > '{props}/tank/ployz-mirror/{seed}/ployz:pull'
    new_guid
    printf '%s\n' "$guid" > '{props}/tank/ployz-mirror/{seed}/guid'
    ;;
  'create -o canmount=off -o readonly=on -o refquota='*' tank/ployz-mirror/{seed}')
    if [ -e '{seed_slot}' ]; then echo "cannot create 'tank/ployz-mirror/{seed}': dataset already exists" >&2; exit 1; fi
    touch '{seed_slot}'
    mkdir -p '{props}/tank/ployz-mirror/{seed}'
    printf '%s\n' "${{7#refquota=}}" > '{props}/tank/ployz-mirror/{seed}/refquota'
    new_guid
    printf '%s\n' "$guid" > '{props}/tank/ployz-mirror/{seed}/guid'
    ;;
  'create -o canmount=off -o mountpoint=none -o readonly=on tank/ployz-fenced')
    if exists tank/ployz-fenced; then echo "cannot create 'tank/ployz-fenced': dataset already exists" >&2; exit 1; fi
    touch '{fenced_root}'
    ;;
  'rename tank/ployz/data tank/ployz-fenced/data')
    if [ -e '{rename_fails}' ]; then echo 'rename interrupted' >&2; exit 1; fi
    require tank/ployz/data
    exists tank/ployz-fenced || {{ echo "cannot rename to 'tank/ployz-fenced/data': parent does not exist" >&2; exit 1; }}
    ! exists tank/ployz-fenced/data || {{ echo "cannot rename to 'tank/ployz-fenced/data': dataset already exists" >&2; exit 1; }}
    if [ -e '{mounted}' ] && [ -e '{props}/busy-mount' ]; then echo "cannot unmount '/var/lib/ployz-volumes/data': pool or dataset is busy" >&2; exit 1; fi
    keep tank/ployz/data refquota 1073741824
    move_props tank/ployz/data tank/ployz-fenced/data
    rm -f '{volume}' '{mounted}' '{readonly_volume}'
    touch '{fenced}'
    ;;
  'create -o mountpoint=none -o canmount=off tank/ployz-trash')
    if exists tank/ployz-trash; then echo "cannot create 'tank/ployz-trash': dataset already exists" >&2; exit 1; fi
    mkdir '{trash}'
    ;;
  'rename '*' tank/ployz-trash/'*)
    src=$2; dst=$3; id=${{dst#tank/ployz-trash/}}
    if [ -e '{rename_fails}' ]; then echo 'rename interrupted' >&2; exit 1; fi
    if [ -e '{props}/pool-full' ] && [ ! -e '{props}/pool-freed' ]; then echo "cannot rename '$src': out of space" >&2; exit 1; fi
    require "$src"
    exists tank/ployz-trash || {{ echo "cannot rename to '$dst': parent does not exist" >&2; exit 1; }}
    ! exists "$dst" || {{ echo "cannot rename to '$dst': dataset already exists" >&2; exit 1; }}
    child=
    case "$src" in
      tank/ployz/data)
        if [ -e '{mounted}' ] && [ -e '{props}/busy-mount' ]; then echo "cannot unmount '/var/lib/ployz-volumes/data': pool or dataset is busy" >&2; exit 1; fi
        if [ -e '{readonly_volume}' ]; then keep "$src" readonly on; fi
        keep "$src" refquota 1073741824; keep "$src" used 966367642
        rm -f '{volume}' '{mounted}' '{readonly_volume}' ;;
      tank/ployz/{seed})
        keep "$src" refquota 1073741824
        rm -f '{seed_volume}' ;;
      tank/ployz-mirror/data)
        keep "$src" refquota {slot_bound}
        if [ -e '{mirror_fs}' ]; then child=fs; keep "$src/fs" refquota {slot_bound}; fi
        rm -f '{mirror}' '{mirror_fs}' ;;
      tank/ployz-mirror/data/fs)
        keep "$src" refquota {slot_bound}
        rm -f '{mirror_fs}' ;;
      tank/ployz-mirror/{seed})
        keep "$src" refquota {slot_bound}
        if [ -e '{seed_fs}' ]; then child=fs; keep "$src/fs" refquota {slot_bound}; fi
        rm -f '{seed_slot}' '{seed_fs}' ;;
      tank/ployz-mirror/{seed}/fs)
        keep "$src" refquota {slot_bound}
        rm -f '{seed_fs}' ;;
      tank/ployz-mirror/copy) child=fs; rm -f '{slot}' ;;
      *) echo "unexpected fake zfs command: $*" >&2; exit 2 ;;
    esac
    mkdir '{trash}'/"$id"
    [ -z "$child" ] || touch '{trash}'/"$id"/fs
    move_props "$src" "$dst"
    ;;
  'rename tank/ployz-trash/'*)
    src=$2; dst=$3; id=${{src#tank/ployz-trash/}}
    require "$src"
    ! exists "$dst" || {{ echo "cannot rename to '$dst': dataset already exists" >&2; exit 1; }}
    exists "${{dst%/*}}" || {{ echo "cannot rename to '$dst': parent does not exist" >&2; exit 1; }}
    move_props "$src" "$dst"
    case "$dst" in
      tank/ployz/data)
        touch '{volume}'
        [ "$(prop "$dst" readonly off)" != on ] || touch '{readonly_volume}' ;;
      tank/ployz/{seed}) touch '{seed_volume}' ;;
      tank/ployz-mirror/data) touch '{mirror}'; [ ! -e '{trash}'/"$id"/fs ] || touch '{mirror_fs}' ;;
      tank/ployz-mirror/data/fs) touch '{mirror_fs}' ;;
      tank/ployz-mirror/{seed}) touch '{seed_slot}'; [ ! -e '{trash}'/"$id"/fs ] || touch '{seed_fs}' ;;
      tank/ployz-mirror/{seed}/fs) touch '{seed_fs}' ;;
      *) echo "unexpected fake zfs command: $*" >&2; exit 2 ;;
    esac
    rm -rf '{trash}'/"$id"
    ;;
  'destroy -r tank/ployz-trash/'*)
    require "$3"
    rm -rf '{trash}'/"${{3#tank/ployz-trash/}}" '{props}'/"$3"
    ;;
  'mount tank/ployz/data') touch '{mounted}' ;;
  'unmount tank/ployz/data')
    if [ -e '{props}/busy-mount' ]; then echo 'filesystem is busy' >&2; exit 1; fi
    rm -f '{mounted}' ;;
  'rename tank/ployz/data tank/ployz-mirror/data/fs')
    if [ -e '{rename_fails}' ]; then echo 'rename interrupted' >&2; exit 1; fi
    require tank/ployz/data
    require tank/ployz-mirror/data
    if [ -e '{readonly_volume}' ]; then moved_readonly=on; else moved_readonly=off; fi
    rm -f '{volume}' '{mounted}'
    touch '{mirror_fs}'
    rm -rf '{props}/tank/ployz-mirror/data/fs'
    mkdir -p '{props}/tank/ployz-mirror/data/fs'
    if [ -d '{props}/tank/ployz/data' ]; then
      for f in '{props}'/tank/ployz/data/*; do
        [ -f "$f" ] || continue
        sed 's#^tank/ployz/data@#tank/ployz-mirror/data/fs@#' "$f" > '{props}'/tank/ployz-mirror/data/fs/"${{f##*/}}"
      done
      rm -rf '{props}/tank/ployz/data'
    fi
    echo 1073741824 > '{props}/tank/ployz-mirror/data/fs/refquota'
    echo "$moved_readonly" > '{props}/tank/ployz-mirror/data/fs/readonly'
    ;;
  'rename tank/ployz-mirror/data/fs tank/ployz/data')
    if [ -e '{rename_fails}' ]; then echo 'rename interrupted' >&2; exit 1; fi
    require tank/ployz-mirror/data/fs
    exists tank/ployz || {{ echo "cannot rename to 'tank/ployz/data': parent does not exist" >&2; exit 1; }}
    rm -rf '{props}/tank/ployz/data'
    mkdir -p '{props}/tank/ployz/data'
    for f in '{props}'/tank/ployz-mirror/data/fs/*; do
      [ -f "$f" ] || continue
      sed 's#^tank/ployz-mirror/data/fs@#tank/ployz/data@#' "$f" > '{props}'/tank/ployz/data/"${{f##*/}}"
    done
    rm -rf '{props}/tank/ployz-mirror/data/fs'
    if [ "$(prop tank/ployz/data readonly on)" = on ]; then touch '{readonly_volume}'; fi
    rm -f '{mirror_fs}'
    touch '{volume}'
    ;;
  'destroy tank/ployz-mirror')
    if [ -e '{slot}' ] || [ -e '{mirror}' ] || [ -e '{seed_slot}' ] || [ -e '{props}/mirror-child-appears' ]; then
      echo "cannot destroy 'tank/ployz-mirror': filesystem has children" >&2; exit 1
    fi
    rm -f '{mirror_root}'
    ;;
  'destroy tank/ployz-mirror/data')
    require tank/ployz-mirror/data
    if [ -e '{mirror_fs}' ]; then echo 'filesystem has children' >&2; exit 1; fi
    rm -rf '{mirror}' '{props}/tank/ployz-mirror/data'
    ;;
  'rename tank/ployz-mirror/{seed}/fs tank/ployz/{seed}')
    require tank/ployz-mirror/{seed}/fs
    rm -rf '{props}/tank/ployz/{seed}'
    mkdir -p '{props}/tank/ployz/{seed}'
    for f in '{props}'/tank/ployz-mirror/{seed}/fs/*; do
      [ -f "$f" ] || continue
      sed 's#^tank/ployz-mirror/{seed}/fs@#tank/ployz/{seed}@#' "$f" > '{props}'/tank/ployz/{seed}/"${{f##*/}}"
    done
    rm -rf '{props}/tank/ployz-mirror/{seed}/fs'
    rm -f '{seed_fs}'
    touch '{seed_volume}'
    ;;
  'rename tank/ployz/{seed} tank/ployz-mirror/{seed}/fs')
    require tank/ployz/{seed}
    require tank/ployz-mirror/{seed}
    rm -rf '{props}/tank/ployz-mirror/{seed}/fs'
    mkdir -p '{props}/tank/ployz-mirror/{seed}/fs'
    for f in '{props}'/tank/ployz/{seed}/*; do
      [ -f "$f" ] || continue
      sed 's#^tank/ployz/{seed}@#tank/ployz-mirror/{seed}/fs@#' "$f" > '{props}'/tank/ployz-mirror/{seed}/fs/"${{f##*/}}"
    done
    rm -rf '{props}/tank/ployz/{seed}'
    rm -f '{seed_volume}'
    touch '{seed_fs}'
    ;;
  'destroy tank/ployz-mirror/{seed}')
    require tank/ployz-mirror/{seed}
    if [ -e '{seed_fs}' ] || [ -e '{seed_slot_child}' ]; then echo 'filesystem has children' >&2; exit 1; fi
    if [ -s '{props}/tank/ployz-mirror/{seed}/snapshots' ]; then echo 'filesystem has children' >&2; exit 1; fi
    rm -rf '{seed_slot}' '{props}/tank/ployz-mirror/{seed}'
    ;;
  'destroy tank/ployz-mirror/{seed}/fs')
    require tank/ployz-mirror/{seed}/fs
    if [ -s '{props}/tank/ployz-mirror/{seed}/fs/snapshots' ]; then echo 'filesystem has children' >&2; exit 1; fi
    rm -rf '{seed_fs}' '{props}/tank/ployz-mirror/{seed}/fs'
    ;;
  'destroy tank/ployz/{seed}')
    require tank/ployz/{seed}
    if [ -e '{seed_child}' ]; then echo 'filesystem has children' >&2; exit 1; fi
    if [ -s '{props}/tank/ployz/{seed}/snapshots' ]; then echo 'filesystem has children' >&2; exit 1; fi
    rm -rf '{seed_volume}' '{props}/tank/ployz/{seed}'
    ;;
  'destroy -r tank/ployz/{seed}')
    require tank/ployz/{seed}
    rm -rf '{seed_volume}' '{seed_child}' '{props}/tank/ployz/{seed}'
    ;;
  'destroy -r tank/ployz-mirror/{seed}')
    if pid=$(cat '{props}/receive-pid' 2>/dev/null) && kill -0 "$pid" 2>/dev/null; then
      echo 'dataset is busy' >&2; exit 1
    fi
    rm -rf '{seed_slot}' '{seed_fs}' '{seed_slot_child}' '{props}/tank/ployz-mirror/{seed}'
    ;;
  'send tank/ployz/data@'*|'send tank/ployz-mirror/data/fs@'*)
    require "$2"
    f='{props}'/"${{2%%@*}}/snapshots"
    line=$(grep "^$2	" "$f" 2>/dev/null) || {{ echo "cannot open '$2': snapshot does not exist" >&2; exit 1; }}
    guid=$(printf '%s' "$line" | cut -f2)
    begin "$guid"
    printf 'snapshot %s %s\n' "${{2#*@}}" "$guid"
    ;;
  'send -c tank/ployz/data@'*|'send -c tank/ployz-mirror/data/fs@'*)
    require "$3"
    f='{props}'/"${{3%%@*}}/snapshots"
    line=$(grep "^$3	" "$f" 2>/dev/null) || {{ echo "cannot open '$3': snapshot does not exist" >&2; exit 1; }}
    guid=$(printf '%s' "$line" | cut -f2)
    begin "$guid"
    printf 'snapshot %s %s\n' "${{3#*@}}" "$guid"
    ;;
  'send -c -i '*)
    require "$4"
    require "$5"
    f='{props}'/"${{5%%@*}}/snapshots"
    grep -q "^$4	" "$f" 2>/dev/null || {{ echo "cannot open '$4': snapshot does not exist" >&2; exit 1; }}
    line=$(grep "^$5	" "$f" 2>/dev/null) || {{ echo "cannot open '$5': snapshot does not exist" >&2; exit 1; }}
    guid=$(printf '%s' "$line" | cut -f2)
    begin "$guid"
    printf 'snapshot %s %s\n' "${{5#*@}}" "$guid"
    ;;
  'destroy -r tank/ployz-mirror/{seed}/fs')
    require tank/ployz-mirror/{seed}/fs
    if pid=$(cat '{props}/receive-pid' 2>/dev/null) && kill -0 "$pid" 2>/dev/null; then
      echo 'dataset is busy' >&2; exit 1
    fi
    rm -rf '{seed_fs}' '{props}/tank/ployz-mirror/{seed}/fs'
    ;;
  'destroy -r tank/ployz-mirror/data/fs')
    require tank/ployz-mirror/data/fs
    rm -rf '{mirror_fs}' '{props}/tank/ployz-mirror/data/fs'
    ;;
  'destroy -r tank/ployz/data')
    if [ -e '{destroy_fails}' ]; then echo 'dataset is busy' >&2; exit 1; fi
    rm -f '{volume}' '{mounted}'
    ;;
  'destroy -r tank/ployz-mirror/data')
    if pid=$(cat '{props}/receive-pid' 2>/dev/null) && kill -0 "$pid" 2>/dev/null; then
      echo 'dataset is busy' >&2; exit 1
    fi
    rm -rf '{mirror}' '{mirror_fs}' '{props}/tank/ployz-mirror/data'
    ;;
  'destroy '*'@'*)
    require "$2"
    h='{props}'/"${{2%%@*}}/holds"
    if [ -e "$h" ] && grep -q "^$2	" "$h"; then
      echo "cannot destroy '$2': dataset is busy" >&2; exit 1
    fi
    f='{props}'/"${{2%%@*}}/snapshots"
    grep -v "^$2	" "$f" > "$f.new" || true
    mv "$f.new" "$f"
    # props/<dataset>/each-snapshot is what one snapshot holds alone; its parent counts it too.
    d='{props}'/"${{2%%@*}}"
    if [ -e "$d/each-snapshot" ]; then
      each=$(cat "$d/each-snapshot")
      put "$d/usedbysnapshots" "$(($(cat "$d/usedbysnapshots") - each))"
      put "$d/used" "$(($(cat "$d/used") - each))"
      put '{props}/tank/ployz/used' "$(($(cat '{props}/tank/ployz/used') - each))"
    fi
    ;;
  'destroy tank/ployz-trash/'*)
    require "$2"
    if [ -e '{trash}'/"${{2#tank/ployz-trash/}}"/fs ]; then echo 'filesystem has children' >&2; exit 1; fi
    rm -rf '{trash}'/"${{2#tank/ployz-trash/}}" '{props}'/"$2"
    ;;
  'receive -A tank/ployz-mirror/data/fs')
    require tank/ployz-mirror/data/fs
    rm -f '{props}/tank/ployz-mirror/data/fs/receive_resume_token'
    # Like ZFS, aborting an interrupted first receive destroys the dataset it began.
    if [ ! -s '{props}/tank/ployz-mirror/data/fs/snapshots' ]; then
      rm -rf '{mirror_fs}' '{props}/tank/ployz-mirror/data/fs'
    fi
    ;;
  'receive -u -s -o refquota='*)
    # Written first, so a pull's stall watchdog never kills a receive whose pid a test cannot
    # read; in one rename, so a test that sees the file reads the whole pid.
    put '{props}/receive-pid' $$
    eval "fs=\${{$#}}"
    case "$fs" in
      tank/ployz-mirror/data/fs|tank/ployz-mirror/{seed}/fs) ;;
      *) echo "unexpected fake zfs command: $*" >&2; exit 2 ;;
    esac
    # Like OpenZFS, a resumable receive makes its dataset and sets every -o property but
    # refquota, keylocation and sharesmb before it reads any stream data.
    case "$fs" in
      tank/ployz-mirror/data/fs) touch '{mirror_fs}' ;;
      *) touch '{seed_fs}' ;;
    esac
    d='{props}'/"$fs"
    mkdir -p "$d"
    previous=
    for option in "$@"; do
      if [ "$previous" = -o ]; then
        case "$option" in
          refquota=*|keylocation=*|sharesmb=*) ;;
          *) put "$d/${{option%%=*}}" "${{option#*=}}" ;;
        esac
      fi
      previous=$option
    done
    # Apart from the pid, so a departure test can stop a receive that already holds its dataset.
    put '{props}/receive-ready' $$
    while [ -e '{props}/stall-read' ]; do sleep 0.01; done
    head -c 312 >/dev/null
    read -r verb arg guid || verb=empty
    if [ -e '{props}/stall-exit' ]; then cat >/dev/null; exec sleep 30; fi
    # A resumable receive that fails partway names its resume token, as OpenZFS does.
    if [ -e '{props}/receive-fails' ]; then cat >/dev/null; printf 'cannot receive: out of space\nA resuming stream can be generated on the sending system by running:\n    zfs send -t token-1\n' >&2; exit 1; fi
    case "$verb" in
      snapshot)
        rm -f "$d/receive_resume_token"
        count=0; [ ! -e "$d/snapshots" ] || count=$(wc -l < "$d/snapshots")
        {{ printf '%s@%s\t%s\t%s\n' "$fs" "$arg" "$guid" "$((1700000000 + count))"; [ ! -e "$d/snapshots" ] || cat "$d/snapshots"; }} > "$d/snapshots.new"
        mv "$d/snapshots.new" "$d/snapshots"
        # A first receive lands the stream's properties; a lost connection loses them.
        if [ -e '{readonly_lost}' ]; then put "$d/readonly" off; else put "$d/readonly" on; fi
        put "$d/refquota" "${{5#refquota=}}"
        ;;
      break)
        cat >/dev/null
        # Like OpenZFS, it names the resume token in the command that resumes it.
        echo 'cannot receive: connection reset' >&2
        echo 'A resuming stream can be generated on the sending system by running:' >&2
        echo '    zfs send -t token-1' >&2
        put "$d/receive_resume_token" token-1
        put "$d/readonly" off
        exit 1
        ;;
      *) echo "fake zfs receive: unexpected stream $verb" >&2; exit 1 ;;
    esac
    ;;
  *) echo "unexpected fake zfs command: $*" >&2; exit 2 ;;
esac
"#,
        commands = commands.display(),
        pools = pools.escape_default(),
        root = root.display(),
        readonly_root = readonly_root.display(),
        incompatible_root = incompatible_root.display(),
        volume = volume.display(),
        readonly_volume = readonly_volume.display(),
        incompatible_volume = incompatible_volume.display(),
        unbounded_volume = unbounded_volume.display(),
        descendant = descendant.display(),
        sibling = sibling.display(),
        mounted = mounted.display(),
        destroy_fails = destroy_fails.display(),
        rename_fails = rename_fails.display(),
        inherit_fails = inherit_fails.display(),
        list_fails = list_fails.display(),
        hold_list = hold_list.display(),
        list_held = list_held.display(),
        slot = slot.display(),
        mirror_root = mirror_root.display(),
        mirror = mirror.display(),
        mirror_fs = mirror_fs.display(),
        readonly_lost = readonly_lost.display(),
        fenced_root = fenced_root.display(),
        fenced = fenced.display(),
        seed_slot = seed_slot.display(),
        seed_fs = seed_fs.display(),
        seed_volume = seed_volume.display(),
        seed_child = seed_child.display(),
        fixtures = directory.display(),
        seed_slot_child = seed_slot_child.display(),
        slot_bound = SLOT_BOUND_BYTES,
        props = props.display(),
        trash = trash.display(),
        next_guid = next_guid.display(),
    );
    fs::write(&script, script_body).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let zpool = directory.join("zpool");
    let zfs = directory.join("zfs");
    std::os::unix::fs::symlink(&script, &zpool).unwrap();
    std::os::unix::fs::symlink(&script, &zfs).unwrap();
    (zpool, zfs)
}
