# Ployz Cloud CLI outputs: deploy

Captured by cloud/run.sh against a seeded local Ployz Cloud (dashboard verify), signed in as ada@example.com unless noted. Cloud URL varies per run.

## deployment (seed: Deployment 1 queued; no Server answers)

### deployment ls

```console
$ ployz deployment ls
# exit 0
```

stdout:
```
DEPLOYMENT	STATUS	SAVED REVISION
#1	queued	1
```

### deployment ls --json

```console
$ ployz deployment ls --json
# exit 0
```

stdout:
```
{
  "deployments": [
    {
      "admitted_at": 1796198859,
      "admitted_by": "Ada Lovelace",
      "ci": null,
      "ended_at": null,
      "environment_id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
      "held": false,
      "id": "96e35f6f-19a1-4d55-ad4b-1b83f8b84c41",
      "in_flight": true,
      "message": "Ship everything",
      "number": 1,
      "outcome": null,
      "prune": true,
      "push": null,
      "remove": false,
      "runner": null,
      "saved": 1,
      "services": [],
      "ships": [
        "worker",
        "web",
        "postgres",
        "redis",
        "api"
      ],
      "started_at": null,
      "status": "queued",
      "upload": null
    }
  ],
  "environment": {
    "id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
    "name": "production",
    "project": "shop",
    "revision": 22
  },
  "in_flight": [
    {
      "admitted_at": 1796198859,
      "admitted_by": "Ada Lovelace",
      "ci": null,
      "ended_at": null,
      "environment_id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
      "held": false,
      "id": "96e35f6f-19a1-4d55-ad4b-1b83f8b84c41",
      "in_flight": true,
      "message": "Ship everything",
      "number": 1,
      "outcome": null,
      "prune": true,
      "push": null,
      "remove": false,
      "runner": null,
      "saved": 1,
      "services": [],
      "ships": [
        "worker",
        "web",
        "postgres",
        "redis",
        "api"
      ],
      "started_at": null,
      "status": "queued",
      "upload": null
    }
  ],
  "latest": {
    "admitted_at": 1796198859,
    "admitted_by": "Ada Lovelace",
    "ci": null,
    "ended_at": null,
    "environment_id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
    "held": false,
    "id": "96e35f6f-19a1-4d55-ad4b-1b83f8b84c41",
    "in_flight": true,
    "message": "Ship everything",
    "number": 1,
    "outcome": null,
    "prune": true,
    "push": null,
    "remove": false,
    "runner": null,
    "saved": 1,
    "services": [],
    "ships": [
      "worker",
      "web",
      "postgres",
      "redis",
      "api"
    ],
    "started_at": null,
    "status": "queued",
    "upload": null
  },
  "next_cursor": null
}
```

### deployment show 1

```console
$ ployz deployment show 1
# exit 0
```

stdout:
```
Deployment #1 of shop/production: queued
  api: pending
  postgres: pending
  redis: pending
  web: pending
  worker: pending
  pg-data: pending
  sentry: pending
```

### deployment show 1 --json

```console
$ ployz deployment show 1 --json
# exit 0
```

