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
1 other change is staged in shop/production.
inspect: ployz diff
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
1 other change is staged in shop/production.
inspect: ployz diff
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
2 other changes are staged in shop/production.
inspect: ployz diff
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
Decision: allow. This deploy is allowed: this computer runs its Config Store.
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
  "automatic_deploys": null,
  "changes": [
    {
      "comparison": "introduction",
      "data": null,
      "id": "315162d8-450d-484a-acb6-827829622b7f",
      "lifecycle": "create",
      "name": "api",
      "restarts": [],
      "row": "315162d8-450d-484a-acb6-827829622b7f:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "api.image",
          "row": "315162d8-450d-484a-acb6-827829622b7f:source"
        },
        {
          "after": "sh -c 'echo api up; sleep 100000'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "api.startCommand",
          "row": "315162d8-450d-484a-acb6-827829622b7f:startCommand"
        }
      ],
      "type": "service"
    },
    {
      "comparison": "introduction",
      "data": null,
      "id": "d1415329-5cea-4941-80df-4c5b55456fa8",
      "lifecycle": "create",
      "name": "web",
      "restarts": [],
      "row": "d1415329-5cea-4941-80df-4c5b55456fa8:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "web.image",
          "row": "d1415329-5cea-4941-80df-4c5b55456fa8:source"
        },
        {
          "after": "sh -c 'echo started; while true; do echo tick; sleep 2; done'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "web.startCommand",
          "row": "d1415329-5cea-4941-80df-4c5b55456fa8:startCommand"
        },
        {
          "after": 2,
          "before": 1,
          "canRestore": true,
          "kind": "update",
          "path": "web.replicas",
          "row": "d1415329-5cea-4941-80df-4c5b55456fa8:replicas"
        }
      ],
      "type": "service"
    }
  ],
  "decision": "allow",
  "environment": {
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
    "name": "production",
    "project": "shop",
    "revision": 6
  },
  "ingress": [],
  "namespace": "shop-production",
  "needs_yes": false,
  "next": "ployz --json deploy --expect-version 6:0:0.0",
  "prunes": true,
  "reason": "This deploy is allowed: this computer runs its Config Store.",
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
  api  Image  alpine:3.23.3  2510918
       Variables  PORT
       Start command  entrypoint sh -c "echo api up; sleep 100000"
       Health check  Off
       Stop signal  SIGTERM
       New service
  web  Image  alpine:3.23.3  2510918
       Variables  PORT
       Start command  entrypoint sh -c "echo started; while true; do echo tick; sleep 2; done"
       Health check  Off
       Stop signal  SIGTERM
       New service
Add --show-signed to see every detail and the exact text your key signs.
Deploying #1 of shop/production
  api (depth 0): waiting 0/1 (pulling alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659)
  web (depth 0): waiting 0/2 (pulling alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659)
  api (depth 0): pulling 0/1
  web (depth 0): pulling 0/2
  api (depth 0): booting 0/1
  web (depth 0): booting 0/2
  api (depth 0): booting 0/1 · waiting on beta · creating
  web (depth 0): booting 0/2 · waiting on gamma · creating
  api (depth 0): switching 1/1
  web (depth 0): booting 0/2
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
  web  Variables  +GREETING
Add --show-signed to see every detail and the exact text your key signs.
Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  booting 0/2  0.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  booting 0/2  0.7s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  booting 0/2  0.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  booting 0/2  0.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  booting 0/2  1.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  booting 0/2  1.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  booting 0/2  1.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  booting 0/2  1.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  booting 0/2  1.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  booting 0/2  1.5s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  booting 0/2  1.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  booting 0/2  1.7s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  booting 0/2  1.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  booting 0/2  1.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  booting 0/2  2.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  booting 0/2  2.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  booting 0/2  2.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  booting 0/2  2.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  booting 0/2  2.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  booting 0/2  2.5s



Deployment #2 Live.
Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 of shop/production  2/2                                           depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  1.0s



