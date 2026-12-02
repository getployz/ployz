### volume add --docker on a 2-replica Service (refused)

```console
$ ployz volume add data --docker --mount web:/data
# exit 1
```

stderr:
```
error: data would be attached to web; set replicas to 1, or add it with shared writes on
next: ployz volume add data --mount web:/data --docker --shared-writes --env production --project shop
```

### volume add --docker

```console
$ ployz volume add data --docker --mount api:/data
# exit 0
```

stdout:
```
Staged new Volume data in shop/production.
Storage: Docker volume (no size limit)
```

stderr:
```
! Docker volume (not recommended): no size limit, and it stays out of backups and Server moves as they arrive.
next: ployz deploy
```

### volume add managed (--json)

```console
$ ployz volume add cache --size 1 --mount api:/cache --json
# exit 0
```

stdout:
```
{
  "environment": {
    "id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "name": "production",
    "project": "shop",
    "revision": 12
  },
  "next": "ployz deploy",
  "staged": [
    "volumes.cache",
    "api.mounts.cache"
  ],
  "volume": {
    "id": "f3340eab-40f9-4c84-b483-3c1dea79342e",
    "name": "cache",
    "shared_writes": false,
    "storage": {
      "kind": "provisioned",
      "maximumBytes": 1000000000
    }
  },
  "warnings": [
    "No Server here can host Managed volumes yet, so a Deploy of this one fails until one can: add a Server with Managed volumes, or use --docker instead."
  ]
}
```

### deploy with a Managed volume and no ZFS Server (fails)

```console
$ ployz deploy --yes
# exit 1
```

stderr:
```
api  Volume cache new and empty, Volume data new and empty, Placement changed
web  No setting changes
Add --show-signed to see every detail and the exact text your key signs.
Deploying #7 of shop/production
  api: not started
  web: not started
  Volume cache: not attempted
  Volume data: not attempted
───────────────
4 not attempted
error: Service api: No available Server can host Managed volumes. Add a Server with Managed volumes, or keep this data in a Docker volume instead (ployz volume add NAME --docker).
retry: ployz deploy --yes
```

### volume ls

```console
$ ployz volume ls
# exit 0
```

stdout:
```
VOLUME	STORAGE	SHARED WRITES	MOUNTS	DEPLOYED	NEXT DEPLOY
cache	Managed volume (1 GB limit)	off	api:/cache	no	create
data	Docker volume (no size limit)	off	api:/data	no	create
```

### volume ls --json

```console
$ ployz volume ls --json
# exit 0
```

stdout:
```
{
  "environment": {
    "id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "name": "production",
    "project": "shop",
    "revision": 12
  },
  "volumes": [
    {
      "born": true,
      "change": "create",
      "deployed": false,
      "id": "f3340eab-40f9-4c84-b483-3c1dea79342e",
      "mounts": [
        {
          "path": "/cache",
          "service": "api"
        }
      ],
      "name": "cache",
      "shared_writes": false,
      "storage": {
        "kind": "provisioned",
        "maximumBytes": 1000000000
      },
      "storage_locked": false
    },
    {
      "born": true,
      "change": "create",
      "deployed": false,
      "id": "de6cedfc-808b-4f30-bb0b-353c87d5fc72",
      "mounts": [
        {
          "path": "/data",
          "service": "api"
        }
      ],
      "name": "data",
      "shared_writes": false,
      "storage": {
        "kind": "docker"
      },
      "storage_locked": false
    }
  ]
}
```

### volume inspect

```console
$ ployz volume inspect data
# exit 0
```

stdout:
```
volume = data
storage = Docker volume (no size limit)
storage settings = editable before deployment
shared writes = off
deployed = no
next deploy = create
mounted by = api at /data
```

### volume inspect --json

```console
$ ployz volume inspect data --json
# exit 0
```

stdout:
```
{
  "born": true,
  "change": "create",
  "deployed": false,
  "environment": {
    "id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "name": "production",
    "project": "shop",
    "revision": 12
  },
  "id": "de6cedfc-808b-4f30-bb0b-353c87d5fc72",
  "lineage": "de6cedfc-808b-4f30-bb0b-353c87d5fc72",
  "mounts": [
    {
      "path": "/data",
      "service": "api"
    }
  ],
  "name": "data",
  "shared_writes": false,
  "storage": {
    "kind": "docker"
  },
  "storage_locked": false
}
```

