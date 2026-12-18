---
title: Restore a volume
description: Restore a snapshot or a backup into a new volume.
---

A volume's [mirror](mirror-a-volume.md) holds the volume's files as of its latest pull, every 15
minutes. An old copy keeps the last point it held.

## Restore a snapshot into a new volume

[Roll back](volumes.md#roll-back-to-a-snapshot) restores one of a volume's snapshots into a new
volume on the server that writes it, and mounts it in the old one's place:

```sh
ployz volume rollback data --to manual-0193f0c2…
ployz deploy
```

You confirm it with your device, and the old volume stays, not in use. If the command stops before
the new volume is ready, run it again: it finishes that restore instead of making another volume.
If it says the new volume already holds another copy, discard the restored volume and roll back
again.

A restore runs only on the server that writes the volume. A snapshot on another server is refused
with `This Server doesn't write data, so it can't restore it.` Restore on the server that writes
it, or move the service there first with `ployz service move`.

## When the server that wrote a volume is gone

Bring that server back if you can. Otherwise restore a backup into a new volume:

```sh
ployz volume restore data --backup <digest> --into data-restored
```

See [Restore a backup](backups.md#restore-a-backup). A backup holds the data as of when it was
taken, so writes after it are lost.

## Good to know

- **A point is volume data, not a database point in time.** It holds the files as the mirror last
  copied them. A database may need to recover on first start, as after a power cut. For a clean
  dump, see [Back up a database](databases.md#back-up-a-database).
- **Points stay on your servers.** A mirror isn't an offsite backup. For a copy off your servers,
  [back up your volumes](backups.md).