Deployment #2 of shop/production
depth 0
  ✔ api  unchanged
  ✔ web  switched 2/2  1.0s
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
{"at":"2026-12-09T17:15:21Z","event":"note","message":"  api  Variables  +MODE"}
{"at":"2026-12-09T17:15:21Z","event":"note","message":"Add --show-signed to see every detail and the exact text your key signs."}
{"at":"2026-12-09T17:15:21Z","event":"deployment","id":"314b6b89-498f-4e7b-b318-d2ee32c8873d","number":3,"state":"started"}
{"at":"2026-12-09T17:15:21Z","deployment":"314b6b89-498f-4e7b-b318-d2ee32c8873d","environment":"shop/production","event":"plan","nodes":[{"id":"315162d8-450d-484a-acb6-827829622b7f","name":"api","type":"service"},{"id":"d1415329-5cea-4941-80df-4c5b55456fa8","name":"web","type":"service"}]}
{"at":"2026-12-09T17:15:22Z","deployment":"314b6b89-498f-4e7b-b318-d2ee32c8873d","event":"service","phase":"booting 0/1","service":"api"}
{"at":"2026-12-09T17:15:22Z","deployment":"314b6b89-498f-4e7b-b318-d2ee32c8873d","event":"service","phase":"unchanged","service":"web"}
{"at":"2026-12-09T17:15:22Z","event":"note","message":"Deploying #3 of shop/production"}
{"at":"2026-12-09T17:15:22Z","event":"note","message":"  api (depth 0): booting 0/1"}
{"at":"2026-12-09T17:15:22Z","event":"note","message":"  web (depth 0): unchanged"}
{"at":"2026-12-09T17:15:23Z","event":"note","message":"  api (depth 0): switching 1/1"}
{"at":"2026-12-09T17:15:23Z","deployment":"314b6b89-498f-4e7b-b318-d2ee32c8873d","event":"service","phase":"switching 1/1","service":"api"}
{"at":"2026-12-09T17:15:24Z","event":"note","message":"Deployment #3 Live."}
{"at":"2026-12-09T17:15:24Z","event":"note","message":"Deployment #3 stopping_old"}
{"at":"2026-12-09T17:15:24Z","event":"note","message":"  api (depth 0): switched 1/1"}
{"at":"2026-12-09T17:15:24Z","deployment":"314b6b89-498f-4e7b-b318-d2ee32c8873d","event":"service","phase":"switched 1/1","service":"api"}
{"at":"2026-12-09T17:16:00Z","event":"note","message":"Deployment #3 of shop/production"}
{"at":"2026-12-09T17:16:00Z","event":"note","message":"1 deployed · 1 unchanged · across 1 server"}
{"admitted_at":1796836521,"admitted_by":null,"approved":[{"digest":"da7b63434bb6c4fe7124bb694853e408ac96667cd5fdac7f4782732f2013f48b","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"api","settings":["variables MODE=fast, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo api up; sleep 100000\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"315162d8-450d-484a-acb6-827829622b7f\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"},{"digest":"3e021e7ad065a3e2caf80309d4da197ffc0c4fb55da3406ea1fb8d4668f48111","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"web","settings":["variables GREETING=hello, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo started; while true; do echo tick; sleep 2; done\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"d1415329-5cea-4941-80df-4c5b55456fa8\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"}],"builds":[],"ci":null,"ended_at":1796836523,"environment":{"id":"8648e073-2beb-4071-835f-51e48bddc845","name":"production","project":"shop","revision":8},"environment_id":"8648e073-2beb-4071-835f-51e48bddc845","held":false,"id":"314b6b89-498f-4e7b-b318-d2ee32c8873d","in_flight":false,"live_at":1796836523,"message":null,"namespace":"shop-production","next":"ployz deployment show 3","nodes":[{"id":"315162d8-450d-484a-acb6-827829622b7f","name":"api","outcome":"deployed","rows":[{"finished_at":1796836523,"history":[{"at":1796836521,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":1},"state":"pending"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":2},"phase":"starting","serving":false,"state":"running"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":6},"state":"completed"}],"machine_id":"33295477ffc144f7a12803048a4cdca1","server":"beta","started_at":1796836522,"state":"completed"}],"type":"service"},{"id":"d1415329-5cea-4941-80df-4c5b55456fa8","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"outcome":{"cause":[],"reason":null,"services":[{"result":"new","service":"api"}],"summary":{"completed":1,"type":"success"},"type":"executed"},"preview":{"dependencies":[],"depths":{"api":0,"web":0},"namespace":"shop-production","operations":[{"display_name":"api-99fae746a2b9","index":0,"machine_id":"33295477ffc144f7a12803048a4cdca1","machine_name":"beta","operation":{"machine_id":"33295477ffc144f7a12803048a4cdca1","old_container_id":"c590e50225849c6376a14db3714c3a84146467888304601d4d261a5d96380789","skip_health_monitor":false,"spec":{"configs":[],"container":{"cap_add":[],"cap_drop":[],"command":[],"config_mounts":[],"entrypoint":["sh","-c","echo api up; sleep 100000"],"environment":{},"extra_hosts":[],"healthcheck":{"state":"disabled"},"hostname":null,"image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","init":null,"labels":{"cloud.ployz.service.id":"315162d8-450d-484a-acb6-827829622b7f"},"open_stdin":false,"pid_mode":null,"privileged":false,"pull_policy":"missing","resources":{"cpu_nanos":null,"device_reservations":[],"devices":[],"memory_bytes":null,"memory_reservation_bytes":null,"shared_memory_bytes":null,"ulimits":{}},"restart":{"name":"unless-stopped"},"stop_signal":"SIGTERM","stop_timeout_secs":30,"sysctls":{},"tty":false,"user":null,"working_directory":null},"mode":{"mode":"replicated","replicas":1},"mounts":[],"name":"api","placement":{"constraints":["node.labels.region==default"]},"ports":[],"pre_deploy":null,"service_id":"161fde8a5eb74619b34ff2599a4bcf3e","update":{"monitor_millis":null,"order":"start_first"},"volumes":[]},"type":"replace_container"},"service_name":"api","status":{"type":"pending"}}],"placed_on":{"api":["33295477ffc144f7a12803048a4cdca1"],"web":["4a7ee27bc2314a228ba3dc6a7c3742e1","5c24d23080464796ae26a20a87ea1dc3"]},"preserved_volumes":[],"prune_refusal":null,"storage":[],"volumes_to_create":[],"warnings":[],"would_remove":[]},"prune":true,"push":null,"remove":false,"rolls_back":[],"runner":"cli-b4ffb233-6f2a-4b19-9853-5bb704121415","runtime_names":{"api":"api","web":"web"},"saved":3,"services":[],"ships":["api","web"],"started_at":1796836521,"status":"applied","steps":[{"ended_at":1796836521000,"name":"queued","started_at":1796836521000},{"ended_at":1796836521935,"name":"planning","started_at":1796836521702},{"ended_at":1796836522184,"name":"pulling_images","started_at":1796836521951},{"ended_at":1796836523616,"name":"starting","service":"api","started_at":1796836522184},{"ended_at":1796836523759,"name":"waiting_for_new_routes","service":"api","started_at":1796836523729},{"ended_at":1796836523737,"name":"switching_traffic","started_at":1796836523729},{"ended_at":1796836560447,"name":"stopping_old","service":"api","started_at":1796836523820},{"ended_at":1796836523972,"name":"checking_ingress","started_at":1796836523897},{"ended_at":1796836560456,"name":"recording","started_at":1796836560448}],"trace_id":"314b6b89498f4e7bb318d2ee32c8873d","upload":null}
```

### deploy --events NDJSON (first 15 lines)

```
{"id":"314b6b89-498f-4e7b-b318-d2ee32c8873d","nodes":[{"id":"315162d8-450d-484a-acb6-827829622b7f","name":"api","outcome":"pending","rows":[],"type":"service"},{"id":"d1415329-5cea-4941-80df-4c5b55456fa8","name":"web","outcome":"pending","rows":[],"type":"service"}],"number":3,"status":"queued","type":"deployment"}
{"id":"314b6b89-498f-4e7b-b318-d2ee32c8873d","nodes":[{"id":"315162d8-450d-484a-acb6-827829622b7f","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796836521,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":1},"state":"pending"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":2},"phase":"starting","serving":false,"state":"running"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":3},"phase":"creating_container","serving":false,"state":"running"}],"machine_id":"33295477ffc144f7a12803048a4cdca1","phase":"creating_container","server":"beta","serving":false,"started_at":1796836522,"state":"running"}],"type":"service"},{"id":"d1415329-5cea-4941-80df-4c5b55456fa8","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"314b6b89-498f-4e7b-b318-d2ee32c8873d","nodes":[{"id":"315162d8-450d-484a-acb6-827829622b7f","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796836521,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":1},"state":"pending"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":2},"phase":"starting","serving":false,"state":"running"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":4},"phase":"waiting_for_switch","serving":false,"state":"running"}],"machine_id":"33295477ffc144f7a12803048a4cdca1","phase":"waiting_for_switch","server":"beta","serving":false,"started_at":1796836522,"state":"running"}],"type":"service"},{"id":"d1415329-5cea-4941-80df-4c5b55456fa8","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"314b6b89-498f-4e7b-b318-d2ee32c8873d","nodes":[{"id":"315162d8-450d-484a-acb6-827829622b7f","name":"api","outcome":"deployed","rows":[{"finished_at":1796836523,"history":[{"at":1796836521,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":1},"state":"pending"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":2},"phase":"starting","serving":false,"state":"running"},{"at":1796836522,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796836523,"marks":{"b12f904ea7244ba3b2ddc2736a6ed9ac":6},"state":"completed"}],"machine_id":"33295477ffc144f7a12803048a4cdca1","server":"beta","started_at":1796836522,"state":"completed"}],"type":"service"},{"id":"d1415329-5cea-4941-80df-4c5b55456fa8","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"applied","type":"deployment"}
```

### deploy with nothing staged

```console
$ ployz deploy --yes
# exit 0
```

stderr:
```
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
      "admitted_at": 1796836564,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796836564,
      "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
      "held": false,
      "id": "d63697f0-e8a1-40c6-8697-8a6c4617d8a1",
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
      "runner": "cli-6c13b07b-9a1b-446d-b4c1-a317c6d01c21",
      "saved": 3,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796836564,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796836562,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796836562,
      "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
      "held": false,
      "id": "695b9a14-6463-4b2b-9da0-67bf96ecc116",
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
      "runner": "cli-2159aebc-c13e-4965-9b48-3cc85c1fa4fd",
      "saved": 3,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796836562,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796836521,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796836523,
      "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
      "held": false,
      "id": "314b6b89-498f-4e7b-b318-d2ee32c8873d",
      "in_flight": false,
      "live_at": 1796836523,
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
      "runner": "cli-b4ffb233-6f2a-4b19-9853-5bb704121415",
      "saved": 3,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796836521,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796836485,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796836488,
      "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
      "held": false,
      "id": "b847140a-41ba-44b5-bf58-fcd1a3bde886",
      "in_flight": false,
      "live_at": 1796836487,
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
      "runner": "cli-cae9fbc6-8742-427e-98a2-669e113c3dca",
      "saved": 2,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796836485,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796836457,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796836484,
      "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
      "held": false,
      "id": "2ee8c103-7b47-4adf-a98c-2d2854997ec0",
      "in_flight": false,
      "live_at": 1796836484,
      "message": "first deploy",
      "number": 1,
      "outcome": {
        "cause": [],
        "reason": null,
        "services": [
          {
            "result": "new",
            "service": "api"
          },
          {
            "result": "new",
            "service": "web"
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
      "runner": "cli-055ce492-333a-4cc6-9acf-8b025f3bb633",
      "saved": 1,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796836457,
      "status": "applied",
      "upload": null
    }
  ],
  "environment": {
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "in_flight": [],
  "latest": {
    "admitted_at": 1796836564,
    "admitted_by": null,
    "ci": null,
    "ended_at": 1796836564,
    "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
    "held": false,
    "id": "d63697f0-e8a1-40c6-8697-8a6c4617d8a1",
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
    "runner": "cli-6c13b07b-9a1b-446d-b4c1-a317c6d01c21",
    "saved": 3,
    "services": [],
    "ships": [
      "api",
      "web"
    ],
    "started_at": 1796836564,
    "status": "applied",
    "upload": null
  },
  "next_cursor": null
}
```

### deployment show

```console
$ ployz deployment show 2ee8c103-7b47-4adf-a98c-2d2854997ec0
# exit 0
```

stdout:
```
Deployment #1 of shop/production: applied
  Live at 2026-12-09T17:14:44+00:00
  api: serves its new copies
  web: serves its new copies
  api: deployed
  web: deployed
  Steps:
    queued                      +0ms      0ms
    planning                    +532ms    341ms
    pulling_images              +927ms    4.2s
    starting api                +4.9s     22.0s
    starting web                +4.9s     22.0s
    waiting_for_new_routes api  +27.0s    0ms
    waiting_for_switch api      +27.0s    52ms
    waiting_for_new_routes web  +27.0s    0ms
    switching_traffic           +27.0s    11ms
    recording                   +27.1s    134ms
    checking_ingress            +27.1s    53ms
```

### deployment show --json

```console
$ ployz deployment show 2ee8c103-7b47-4adf-a98c-2d2854997ec0 --json
# exit 0
```

stdout:
```
{
  "admitted_at": 1796836457,
  "admitted_by": null,
  "builds": [],
  "ci": null,
  "ended_at": 1796836484,
  "environment": {
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "environment_id": "8648e073-2beb-4071-835f-51e48bddc845",
  "held": false,
  "id": "2ee8c103-7b47-4adf-a98c-2d2854997ec0",
  "in_flight": false,
  "live_at": 1796836484,
  "message": "first deploy",
  "namespace": "shop-production",
  "nodes": [
    {
      "id": "315162d8-450d-484a-acb6-827829622b7f",
      "name": "api",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796836484,
          "history": [
            {
              "at": 1796836457,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 1
              },
              "state": "pending"
            },
            {
              "at": 1796836459,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 5
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836461,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 7
              },
              "state": "pending"
            },
            {
              "at": 1796836461,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 8
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836461,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 9
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836465,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 17
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running",
              "wait": {
                "step": "creating"
              }
            },
            {
              "at": 1796836483,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 20
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836483,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 22
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836484,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 27
              },
              "state": "completed"
            }
          ],
          "machine_id": "33295477ffc144f7a12803048a4cdca1",
          "server": "beta",
          "started_at": 1796836459,
          "state": "completed"
        }
      ],
      "type": "service"
    },
    {
      "id": "d1415329-5cea-4941-80df-4c5b55456fa8",
      "name": "web",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796836484,
          "history": [
            {
              "at": 1796836457,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 2
              },
              "state": "pending"
            },
            {
              "at": 1796836459,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 6
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836461,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 10
              },
              "state": "pending"
            },
            {
              "at": 1796836461,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 11
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836461,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 12
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836465,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 16
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running",
              "wait": {
                "step": "creating"
              }
            },
            {
              "at": 1796836482,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 19
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836483,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 23
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836484,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 25
              },
              "state": "completed"
            }
          ],
          "machine_id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
          "server": "gamma",
          "started_at": 1796836459,
          "state": "completed"
        },
        {
          "finished_at": 1796836484,
          "history": [
            {
              "at": 1796836457,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 3
              },
              "state": "pending"
            },
            {
              "at": 1796836459,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 4
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836462,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 13
              },
              "state": "pending"
            },
            {
              "at": 1796836462,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 14
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836462,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 15
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836465,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 18
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running",
              "wait": {
                "step": "creating"
              }
            },
            {
              "at": 1796836483,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 21
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836483,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 24
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796836484,
              "marks": {
                "c3c5c38a8ddb4425831ba41741b1feef": 26
              },
              "state": "completed"
            }
          ],
          "machine_id": "5c24d23080464796ae26a20a87ea1dc3",
          "server": "alpha",
          "started_at": 1796836459,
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
        "service": "api"
      },
      {
        "result": "new",
        "service": "web"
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
        "machine_id": "33295477ffc144f7a12803048a4cdca1",
        "machine_name": "beta",
        "operation": {
          "machine_id": "33295477ffc144f7a12803048a4cdca1",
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
                "cloud.ployz.service.id": "315162d8-450d-484a-acb6-827829622b7f"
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
            "service_id": "161fde8a5eb74619b34ff2599a4bcf3e",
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
      },
      {
        "display_name": null,
        "index": 1,
        "machine_id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
        "machine_name": "gamma",
        "operation": {
          "machine_id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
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
                "cloud.ployz.service.id": "d1415329-5cea-4941-80df-4c5b55456fa8"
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
            "service_id": "094c6b731b3f464b9e9ac0e0f909023d",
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
        "machine_id": "5c24d23080464796ae26a20a87ea1dc3",
        "machine_name": "alpha",
        "operation": {
          "machine_id": "5c24d23080464796ae26a20a87ea1dc3",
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
                "cloud.ployz.service.id": "d1415329-5cea-4941-80df-4c5b55456fa8"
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
            "service_id": "094c6b731b3f464b9e9ac0e0f909023d",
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
      }
    ],
    "placed_on": {
      "api": [
        "33295477ffc144f7a12803048a4cdca1"
      ],
      "web": [
        "4a7ee27bc2314a228ba3dc6a7c3742e1",
        "5c24d23080464796ae26a20a87ea1dc3"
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
  "runner": "cli-055ce492-333a-4cc6-9acf-8b025f3bb633",
  "runtime_names": {
    "api": "api",
    "web": "web"
  },
  "saved": 1,
  "services": [],
  "ships": [
    "api",
    "web"
  ],
  "started_at": 1796836457,
  "status": "applied",
  "steps": [
    {
      "ended_at": 1796836457000,
      "name": "queued",
      "started_at": 1796836457000
    },
    {
      "ended_at": 1796836457873,
      "name": "planning",
      "started_at": 1796836457532
    },
    {
      "ended_at": 1796836462096,
      "name": "pulling_images",
      "started_at": 1796836457927
    },
    {
      "ended_at": 1796836483874,
      "name": "starting",
      "service": "api",
      "started_at": 1796836461893
    },
    {
      "ended_at": 1796836483926,
      "name": "starting",
      "service": "web",
      "started_at": 1796836461901
    },
    {
      "ended_at": 1796836483997,
      "name": "waiting_for_new_routes",
      "service": "api",
      "started_at": 1796836483997
    },
    {
      "ended_at": 1796836484049,
      "name": "waiting_for_switch",
      "service": "api",
      "started_at": 1796836483997
    },
    {
      "ended_at": 1796836484038,
      "name": "waiting_for_new_routes",
      "service": "web",
      "started_at": 1796836484038
    },
    {
      "ended_at": 1796836484049,
      "name": "switching_traffic",
      "started_at": 1796836484038
    },
    {
      "ended_at": 1796836484184,
      "name": "recording",
      "started_at": 1796836484050
    },
    {
      "ended_at": 1796836484169,
      "name": "checking_ingress",
      "started_at": 1796836484116
    }
  ],
  "trace_id": "2ee8c1037b474adfa98c2d2854997ec0",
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
Add --show-signed to see every detail and the exact text your key signs.
Nothing changed on the Servers; Deployment #6 shipped version #3.
```

