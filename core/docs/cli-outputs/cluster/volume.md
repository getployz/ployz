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
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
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
    "id": "7ea2063c-64ed-4376-98f1-776e14b79d79",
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
  api  cache  Volume  /cache, new
       data  Volume  /data, new
       Placement  Anywhere → Default region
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
VOLUME	STORAGE	SHARED WRITES	MOUNTS	DEPLOYED	NEXT DEPLOY	SERVER	USED	MIRRORS
cache	Managed volume (1 GB limit)	off	api:/cache	no	create	-	-	-
data	Docker volume (no size limit)	off	api:/data	no	create	-	-	-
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
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
    "name": "production",
    "project": "shop",
    "revision": 12
  },
  "ever_born": [
    {
      "id": "49fccc05-9708-4e3e-abfa-391c0781da11",
      "name": "data",
      "origin": "2a9bf88a00822d06cb7a6ca5846c10f204328c6ec166517f6f675d2e2cc3977a"
    },
    {
      "id": "7ea2063c-64ed-4376-98f1-776e14b79d79",
      "name": "cache",
      "origin": "f73ed5017df8b6a832fe642d438bc54c233b6e6cc4f1f8f9c6bedfe1c46a46d9"
    }
  ],
  "volumes": [
    {
      "born": true,
      "change": "create",
      "deployed": false,
      "id": "7ea2063c-64ed-4376-98f1-776e14b79d79",
      "mounts": [
        {
          "path": "/cache",
          "service": "api"
        }
      ],
      "name": "cache",
      "origin": "f73ed5017df8b6a832fe642d438bc54c233b6e6cc4f1f8f9c6bedfe1c46a46d9",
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
      "id": "49fccc05-9708-4e3e-abfa-391c0781da11",
      "mounts": [
        {
          "path": "/data",
          "service": "api"
        }
      ],
      "name": "data",
      "origin": "2a9bf88a00822d06cb7a6ca5846c10f204328c6ec166517f6f675d2e2cc3977a",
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
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
    "name": "production",
    "project": "shop",
    "revision": 12
  },
  "id": "49fccc05-9708-4e3e-abfa-391c0781da11",
  "lineage": "49fccc05-9708-4e3e-abfa-391c0781da11",
  "mounts": [
    {
      "path": "/data",
      "service": "api"
    }
  ],
  "name": "data",
  "origin": "2a9bf88a00822d06cb7a6ca5846c10f204328c6ec166517f6f675d2e2cc3977a",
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
! api  store  Volume  /data, data made as data, 9 Dec 17:18 UTC, today (Ployz Cloud calls it store), that no server lists a container using
  api  Placement  Anywhere → Default region
       Shared writes  default → vol-49fccc05-9708-4e3e-abfa-391c0781da11
Add --show-signed to see every detail and the exact text your key signs.
Needs your yes:
  api: mounts Docker volume data at /data, read-write: data made as data, 9 Dec 17:18 UTC, today (Ployz Cloud calls it store), that no server lists a container using
Deploying #8 of shop/production
  api (depth 0): stopping old 0/1
  web (depth 0): unchanged
  Volume store: pending
  api (depth 0): stopping old 0/1 · waiting on beta · stopping
  api (depth 0): booting 0/1
Deployment #8 Live.
Deployment #8 of shop/production
  api (depth 0): switched 1/1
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
VOLUME	STORAGE	SHARED WRITES	MOUNTS	DEPLOYED	NEXT DEPLOY	SERVER	USED	MIRRORS
store	Docker volume (no size limit)	on	api:/data	yes	-	-	-	-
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
  api  Placement  Default region → Anywhere
       Mounts  no_copy off, read_only off, target /data, volume vol-49fccc05-9708-4e3e-abfa-391c0781da11 → default
       Shared writes  vol-49fccc05-9708-4e3e-abfa-391c0781da11 → default
       Volumes  reference vol-49fccc05-9708-4e3e-abfa-391c0781da11, source birth made_at 1796836723302, name data, namespace shop-production, nonce e55b9b21732afc2a43039a671207d046, driver name local, options , kind ordinary, labels , name vol-49fccc05-9708-4e3e-abfa-391c0781da11 → default
Add --show-signed to see every detail and the exact text your key signs.
This deletes the data of store. Accept each by name
error: Delete the data of store needs your yes, and there's no terminal to ask in. Nothing deleted.
retry: ployz deploy --yes
```

### deploy that deletes a Volume --json, without --yes

```console
$ ployz deploy --json
# exit 4
```

stdout:
```
{"at":"2026-12-09T17:19:28Z","event":"note","message":"  api  Placement  Default region → Anywhere"}
{"at":"2026-12-09T17:19:28Z","event":"note","message":"       Mounts  no_copy off, read_only off, target /data, volume vol-49fccc05-9708-4e3e-abfa-391c0781da11 → default"}
{"at":"2026-12-09T17:19:28Z","event":"note","message":"       Shared writes  vol-49fccc05-9708-4e3e-abfa-391c0781da11 → default"}
{"at":"2026-12-09T17:19:28Z","event":"note","message":"       Volumes  reference vol-49fccc05-9708-4e3e-abfa-391c0781da11, source birth made_at 1796836723302, name data, namespace shop-production, nonce e55b9b21732afc2a43039a671207d046, driver name local, options , kind ordinary, labels , name vol-49fccc05-9708-4e3e-abfa-391c0781da11 → default"}
{"at":"2026-12-09T17:19:28Z","event":"note","message":"Add --show-signed to see every detail and the exact text your key signs."}
{"error":{"cause":[],"code":"confirmation_required","details":{"accept":["store"],"asked":"Delete the data of store?","does":["This deletes the data of store. Accept each by name"],"retry":"ployz --json deploy --yes","version":"17:5:0.8:5b6be46cbcdf50c0","volumes":[{"deletes":[{"machine_id":"33295477ffc144f7a12803048a4cdca1","name":"shop-production_vol-49fccc05-9708-4e3e-abfa-391c0781da11"}],"docker_volume":"shop-production_vol-49fccc05-9708-4e3e-abfa-391c0781da11","id":"49fccc05-9708-4e3e-abfa-391c0781da11","name":"store"}]},"message":"Delete the data of store needs your yes, and nothing prompts under --json. Nothing deleted."}}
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