stdout:
```
{
  "admitted_at": 1796198859,
  "admitted_by": "Ada Lovelace",
  "builds": [],
  "ci": null,
  "ended_at": null,
  "environment": {
    "id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
    "name": "production",
    "project": "shop",
    "revision": 22
  },
  "environment_id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
  "held": false,
  "id": "96e35f6f-19a1-4d55-ad4b-1b83f8b84c41",
  "in_flight": true,
  "message": "Ship everything",
  "namespace": "shop-production",
  "nodes": [
    {
      "id": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0",
      "name": "api",
      "outcome": "pending",
      "rows": [],
      "type": "service"
    },
    {
      "id": "8a40025f-2456-4197-886a-11c369beb4eb",
      "name": "postgres",
      "outcome": "pending",
      "rows": [],
      "type": "service"
    },
    {
      "id": "a8978e1c-f8c3-4db9-a9c7-ca10ad1af9d7",
      "name": "redis",
      "outcome": "pending",
      "rows": [],
      "type": "service"
    },
    {
      "id": "3f9c0bf7-630a-41e9-8bb2-5f7fc6366b8d",
      "name": "web",
      "outcome": "pending",
      "rows": [],
      "type": "service"
    },
    {
      "id": "213c2849-ebfb-474c-b84a-fc1fe099ae58",
      "name": "worker",
      "outcome": "pending",
      "rows": [],
      "type": "service"
    },
    {
      "id": "33a86a50-e234-4c77-9721-7945ed8a1568",
      "name": "pg-data",
      "outcome": "pending",
      "rows": [],
      "type": "volume"
    },
    {
      "id": "4c93179d-f785-44f9-8f70-dab8e9e2abcb",
      "name": "sentry",
      "outcome": "pending",
      "rows": [],
      "type": "config"
    }
  ],
  "number": 1,
  "outcome": null,
  "preview": null,
  "prune": true,
  "push": null,
  "remove": false,
  "rolls_back": [],
  "runner": null,
  "runtime_names": {
    "api": "api",
    "postgres": "postgres",
    "redis": "redis",
    "web": "web",
    "worker": "worker"
  },
  "saved": 1,
  "services": [],
  "ships": [
    "worker",
    "web",
    "postgres",
    "redis",
    "api"
  ],
  "started_at": null,
  "status": "queued",
  "steps": [],
  "trace_id": "96e35f6f19a14d55ad4b1b83f8b84c41",
  "upload": null
}
```

### deployment show unknown number

```console
$ ployz deployment show 99
# exit 1
```

stderr:
```
error: shop/production has no Deployment #99
next: ployz deployment ls --project shop --env production
```

### deployment show unknown number --json

```console
$ ployz deployment show 99 --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"not_found","details":{"follow_up":{"kind":"deployment_list","place":{"environment":"production","project":"shop"}},"next":"ployz deployment ls --project shop --env production"},"message":"shop/production has no Deployment #99"}}
```

### deployment show garbage id

```console
$ ployz deployment show not-an-id
# exit 2
```

stderr:
```
error: Expected a Deployment ID or number
```

### deployment start 1 --detach

```console
$ ployz deployment start 1 --detach
# exit 0
```

stdout:
```
Deployment #1 of shop/production: queued
  api: pending
  postgres: pending
  redis: pending
  web: pending
  worker: pending
  pg-data: pending
  sentry: pending
```

### deployment start 1 (follows; no Server enrolled)

```console
$ ployz deployment start 1
# exit 1
```

stderr:
```
error: This Organization has no servers yet, so nothing deployed. Add one, then deploy again.
next: ployz server add
```

### deployment cancel 1

```console
$ ployz deployment cancel 1
# exit 0
```

stdout:
```
Deployment #1 of shop/production: cancelled
  api: not attempted
  postgres: not attempted
  redis: not attempted
  web: not attempted
  worker: not attempted
  pg-data: not attempted
  sentry: not attempted
```

### deployment cancel 1 again --json

```console
$ ployz deployment cancel 1 --json
# exit 0
```

