### project new

```console
$ ployz project new shop
# exit 0
```

stdout:
```
Created Project shop with Environment production.
```

### service add web

```console
$ ployz service add web --image alpine:3.23.3
# exit 0
```

stdout:
```
Staged new Service web in shop/production.
```

stderr:
```
next: ployz deploy
```

### set web.startCommand

```console
$ ployz set web.startCommand=sh\ -c\ \'echo\ started\;\ while\ true\;\ do\ echo\ tick\;\ sleep\ 2\;\ done\'
# exit 0
```

stdout:
```
Staged web.startCommand in shop/production.
```

stderr:
```
next: ployz deploy
```

### set web.replicas

```console
$ ployz set web.replicas=2
# exit 0
```

stdout:
```
Staged web.replicas in shop/production.
```

stderr:
```
next: ployz deploy
```

### service add api

```console
$ ployz service add api --image alpine:3.23.3
# exit 0
```

stdout:
```
Staged new Service api in shop/production.
```

stderr:
```
next: ployz deploy
```

### set api.startCommand

```console
$ ployz set api.startCommand=sh\ -c\ \'echo\ api\ up\;\ sleep\ 100000\'
# exit 0
```

stdout:
```
Staged api.startCommand in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy --plan

```console
$ ployz deploy --plan
# exit 0
```

stdout:
```
api (create)
  api.image: null → "alpine:3.23.3"
  api.startCommand: null → "sh -c 'echo api up; sleep 100000'"
web (create)
  web.image: null → "alpine:3.23.3"
  web.startCommand: null → "sh -c 'echo started; while true; do echo tick; sleep 2; done'"
  web.replicas: 1 → 2
api → default
web → default
Also removes any other service running in this environment; --no-prune keeps them.
```

stderr:
```
next: ployz deploy --expect-version 6:0:0.0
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
      "comparison": "introduction",
      "data": null,
      "id": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f",
      "lifecycle": "create",
      "name": "api",
      "restarts": [],
      "row": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "api.image",
          "row": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f:source"
        },
        {
          "after": "sh -c 'echo api up; sleep 100000'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "api.startCommand",
          "row": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f:startCommand"
        }
      ],
      "type": "service"
    },
    {
      "comparison": "introduction",
      "data": null,
      "id": "08689560-8767-4dea-bb0c-fc80b63c084f",
      "lifecycle": "create",
      "name": "web",
      "restarts": [],
      "row": "08689560-8767-4dea-bb0c-fc80b63c084f:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "web.image",
          "row": "08689560-8767-4dea-bb0c-fc80b63c084f:source"
        },
        {
          "after": "sh -c 'echo started; while true; do echo tick; sleep 2; done'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "web.startCommand",
          "row": "08689560-8767-4dea-bb0c-fc80b63c084f:startCommand"
        },
        {
          "after": 2,
          "before": 1,
          "canRestore": true,
          "kind": "update",
          "path": "web.replicas",
          "row": "08689560-8767-4dea-bb0c-fc80b63c084f:replicas"
        }
      ],
      "type": "service"
    }
  ],
  "environment": {
    "id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "name": "production",
    "project": "shop",
    "revision": 6
  },
  "ingress": [],
  "namespace": "shop-production",
  "next": "ployz --json deploy --expect-version 6:0:0.0",
  "prunes": true,
  "regions": {
    "api": "default",
    "web": "default"
  },
  "unresolved": [
    "operations"
  ],
  "version": "6:0:0.0"
}
```

### deploy (pipe, first deploy)

```console
$ ployz deploy --yes --message first\ deploy
# exit 0
```

stderr:
```
api  New service
web  New service
Add --show-signed to see every detail and the exact text your key signs.
Deploying #1 of shop/production
  api (depth 0): waiting 0/1 (pulling alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659)
  web (depth 0): waiting 0/2 (pulling alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659)
  api (depth 0): booting 0/1
  web (depth 0): booting 0/2
  api (depth 0): switching 1/1
  web (depth 0): switching 2/2
Deployment #1 Live.
Deployment #1 of shop/production
  api (depth 0): switched 1/1
  web (depth 0): switched 2/2
─────────────────────────────
2 deployed · across 3 servers
```

### set web.env (staged change)

```console
$ ployz set web.env.GREETING=hello
# exit 0
```

stdout:
```
Staged web.env.GREETING in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy (live progress) (TTY)