### volume set --shared-writes

```console
$ ployz volume set data --shared-writes
# exit 0
```

stdout:
```
Shared writes on for Volume data in shop/production; this applies now.
```

### volume set --docker (managed -> docker)

```console
$ ployz volume set cache --docker
# exit 0
```

stdout:
```
Staged Volume storage cache in shop/production.
Storage: Docker volume (no size limit)
```

stderr:
```
! Docker volume (not recommended): no size limit, and it stays out of backups and Server moves as they arrive.
next: ployz deploy
```

### volume rename

```console
$ ployz volume rename data store
# exit 0
```

stdout:
```
Staged rename of Volume store in shop/production.
```

stderr:
```
next: ployz deploy
```

### volume rm (never-deployed Managed volume)

```console
$ ployz volume rm cache
# exit 0
```

stdout:
```
Staged removal of Volume cache in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy with volumes

```console
$ ployz deploy --yes
# exit 0
```

stderr:
```
api  Volume store uses existing data, Placement changed, 1 other setting changed
web  No setting changes
Add --show-signed to see every detail and the exact text your key signs.
Needs your yes:
  api: mounts Docker volume data at /data, read-write: data made as data, 2 Dec 07:44 UTC, today (Ployz Cloud calls it store), that no server lists a container using
Deploying #8 of shop/production
  api (depth 0): booting 0/1 (moving copy from beta to alpha)
  web (depth 0): unchanged
  Volume store: pending
  api (depth 0): switching 1/1 (moving copy from beta to alpha)
Deployment #8 Live.
Deployment #8 cleaning up
  api (depth 0): switched 1/1 (moving copy from beta to alpha)
  api: draining old
Deployment #8 stopping_old
  still waiting: api (switched 1/1, moving copy from beta to alpha), Volume store (pending)
Deployment #8 of shop/production
  api (depth 0): switched 1/1, removed from 1 other server (moved copy from beta to alpha)
  Volume store: completed
──────────────────────────────────────────
2 deployed · 1 unchanged · across 1 server
```

### volume ls after deploy

```console
$ ployz volume ls
# exit 0
```

stdout:
```
VOLUME	STORAGE	SHARED WRITES	MOUNTS	DEPLOYED	NEXT DEPLOY
store	Docker volume (no size limit)	on	api:/data	yes	-
```

### volume rm

```console
$ ployz volume rm store
# exit 0
```

stdout:
```
Staged removal of Volume store in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy that deletes a Volume, without --yes

```console
$ ployz deploy
# exit 4
```

stderr:
```
api  Placement changed, 3 other settings changed
web  No setting changes
Add --show-signed to see every detail and the exact text your key signs.
error: Signing this deploy needs your yes, and there's no terminal to ask in. Nothing deployed.
retry: ployz deploy --yes
retry: ployz deploy --approve link
```

### deploy that deletes a Volume --json, without --yes

```console
$ ployz deploy --json
# exit 4
```

stdout:
```
{"at":"2026-12-02T07:45:08Z","event":"note","message":"api  Placement changed, 3 other settings changed"}
{"at":"2026-12-02T07:45:08Z","event":"note","message":"web  No setting changes"}
{"at":"2026-12-02T07:45:08Z","event":"note","message":"Add --show-signed to see every detail and the exact text your key signs."}
{"error":{"cause":[],"code":"confirmation_required","details":{"retry":"ployz --json deploy --approve link","services":["api","web"]},"message":"Signing this deploy needs your yes, and nothing prompts under --json. Nothing deployed."}}
```

### volume inspect unknown

```console
$ ployz volume inspect nope
# exit 1
```

stderr:
```
error: No Volume named nope in Environment production
```

### build without a Cloud Build Grant

```console
$ ployz build --grant x --deployment 1 --commit abc --fingerprint f
# exit 2
```

stderr:
```
error: invalid Build Grant: `ployzgrant1:` followed by unpadded base64url of a 64-byte body
```