stdout:
```
{
  "admitted_at": 1796198859,
  "admitted_by": "Ada Lovelace",
  "builds": [],
  "ci": null,
  "ended_at": 1796198941,
  "environment": {
    "id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
    "name": "production",
    "project": "shop",
    "revision": 22
  },
  "environment_id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
  "held": false,
  "id": "96e35f6f-19a1-4d55-ad4b-1b83f8b84c41",
  "in_flight": false,
  "message": "Ship everything",
  "namespace": "shop-production",
  "next": "ployz deployment show 1 --project shop",
  "nodes": [
    {
      "id": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0",
      "name": "api",
      "outcome": "not_attempted",
      "rows": [],
      "type": "service"
    },
    {
      "id": "8a40025f-2456-4197-886a-11c369beb4eb",
      "name": "postgres",
      "outcome": "not_attempted",
      "rows": [],
      "type": "service"
    },
    {
      "id": "a8978e1c-f8c3-4db9-a9c7-ca10ad1af9d7",
      "name": "redis",
      "outcome": "not_attempted",
      "rows": [],
      "type": "service"
    },
    {
      "id": "3f9c0bf7-630a-41e9-8bb2-5f7fc6366b8d",
      "name": "web",
      "outcome": "not_attempted",
      "rows": [],
      "type": "service"
    },
    {
      "id": "213c2849-ebfb-474c-b84a-fc1fe099ae58",
      "name": "worker",
      "outcome": "not_attempted",
      "rows": [],
      "type": "service"
    },
    {
      "id": "33a86a50-e234-4c77-9721-7945ed8a1568",
      "name": "pg-data",
      "outcome": "not_attempted",
      "rows": [],
      "type": "volume"
    },
    {
      "id": "4c93179d-f785-44f9-8f70-dab8e9e2abcb",
      "name": "sentry",
      "outcome": "not_attempted",
      "rows": [],
      "type": "config"
    }
  ],
  "number": 1,
  "outcome": null,
  "preview": null,
  "prune": true,
  "push": null,
  "remove": false,
  "rolls_back": [],
  "runner": null,
  "runtime_names": {
    "api": "api",
    "postgres": "postgres",
    "redis": "redis",
    "web": "web",
    "worker": "worker"
  },
  "saved": 1,
  "services": [],
  "ships": [
    "worker",
    "web",
    "postgres",
    "redis",
    "api"
  ],
  "started_at": null,
  "status": "cancelled",
  "steps": [],
  "trace_id": "96e35f6f19a14d55ad4b1b83f8b84c41",
  "upload": null
}
```

### deployment redeploy 1 --detach

```console
$ ployz deployment redeploy 1 --detach
# exit 0
```

stdout:
```
Deployment #2 of shop/production: queued
  api: pending
  postgres: pending
  redis: pending
  web: pending
  worker: pending
  pg-data: pending
  sentry: pending
```

### deployment redeploy, unknown

```console
$ ployz deployment redeploy 99
# exit 1
```

stderr:
```
error: shop/production has no Deployment #99
next: ployz deployment ls --project shop --env production
```

## deploy

### deploy --plan

```console
$ ployz deploy --plan
# exit 0
```

stdout:
```
api (update)
  api.image: "traefik/whoami:v1.10.3" → "traefik/whoami:v1.11.0"
  api.domains: added myapi.ada.ployz.test
  api.env.FEATURE_SEARCH: null → "on"
worker (update)
  worker.domains: added myworker.ada.ployz.test
Also removes any other service running in this environment; --no-prune keeps them.
Couldn't check ingress: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections.
Decided by the Servers when it runs: which containers start and stop.
```

stderr:
```
next: ployz deploy --project shop --expect-version 22:1:2.1
```

### deploy --plan --json

```console
$ ployz deploy --plan --json
# exit 0
```