```console
$ ployz deploy --yes --message greeting
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
api  No setting changes
web  1 variable added
Add --show-signed to see every detail and the exact text your key signs.
Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  booting 0/2  0.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  booting 0/2  0.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  booting 0/2  1.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  booting 0/2  1.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  booting 0/2  1.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  booting 0/2  1.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  booting 0/2  1.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  booting 0/2  1.5s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  booting 0/2  1.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  booting 0/2  1.7s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  booting 0/2  1.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  booting 0/2  1.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  booting 0/2  2.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  booting 0/2  2.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  booting 0/2  2.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  booting 0/2  2.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  booting 0/2  2.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  booting 0/2  2.5s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  booting 0/2  2.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  booting 0/2  2.7s



Deployment #2 Live.
Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.8s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.9s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.1s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.2s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.3s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.4s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.5s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.6s



Deployment #2 cleaning up  2/2                                                  depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.7s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 of shop/production  2/2                                           depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  3.0s



Deployment #2 of shop/production
depth 0
  ✔ api  unchanged
  ✔ web  switched 2/2  3.0s
───────────────────────────────────────────
1 deployed · 1 unchanged · across 2 servers
# exit 0
```

### set api.env (staged change)

```console
$ ployz set api.env.MODE=fast
# exit 0
```

stdout:
```
Staged api.env.MODE in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy --json --events (result + NDJSON progress)

```console
$ ployz deploy --yes --json --events /tmp/ployz-cap-home/events.ndjson
# exit 0
```

stdout:
```
{"at":"2026-12-02T07:41:03Z","event":"note","message":"api  1 variable added"}
{"at":"2026-12-02T07:41:03Z","event":"note","message":"web  No setting changes"}
{"at":"2026-12-02T07:41:03Z","event":"note","message":"Add --show-signed to see every detail and the exact text your key signs."}
{"at":"2026-12-02T07:41:03Z","event":"deployment","id":"7520a177-d05d-4497-8c6b-1e162b9125bf","number":3,"state":"started"}
{"at":"2026-12-02T07:41:03Z","deployment":"7520a177-d05d-4497-8c6b-1e162b9125bf","environment":"shop/production","event":"plan","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","type":"service"}]}
{"at":"2026-12-02T07:41:04Z","deployment":"7520a177-d05d-4497-8c6b-1e162b9125bf","event":"service","phase":"booting 0/1","service":"api"}
{"at":"2026-12-02T07:41:04Z","deployment":"7520a177-d05d-4497-8c6b-1e162b9125bf","event":"service","phase":"unchanged","service":"web"}
{"at":"2026-12-02T07:41:04Z","event":"note","message":"Deploying #3 of shop/production"}
{"at":"2026-12-02T07:41:04Z","event":"note","message":"  api (depth 0): booting 0/1"}
{"at":"2026-12-02T07:41:04Z","event":"note","message":"  web (depth 0): unchanged"}
{"at":"2026-12-02T07:41:05Z","event":"note","message":"  api (depth 0): switching 1/1"}
{"at":"2026-12-02T07:41:05Z","deployment":"7520a177-d05d-4497-8c6b-1e162b9125bf","event":"service","phase":"switching 1/1","service":"api"}
{"at":"2026-12-02T07:41:06Z","event":"note","message":"Deployment #3 Live."}
{"at":"2026-12-02T07:41:06Z","event":"note","message":"Deployment #3 cleaning up"}
{"at":"2026-12-02T07:41:06Z","event":"note","message":"  api (depth 0): switched 1/1"}
{"at":"2026-12-02T07:41:06Z","deployment":"7520a177-d05d-4497-8c6b-1e162b9125bf","event":"service","phase":"switched 1/1","service":"api"}
{"at":"2026-12-02T07:41:07Z","event":"note","message":"Deployment #3 stopping_old"}
{"at":"2026-12-02T07:41:38Z","event":"note","message":"Deployment #3 of shop/production"}
{"at":"2026-12-02T07:41:38Z","event":"note","message":"1 deployed · 1 unchanged · across 1 server"}
{"admitted_at":1796197263,"admitted_by":null,"approved":[{"digest":"850bbed71501ac4dd255bc736e6ed2fbeacd2711c44af9b716aadcc18d37ed39","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"api","settings":["variables MODE=fast, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo api up; sleep 100000\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"9d0150c4-13ca-4b6e-bc6b-520308bcce5f\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"},{"digest":"4c159931a36b1b8c367dfb74a709547546e0f07099b238106b4bd3303232aafb","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"web","settings":["variables GREETING=hello, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo started; while true; do echo tick; sleep 2; done\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"08689560-8767-4dea-bb0c-fc80b63c084f\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"}],"builds":[],"ci":null,"ended_at":1796197266,"environment":{"id":"0368a78f-79fc-4f14-a26f-96f29a13db9a","name":"production","project":"shop","revision":8},"environment_id":"0368a78f-79fc-4f14-a26f-96f29a13db9a","held":false,"id":"7520a177-d05d-4497-8c6b-1e162b9125bf","in_flight":false,"live_at":1796197265,"message":null,"namespace":"shop-production","next":"ployz deployment show 3","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","outcome":"deployed","rows":[{"finished_at":1796197266,"history":[{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":1},"state":"pending"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":2},"phase":"starting","serving":false,"state":"running"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796197265,"marks":{"ca496b83f10f44f8ae5c628c08f37684":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796197266,"marks":{"ca496b83f10f44f8ae5c628c08f37684":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796197266,"marks":{"ca496b83f10f44f8ae5c628c08f37684":6},"state":"completed"}],"machine_id":"948c356514904d9586900376f48a4bda","server":"beta","started_at":1796197263,"state":"completed"}],"type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"outcome":{"cause":[],"reason":null,"services":[{"result":"new","service":"api"}],"summary":{"completed":1,"type":"success"},"type":"executed"},"preview":{"dependencies":[],"depths":{"api":0,"web":0},"namespace":"shop-production","operations":[{"display_name":"api-934cce7858fd","index":0,"machine_id":"948c356514904d9586900376f48a4bda","machine_name":"beta","operation":{"machine_id":"948c356514904d9586900376f48a4bda","old_container_id":"107b8feac1fb6bc47433dae9ae4d43dbdbecb74dd6d4e40328e0a75f83431459","skip_health_monitor":false,"spec":{"configs":[],"container":{"cap_add":[],"cap_drop":[],"command":[],"config_mounts":[],"entrypoint":["sh","-c","echo api up; sleep 100000"],"environment":{},"extra_hosts":[],"healthcheck":{"state":"disabled"},"hostname":null,"image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","init":null,"labels":{"cloud.ployz.service.id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f"},"open_stdin":false,"pid_mode":null,"privileged":false,"pull_policy":"missing","resources":{"cpu_nanos":null,"device_reservations":[],"devices":[],"memory_bytes":null,"memory_reservation_bytes":null,"shared_memory_bytes":null,"ulimits":{}},"restart":{"name":"unless-stopped"},"stop_signal":"SIGTERM","stop_timeout_secs":30,"sysctls":{},"tty":false,"user":null,"working_directory":null},"mode":{"mode":"replicated","replicas":1},"mounts":[],"name":"api","placement":{"constraints":["node.labels.region==default"]},"ports":[],"pre_deploy":null,"service_id":"01c3e7c0ba2445b3a36fee6eb49e2358","update":{"monitor_millis":null,"order":"start_first"},"volumes":[]},"type":"replace_container"},"service_name":"api","status":{"type":"pending"}}],"placed_on":{"api":["948c356514904d9586900376f48a4bda"],"web":["1703d190e9484706859888437e9e39f0","742f8b958f2a481284f94f290a1a4101"]},"preserved_volumes":[],"prune_refusal":null,"storage":[],"volumes_to_create":[],"warnings":[],"would_remove":[]},"prune":true,"push":null,"remove":false,"rolls_back":[],"runner":"cli-36ac468a-50bf-4302-99ad-be386f75c4c1","runtime_names":{"api":"api","web":"web"},"saved":3,"services":[],"ships":["web","api"],"started_at":1796197263,"status":"applied","steps":[{"ended_at":1796197263000,"name":"queued","started_at":1796197263000},{"ended_at":1796197263336,"name":"planning","started_at":1796197263239},{"ended_at":1796197263680,"name":"pulling_images","started_at":1796197263347},{"ended_at":1796197265019,"name":"starting","service":"api","started_at":1796197263681},{"ended_at":1796197266007,"name":"waiting_for_new_routes","service":"api","started_at":1796197265118},{"ended_at":1796197265940,"name":"switching_traffic","started_at":1796197265932},{"ended_at":1796197266731,"name":"waiting_for_old_routes","service":"api","started_at":1796197266034},{"ended_at":1796197298174,"name":"stopping_old","service":"api","started_at":1796197266731},{"ended_at":1796197266843,"name":"checking_ingress","started_at":1796197266763},{"ended_at":1796197298181,"name":"recording","started_at":1796197298174}],"trace_id":"7520a177d05d44978c6b1e162b9125bf","upload":null}
```

### deploy --events NDJSON (first 15 lines)

```
{"id":"7520a177-d05d-4497-8c6b-1e162b9125bf","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","outcome":"pending","rows":[],"type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","outcome":"pending","rows":[],"type":"service"}],"number":3,"status":"queued","type":"deployment"}
{"id":"7520a177-d05d-4497-8c6b-1e162b9125bf","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":1},"state":"pending"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":2},"phase":"starting","serving":false,"state":"running"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":3},"phase":"creating_container","serving":false,"state":"running"}],"machine_id":"948c356514904d9586900376f48a4bda","phase":"creating_container","server":"beta","serving":false,"started_at":1796197263,"state":"running"}],"type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"7520a177-d05d-4497-8c6b-1e162b9125bf","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":1},"state":"pending"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":2},"phase":"starting","serving":false,"state":"running"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796197265,"marks":{"ca496b83f10f44f8ae5c628c08f37684":4},"phase":"waiting_for_switch","serving":false,"state":"running"}],"machine_id":"948c356514904d9586900376f48a4bda","phase":"waiting_for_switch","server":"beta","serving":false,"started_at":1796197263,"state":"running"}],"type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"7520a177-d05d-4497-8c6b-1e162b9125bf","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":1},"state":"pending"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":2},"phase":"starting","serving":false,"state":"running"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796197265,"marks":{"ca496b83f10f44f8ae5c628c08f37684":4},"phase":"waiting_for_switch","serving":false,"state":"running"}],"machine_id":"948c356514904d9586900376f48a4bda","server":"beta","started_at":1796197263,"state":"completed"}],"type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"7520a177-d05d-4497-8c6b-1e162b9125bf","nodes":[{"id":"9d0150c4-13ca-4b6e-bc6b-520308bcce5f","name":"api","outcome":"deployed","rows":[{"finished_at":1796197266,"history":[{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":1},"state":"pending"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":2},"phase":"starting","serving":false,"state":"running"},{"at":1796197263,"marks":{"ca496b83f10f44f8ae5c628c08f37684":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796197265,"marks":{"ca496b83f10f44f8ae5c628c08f37684":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796197266,"marks":{"ca496b83f10f44f8ae5c628c08f37684":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796197266,"marks":{"ca496b83f10f44f8ae5c628c08f37684":6},"state":"completed"}],"machine_id":"948c356514904d9586900376f48a4bda","server":"beta","started_at":1796197263,"state":"completed"}],"type":"service"},{"id":"08689560-8767-4dea-bb0c-fc80b63c084f","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"applied","type":"deployment"}
```

### deploy with nothing staged

```console
$ ployz deploy --yes
# exit 0
```

stderr:
```
api  No setting changes
web  No setting changes
Add --show-signed to see every detail and the exact text your key signs.
Nothing changed on the Servers; Deployment #4 shipped version #3.
```

### deploy --detach

```console
$ ployz deploy --yes --detach
# exit 2
```

stderr:
```
error: The hidden local Store runs Deployments in this process, so it can't detach
```

### deployment ls

```console
$ ployz deployment ls
# exit 0
```

stdout:
```
DEPLOYMENT	STATUS	SAVED REVISION
#5	applied	3
#4	applied	3
#3	applied	3
#2	applied	2
#1	applied	1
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
      "admitted_at": 1796197301,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796197301,
      "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
      "held": false,
      "id": "63c5e0de-5a73-4af2-af47-3d720d6199aa",
      "in_flight": false,
      "message": null,
      "number": 5,
      "outcome": {
        "cause": [],
        "reason": null,
        "services": [],
        "summary": {
          "completed": 0,
          "type": "success"
        },
        "type": "executed"
      },
      "prune": true,
      "push": null,
      "remove": false,
      "runner": "cli-9b4d6ff0-1ce1-42af-899b-a15f3b308105",
      "saved": 3,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796197301,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796197299,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796197300,
      "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
      "held": false,
      "id": "b07b8d8b-8681-4c6f-b7ef-5a721d5322f3",
      "in_flight": false,
      "message": null,
      "number": 4,
      "outcome": {
        "cause": [],
        "reason": null,
        "services": [],
        "summary": {
          "completed": 0,
          "type": "success"
        },
        "type": "executed"
      },
      "prune": true,
      "push": null,
      "remove": false,
      "runner": "cli-5132d3ab-58f2-498f-99c8-9a2d8dcb6ffe",
      "saved": 3,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796197299,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796197263,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796197266,
      "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
      "held": false,
      "id": "7520a177-d05d-4497-8c6b-1e162b9125bf",
      "in_flight": false,
      "live_at": 1796197265,
      "message": null,
      "number": 3,
      "outcome": {
        "cause": [],
        "reason": null,
        "services": [
          {
            "result": "new",
            "service": "api"
          }
        ],
        "summary": {
          "completed": 1,
          "type": "success"
        },
        "type": "executed"
      },
      "prune": true,
      "push": null,
      "remove": false,
      "runner": "cli-36ac468a-50bf-4302-99ad-be386f75c4c1",
      "saved": 3,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796197263,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796197224,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796197228,
      "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
      "held": false,
      "id": "017cd2a1-8084-441b-970c-71b1b5bd4f2c",
      "in_flight": false,
      "live_at": 1796197227,
      "message": "greeting",
      "number": 2,
      "outcome": {
        "cause": [],
        "reason": null,
        "services": [
          {
            "result": "new",
            "service": "web"
          }
        ],
        "summary": {
          "completed": 2,
          "type": "success"
        },
        "type": "executed"
      },
      "prune": true,
      "push": null,
      "remove": false,
      "runner": "cli-94f5a7c0-2066-4fc8-b499-13e88ce495d3",
      "saved": 2,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796197224,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796197216,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796197223,
      "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
      "held": false,
      "id": "91b625f5-57f5-45bf-8613-5f1b35dcc68b",
      "in_flight": false,
      "live_at": 1796197223,
      "message": "first deploy",
      "number": 1,
      "outcome": {
        "cause": [],
        "reason": null,
        "services": [
          {
            "result": "new",
            "service": "web"
          },
          {
            "result": "new",
            "service": "api"
          }
        ],
        "summary": {
          "completed": 3,
          "type": "success"
        },
        "type": "executed"
      },
      "prune": true,
      "push": null,
      "remove": false,
      "runner": "cli-5ceef913-d487-4bd0-b33c-4b8f384fc3df",
      "saved": 1,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796197216,
      "status": "applied",
      "upload": null
    }
  ],
  "environment": {
    "id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "in_flight": [],
  "latest": {
    "admitted_at": 1796197301,
    "admitted_by": null,
    "ci": null,
    "ended_at": 1796197301,
    "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "held": false,
    "id": "63c5e0de-5a73-4af2-af47-3d720d6199aa",
    "in_flight": false,
    "message": null,
    "number": 5,
    "outcome": {
      "cause": [],
      "reason": null,
      "services": [],
      "summary": {
        "completed": 0,
        "type": "success"
      },
      "type": "executed"
    },
    "prune": true,
    "push": null,
    "remove": false,
    "runner": "cli-9b4d6ff0-1ce1-42af-899b-a15f3b308105",
    "saved": 3,
    "services": [],
    "ships": [
      "web",
      "api"
    ],
    "started_at": 1796197301,
    "status": "applied",
    "upload": null
  },
  "next_cursor": null
}
```

### deployment show

```console
$ ployz deployment show 91b625f5-57f5-45bf-8613-5f1b35dcc68b
# exit 0
```

stdout:
```
Deployment #1 of shop/production: applied
  Live at 2026-12-02T07:40:23+00:00
  web: serves its new copies
  api: serves its new copies
  api: deployed
  web: deployed
  Steps:
    queued                      +0ms      0ms
    planning                    +142ms    108ms
    pulling_images              +265ms    4.1s
    starting api                +4.2s     2.1s
    starting web                +4.3s     2.1s
    waiting_for_new_routes web  +6.5s     813ms
    waiting_for_new_routes api  +6.5s     594ms
    waiting_for_switch api      +7.1s     214ms
    switching_traffic           +7.3s     9ms
    recording                   +7.3s     131ms
    checking_ingress            +7.3s     86ms