stdout:
```
{
  "changes": [
    {
      "comparison": "head",
      "data": null,
      "id": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0",
      "lifecycle": "update",
      "name": "api",
      "restarts": [],
      "row": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0:node",
      "settings": [
        {
          "after": {
            "credentials": false,
            "image": "traefik/whoami:v1.11.0",
            "type": "image"
          },
          "before": {
            "credentials": false,
            "image": "traefik/whoami:v1.10.3",
            "type": "image"
          },
          "canRestore": true,
          "kind": "update",
          "path": "api.source",
          "row": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0:source"
        },
        {
          "after": [
            {
              "prefix": "myapi",
              "targetPort": null
            }
          ],
          "before": [],
          "canRestore": false,
          "hostnames": {
            "myapi": "myapi.ada.ployz.test"
          },
          "kind": "update",
          "path": "api.managedHostnames",
          "row": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0:managedHostnames"
        },
        {
          "after": "on",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "api.env.FEATURE_SEARCH",
          "row": "dc3decc8-9fe1-424d-a4c7-3a8091a2ddb0:variables.FEATURE_SEARCH"
        }
      ],
      "type": "service"
    },
    {
      "comparison": "head",
      "data": null,
      "id": "213c2849-ebfb-474c-b84a-fc1fe099ae58",
      "lifecycle": "update",
      "name": "worker",
      "restarts": [],
      "row": "213c2849-ebfb-474c-b84a-fc1fe099ae58:node",
      "settings": [
        {
          "after": [
            {
              "prefix": "myworker",
              "targetPort": null
            }
          ],
          "before": [],
          "canRestore": false,
          "hostnames": {
            "myworker": "myworker.ada.ployz.test"
          },
          "kind": "update",
          "path": "worker.managedHostnames",
          "row": "213c2849-ebfb-474c-b84a-fc1fe099ae58:managedHostnames"
        }
      ],
      "type": "service"
    }
  ],
  "domain_changes": [
    {
      "change": "added myapi.ada.ployz.test",
      "path": "api.domains"
    },
    {
      "change": "added myworker.ada.ployz.test",
      "path": "worker.domains"
    }
  ],
  "environment": {
    "id": "7a204b70-4e05-48a0-b639-352f1753c2d9",
    "name": "production",
    "project": "shop",
    "revision": 22
  },
  "ingress_unchecked": [
    "Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections"
  ],
  "namespace": "shop-production",
  "next": "ployz --json deploy --project shop --expect-version 22:1:2.1",
  "prunes": true,
  "unresolved": [
    "operations"
  ],
  "version": "22:1:2.1"
}
```

### deploy --detach --message ...

```console
$ ployz deploy --detach --message Ship\ it
# exit 1
```

stderr:
```
error: Couldn't reach your servers, so this device can't sign the deploy. Nothing deployed.
inspect: ployz status --project shop
```

### deploy --detach --json

```console
$ ployz deploy --detach --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unavailable","details":{"inspect":["ployz status --project shop"]},"message":"Couldn't reach your servers, so this device can't sign the deploy. Nothing deployed."}}
```

### deploy (follows; Cloud refuses the Cluster Domain)

```console
$ ployz deploy
# exit 1
```

stderr:
```
error: Couldn't reach your servers, so this device can't sign the deploy. Nothing deployed.
inspect: ployz status --project shop
```

### deploy unknown service

```console
$ ployz deploy nosuch --plan
# exit 1
```

stderr:
```
error: No Service named nosuch to deploy
```

### deploy --expect-version malformed

```console
$ ployz deploy --expect-version 1 --detach
# exit 2
```

stderr:
```
error: invalid value '<VALUE>' for '--expect-version <VERSION>': Use the version ployz diff --json or a refusal gave, such as 3:1:0.1

For more information, try '--help'.
```

### deployment ls after deploys

```console
$ ployz deployment ls
# exit 0
```

stdout:
```
DEPLOYMENT	STATUS	SAVED REVISION
#2	queued	1
#1	cancelled	1
```

## logs / ps / link / up

### ps

```console
$ ployz ps
# exit 1
```

stderr:
```
error: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections
```

### ps --json

```console
$ ployz ps --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unavailable","details":{"refused":[{"machine_id":"0123456789abcdef0123456789abcdef","message":"invalid management connections"}],"unreachable":[]},"message":"Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections"}}
```

### logs

```console
$ ployz logs
# exit 1
```

stderr:
```
error: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections
```

### logs web --json

```console
$ ployz logs web --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"unavailable","details":{"refused":[{"machine_id":"0123456789abcdef0123456789abcdef","message":"invalid management connections"}],"unreachable":[]},"message":"Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections"}}
```

### logs --deployment 1 --build

```console
$ ployz logs --deployment 1 --build
# exit 0
```

stderr:
```
That Deployment built nothing.
```