```

### deployment show --json

```console
$ ployz deployment show 91b625f5-57f5-45bf-8613-5f1b35dcc68b --json
# exit 0
```

stdout:
```
{
  "admitted_at": 1796197216,
  "admitted_by": null,
  "builds": [],
  "ci": null,
  "ended_at": 1796197223,
  "environment": {
    "id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "environment_id": "0368a78f-79fc-4f14-a26f-96f29a13db9a",
  "held": false,
  "id": "91b625f5-57f5-45bf-8613-5f1b35dcc68b",
  "in_flight": false,
  "live_at": 1796197223,
  "message": "first deploy",
  "namespace": "shop-production",
  "nodes": [
    {
      "id": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f",
      "name": "api",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796197223,
          "history": [
            {
              "at": 1796197216,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 1
              },
              "state": "pending"
            },
            {
              "at": 1796197220,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 4
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197220,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 5
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197222,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 12
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197223,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 15
              },
              "state": "completed"
            }
          ],
          "machine_id": "948c356514904d9586900376f48a4bda",
          "server": "beta",
          "started_at": 1796197220,
          "state": "completed"
        }
      ],
      "type": "service"
    },
    {
      "id": "08689560-8767-4dea-bb0c-fc80b63c084f",
      "name": "web",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796197223,
          "history": [
            {
              "at": 1796197216,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 2
              },
              "state": "pending"
            },
            {
              "at": 1796197220,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 8
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197220,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 9
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197222,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 10
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197223,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 13
              },
              "state": "completed"
            }
          ],
          "machine_id": "1703d190e9484706859888437e9e39f0",
          "server": "alpha",
          "started_at": 1796197220,
          "state": "completed"
        },
        {
          "finished_at": 1796197223,
          "history": [
            {
              "at": 1796197216,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 3
              },
              "state": "pending"
            },
            {
              "at": 1796197220,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 6
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197220,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 7
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197222,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 11
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796197223,
              "marks": {
                "834f014ed49341e9a52def15f770f5df": 14
              },
              "state": "completed"
            }
          ],
          "machine_id": "742f8b958f2a481284f94f290a1a4101",
          "server": "gamma",
          "started_at": 1796197220,
          "state": "completed"
        }
      ],
      "type": "service"
    }
  ],
  "number": 1,
  "outcome": {
    "cause": [],
    "reason": null,
    "services": [
      {
        "result": "new",
        "service": "web"
      },
      {
        "result": "new",
        "service": "api"
      }
    ],
    "summary": {
      "completed": 3,
      "type": "success"
    },
    "type": "executed"
  },
  "preview": {
    "dependencies": [],
    "depths": {
      "api": 0,
      "web": 0
    },
    "namespace": "shop-production",
    "operations": [
      {
        "display_name": null,
        "index": 0,
        "machine_id": "742f8b958f2a481284f94f290a1a4101",
        "machine_name": "gamma",
        "operation": {
          "machine_id": "742f8b958f2a481284f94f290a1a4101",
          "skip_health_monitor": false,
          "spec": {
            "configs": [],
            "container": {
              "cap_add": [],
              "cap_drop": [],
              "command": [],
              "config_mounts": [],
              "entrypoint": [
                "sh",
                "-c",
                "echo started; while true; do echo tick; sleep 2; done"
              ],
              "environment": {},
              "extra_hosts": [],
              "healthcheck": {
                "state": "disabled"
              },
              "hostname": null,
              "image": "alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659",
              "init": null,
              "labels": {
                "cloud.ployz.service.id": "08689560-8767-4dea-bb0c-fc80b63c084f"
              },
              "open_stdin": false,
              "pid_mode": null,
              "privileged": false,
              "pull_policy": "missing",
              "resources": {
                "cpu_nanos": null,
                "device_reservations": [],
                "devices": [],
                "memory_bytes": null,
                "memory_reservation_bytes": null,
                "shared_memory_bytes": null,
                "ulimits": {}
              },
              "restart": {
                "name": "unless-stopped"
              },
              "stop_signal": "SIGTERM",
              "stop_timeout_secs": 30,
              "sysctls": {},
              "tty": false,
              "user": null,
              "working_directory": null
            },
            "mode": {
              "mode": "replicated",
              "replicas": 2
            },
            "mounts": [],
            "name": "web",
            "placement": {
              "constraints": [
                "node.labels.region==default"
              ]
            },
            "ports": [],
            "pre_deploy": null,
            "service_id": "3f59052643214399beebc83da489626e",
            "update": {
              "monitor_millis": null,
              "order": "start_first"
            },
            "volumes": []
          },
          "type": "run_container"
        },
        "service_name": "web",
        "status": {
          "type": "pending"
        }
      },
      {
        "display_name": null,
        "index": 1,
        "machine_id": "1703d190e9484706859888437e9e39f0",
        "machine_name": "alpha",
        "operation": {
          "machine_id": "1703d190e9484706859888437e9e39f0",
          "skip_health_monitor": false,
          "spec": {
            "configs": [],
            "container": {
              "cap_add": [],
              "cap_drop": [],
              "command": [],
              "config_mounts": [],
              "entrypoint": [
                "sh",
                "-c",
                "echo started; while true; do echo tick; sleep 2; done"
              ],
              "environment": {},
              "extra_hosts": [],
              "healthcheck": {
                "state": "disabled"
              },
              "hostname": null,
              "image": "alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659",
              "init": null,
              "labels": {
                "cloud.ployz.service.id": "08689560-8767-4dea-bb0c-fc80b63c084f"
              },
              "open_stdin": false,
              "pid_mode": null,
              "privileged": false,
              "pull_policy": "missing",
              "resources": {
                "cpu_nanos": null,
                "device_reservations": [],
                "devices": [],
                "memory_bytes": null,
                "memory_reservation_bytes": null,
                "shared_memory_bytes": null,
                "ulimits": {}
              },
              "restart": {
                "name": "unless-stopped"
              },
              "stop_signal": "SIGTERM",
              "stop_timeout_secs": 30,
              "sysctls": {},
              "tty": false,
              "user": null,
              "working_directory": null
            },
            "mode": {
              "mode": "replicated",
              "replicas": 2
            },
            "mounts": [],
            "name": "web",
            "placement": {
              "constraints": [
                "node.labels.region==default"
              ]
            },
            "ports": [],
            "pre_deploy": null,
            "service_id": "3f59052643214399beebc83da489626e",
            "update": {
              "monitor_millis": null,
              "order": "start_first"
            },
            "volumes": []
          },
          "type": "run_container"
        },
        "service_name": "web",
        "status": {
          "type": "pending"
        }
      },
      {
        "display_name": null,
        "index": 2,
        "machine_id": "948c356514904d9586900376f48a4bda",
        "machine_name": "beta",
        "operation": {
          "machine_id": "948c356514904d9586900376f48a4bda",
          "skip_health_monitor": false,
          "spec": {
            "configs": [],
            "container": {
              "cap_add": [],
              "cap_drop": [],
              "command": [],
              "config_mounts": [],
              "entrypoint": [
                "sh",
                "-c",
                "echo api up; sleep 100000"
              ],
              "environment": {},
              "extra_hosts": [],
              "healthcheck": {
                "state": "disabled"
              },
              "hostname": null,
              "image": "alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659",
              "init": null,
              "labels": {
                "cloud.ployz.service.id": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f"
              },
              "open_stdin": false,
              "pid_mode": null,
              "privileged": false,
              "pull_policy": "missing",
              "resources": {
                "cpu_nanos": null,
                "device_reservations": [],
                "devices": [],
                "memory_bytes": null,
                "memory_reservation_bytes": null,
                "shared_memory_bytes": null,
                "ulimits": {}
              },
              "restart": {
                "name": "unless-stopped"
              },
              "stop_signal": "SIGTERM",
              "stop_timeout_secs": 30,
              "sysctls": {},
              "tty": false,
              "user": null,
              "working_directory": null
            },
            "mode": {
              "mode": "replicated",
              "replicas": 1
            },
            "mounts": [],
            "name": "api",
            "placement": {
              "constraints": [
                "node.labels.region==default"
              ]
            },
            "ports": [],
            "pre_deploy": null,
            "service_id": "01c3e7c0ba2445b3a36fee6eb49e2358",
            "update": {
              "monitor_millis": null,
              "order": "start_first"
            },
            "volumes": []
          },
          "type": "run_container"
        },
        "service_name": "api",
        "status": {
          "type": "pending"
        }
      }
    ],
    "placed_on": {
      "api": [
        "948c356514904d9586900376f48a4bda"
      ],
      "web": [
        "1703d190e9484706859888437e9e39f0",
        "742f8b958f2a481284f94f290a1a4101"
      ]
    },
    "preserved_volumes": [],
    "prune_refusal": null,
    "storage": [],
    "volumes_to_create": [],
    "warnings": [],
    "would_remove": []
  },
  "prune": true,
  "push": null,
  "remove": false,
  "rolls_back": [
    2,
    3,
    4,
    5
  ],
  "runner": "cli-5ceef913-d487-4bd0-b33c-4b8f384fc3df",
  "runtime_names": {
    "api": "api",
    "web": "web"
  },
  "saved": 1,
  "services": [],
  "ships": [
    "web",
    "api"
  ],
  "started_at": 1796197216,
  "status": "applied",
  "steps": [
    {
      "ended_at": 1796197216000,
      "name": "queued",
      "started_at": 1796197216000
    },
    {
      "ended_at": 1796197216250,
      "name": "planning",
      "started_at": 1796197216142
    },
    {
      "ended_at": 1796197220318,
      "name": "pulling_images",
      "started_at": 1796197216265
    },
    {
      "ended_at": 1796197222398,
      "name": "starting",
      "service": "api",
      "started_at": 1796197220250
    },
    {
      "ended_at": 1796197222389,
      "name": "starting",
      "service": "web",
      "started_at": 1796197220253
    },
    {
      "ended_at": 1796197223288,
      "name": "waiting_for_new_routes",
      "service": "web",
      "started_at": 1796197222475
    },
    {
      "ended_at": 1796197223084,
      "name": "waiting_for_new_routes",
      "service": "api",
      "started_at": 1796197222490
    },
    {
      "ended_at": 1796197223298,
      "name": "waiting_for_switch",
      "service": "api",
      "started_at": 1796197223084
    },
    {
      "ended_at": 1796197223297,
      "name": "switching_traffic",
      "started_at": 1796197223288
    },
    {
      "ended_at": 1796197223429,
      "name": "recording",
      "started_at": 1796197223298
    },
    {
      "ended_at": 1796197223416,
      "name": "checking_ingress",
      "started_at": 1796197223330
    }
  ],
  "trace_id": "91b625f557f545bf86135f1b35dcc68b",
  "upload": null
}
```

### deployment show unknown

```console
$ ployz deployment show 01ZZZZZZZZZZZZZZZZZZZZZZZZ
# exit 2
```

stderr:
```
error: Expected a Deployment ID or number
```

### set bad image

```console
$ ployz set web.image=alpine:does-not-exist
# exit 0
```

stdout:
```
Staged web.image in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy that fails (bad image, live progress) (TTY)

```console
$ ployz deploy --yes
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
error: Couldn't ask docker.io for web's image digest.
  cause: Registry error: url https://index.docker.io/v2/library/alpine/manifests/does-not-exist, envelope: OCI API errors: [OCI API error: manifest unknown]
next: ployz set 'web.image=alpine@sha256:…'
# exit 1
```

### deploy that fails (pipe)

```console
$ ployz deploy --yes
# exit 1
```

stderr:
```
error: Couldn't ask docker.io for web's image digest.
  cause: Registry error: url https://index.docker.io/v2/library/alpine/manifests/does-not-exist, envelope: OCI API errors: [OCI API error: manifest unknown]
next: ployz set 'web.image=alpine@sha256:…'
```

### restore image

```console
$ ployz set web.image=alpine:3.23.3
# exit 0
```

stdout:
```
Staged web.image in shop/production.
```

stderr:
```
next: ployz deploy
```

### deploy restore

```console
$ ployz deploy --yes
# exit 0
```

stderr:
```
api  No setting changes
web  No setting changes
Add --show-signed to see every detail and the exact text your key signs.
Nothing changed on the Servers; Deployment #6 shipped version #3.
```