### link --project shop (from a fresh directory)

```console
$ ployz link --project shop
# exit 0
```

stdout:
```
Linked /tmp/pz-cloud-capture/app to shop/production.
```

stderr:
```
next: ployz status
```

### status after link

```console
$ ployz status
# exit 3
```

stdout:
```
cloud = http://localhost:37769
organization = ada
signed in as = ada@example.com
environment = shop/production
linked from = /tmp/pz-cloud-capture/app
staged = 4 changes
deploying = #2 queued
```

stderr:
```
! Could not check which copies serve or which Servers picked up the new copies: Server 0123456789abcdef0123456789abcdef couldn't give this command access: invalid management connections
next: ployz diff
```

### up in an empty directory

```console
$ ployz up
# exit 2
```

stderr:
```
error: Nothing to deploy: /tmp/pz-cloud-capture/up-app is empty. Run ployz up in your app's directory.
```

### up in a directory with a Dockerfile --detach

```console
$ ployz up --detach
# exit 0
```

stdout:
```
Deployment #1 of up-app/production: queued
  uploaded by Ada Lovelace, sha256 d151b2ea8aab
  up-app: pending
Open https://up-app.ada.ployz.test
Dashboard: http://localhost:37769/cloud/ada/up-app/production
```

stderr:
```
Created Project up-app.
Added Service up-app.
```

### up --json --detach

```console
$ ployz up --json --detach
# exit 0
```

stdout:
```
{"at":"2026-12-02T08:09:13Z","event":"deployment","id":"4c8716c3-6238-433f-a8e0-dab58af6e2a1","number":2,"state":"started"}
{"dashboard":"http://localhost:37769/cloud/ada/up-app/production","deployment":{"admitted_at":1796198952,"admitted_by":"Ada Lovelace","builds":[],"ci":null,"ended_at":null,"environment":{"id":"5e64b938-4ea6-4d40-91a8-d43c6003815f","name":"production","project":"up-app","revision":4},"environment_id":"5e64b938-4ea6-4d40-91a8-d43c6003815f","held":false,"id":"4c8716c3-6238-433f-a8e0-dab58af6e2a1","in_flight":true,"message":null,"namespace":"up-app-production","nodes":[{"id":"2427d573-f2c5-4750-b6bf-df8319c32f4c","name":"up-app","outcome":"pending","rows":[],"type":"service"}],"number":2,"outcome":null,"preview":null,"prune":true,"push":null,"remove":false,"rolls_back":[],"runner":null,"runtime_names":{"up-app":"up-app"},"saved":1,"services":[],"ships":["up-app"],"started_at":null,"status":"queued","steps":[],"trace_id":"4c8716c36238433fa8e0dab58af6e2a1","upload":{"base":null,"digest":"d151b2ea8aabd095f7069ad872414940751f51b6139be8400047d2e6e293a3bc","uploader":"Ada Lovelace"}},"directory":"/tmp/pz-cloud-capture/up-app","next":"ployz deployment show 2","urls":["https://up-app.ada.ployz.test"]}
```

## cloud reset (no founding in progress)

### cloud reset (no -y)

```console
$ ployz cloud reset
# exit 2
```

stderr:
```
error: cloud reset gives up the unfinished founding; stop or erase the founding Server, then confirm with --yes
retry: ployz cloud reset --yes
```

### cloud reset -y

```console
$ ployz cloud reset -y
# exit 1
```

stderr:
```
error: Your Organization's first server already finished joining, so there's no founding to reset. To start over, stop or delete your servers, then forget them under Danger on the Organization page, or run ployz server forget.
```

### cloud reset -y --json

```console
$ ployz cloud reset -y --json
# exit 1
```

stdout:
```
{"error":{"cause":[],"code":"conflict","details":null,"message":"Your Organization's first server already finished joining, so there's no founding to reset. To start over, stop or delete your servers, then forget them under Danger on the Organization page, or run ployz server forget."}}
```

