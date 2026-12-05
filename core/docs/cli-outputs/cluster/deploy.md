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
      "id": "66b9e27c-d8d3-465b-a567-e013d5c66bc8",
      "lifecycle": "create",
      "name": "api",
      "restarts": [],
      "row": "66b9e27c-d8d3-465b-a567-e013d5c66bc8:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "api.image",
          "row": "66b9e27c-d8d3-465b-a567-e013d5c66bc8:source"
        },
        {
          "after": "sh -c 'echo api up; sleep 100000'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "api.startCommand",
          "row": "66b9e27c-d8d3-465b-a567-e013d5c66bc8:startCommand"
        }
      ],
      "type": "service"
    },
    {
      "comparison": "introduction",
      "data": null,
      "id": "8b4343a1-39ee-459f-af24-09629169a2ac",
      "lifecycle": "create",
      "name": "web",
      "restarts": [],
      "row": "8b4343a1-39ee-459f-af24-09629169a2ac:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "web.image",
          "row": "8b4343a1-39ee-459f-af24-09629169a2ac:source"
        },
        {
          "after": "sh -c 'echo started; while true; do echo tick; sleep 2; done'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "web.startCommand",
          "row": "8b4343a1-39ee-459f-af24-09629169a2ac:startCommand"
        },
        {
          "after": 2,
          "before": 1,
          "canRestore": true,
          "kind": "update",
          "path": "web.replicas",
          "row": "8b4343a1-39ee-459f-af24-09629169a2ac:replicas"
        }
      ],
      "type": "service"
    }
  ],
  "decision": "allow",
  "environment": {
    "id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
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
api  New service
web  New service
Add --show-signed to see every detail and the exact text your key signs.
Deploying #1 of shop/production
  api (depth 0): waiting 0/1 (pulling alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659)
  web (depth 0): waiting 0/2 (pulling alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659)
  api (depth 0): pulling 0/1
  web (depth 0): pulling 0/2
  api (depth 0): booting 0/1
  web (depth 0): booting 0/2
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
web  1 variable added
Add --show-signed to see every detail and the exact text your key signs.
Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  booting 0/2  0.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  booting 0/2  0.5s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  booting 0/2  0.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  booting 0/2  0.7s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  booting 0/2  0.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  booting 0/2  0.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  booting 0/2  1.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  booting 0/2  1.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  booting 0/2  1.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  booting 0/2  1.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  booting 0/2  1.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  booting 0/2  1.5s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  booting 0/2  1.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  booting 0/2  1.7s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  booting 0/2  1.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  booting 0/2  1.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  booting 0/2  2.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  booting 0/2  2.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  booting 0/2  2.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  booting 0/2  2.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  switching 2/2  2.4s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠋ web  switching 2/2  2.5s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠙ web  switching 2/2  2.6s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠹ web  switching 2/2  2.7s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠸ web  switching 2/2  2.8s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠼ web  switching 2/2  2.9s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠴ web  switching 2/2  3.0s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠦ web  switching 2/2  3.1s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠧ web  switching 2/2  3.2s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠇ web  switching 2/2  3.3s



Deploying #2 of shop/production  1/2                                            depth 0                                                                           ✔ api  unchanged                                                                ⠏ web  switching 2/2  3.4s



Deployment #2 Live.
Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 of shop/production  2/2                                           depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 of shop/production
depth 0
  ✔ api  unchanged
  ✔ web  switched 2/2  2.0s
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
{"at":"2026-12-05T06:07:50Z","event":"note","message":"api  1 variable added"}
{"at":"2026-12-05T06:07:50Z","event":"note","message":"Add --show-signed to see every detail and the exact text your key signs."}
{"at":"2026-12-05T06:07:51Z","event":"deployment","id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","number":3,"state":"started"}
{"at":"2026-12-05T06:07:51Z","deployment":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","environment":"shop/production","event":"plan","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","type":"service"}]}
{"at":"2026-12-05T06:07:52Z","deployment":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","event":"service","phase":"waiting","service":"api"}
{"at":"2026-12-05T06:07:52Z","deployment":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","event":"service","phase":"unchanged","service":"web"}
{"at":"2026-12-05T06:07:52Z","event":"note","message":"Deploying #3 of shop/production"}
{"at":"2026-12-05T06:07:52Z","event":"note","message":"  api (depth 0): waiting"}
{"at":"2026-12-05T06:07:52Z","event":"note","message":"  web (depth 0): unchanged"}
{"at":"2026-12-05T06:07:53Z","event":"note","message":"  api (depth 0): booting 0/1"}
{"at":"2026-12-05T06:07:53Z","deployment":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","event":"service","phase":"booting 0/1","service":"api"}
{"at":"2026-12-05T06:07:55Z","event":"note","message":"Deployment #3 Live."}
{"at":"2026-12-05T06:07:55Z","event":"note","message":"Deployment #3 cleaning up"}
{"at":"2026-12-05T06:07:55Z","event":"note","message":"  api (depth 0): switched 1/1"}
{"at":"2026-12-05T06:07:55Z","deployment":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","event":"service","phase":"switched 1/1","service":"api"}
{"at":"2026-12-05T06:07:56Z","event":"note","message":"Deployment #3 stopping_old"}
{"at":"2026-12-05T06:08:28Z","event":"note","message":"Deployment #3 of shop/production"}
{"at":"2026-12-05T06:08:28Z","event":"note","message":"1 deployed · 1 unchanged · across 1 server"}
{"admitted_at":1796450871,"admitted_by":null,"approved":[{"digest":"6ea030752fec64026c8d88e08131271b8708ba420b75af2af7b13c6235e14a19","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"api","settings":["variables MODE=fast, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo api up; sleep 100000\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"66b9e27c-d8d3-465b-a567-e013d5c66bc8\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"},{"digest":"19a35f49e9dd64e6a02169c159df7319d82ecd62cd4067479f84fa37cb3a7584","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"web","settings":["variables GREETING=hello, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo started; while true; do echo tick; sleep 2; done\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"8b4343a1-39ee-459f-af24-09629169a2ac\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"}],"builds":[],"ci":null,"ended_at":1796450876,"environment":{"id":"bd2d1817-9635-4ad1-85d5-b9658aabc6cf","name":"production","project":"shop","revision":8},"environment_id":"bd2d1817-9635-4ad1-85d5-b9658aabc6cf","held":false,"id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","in_flight":false,"live_at":1796450875,"message":null,"namespace":"shop-production","next":"ployz deployment show 3","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","outcome":"deployed","rows":[{"finished_at":1796450875,"history":[{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":1},"state":"pending"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":2},"phase":"starting","serving":false,"state":"running"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":6},"state":"completed"}],"machine_id":"a5c34610152840faa932bd5a5878ddb4","server":"gamma","started_at":1796450872,"state":"completed"}],"type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"outcome":{"cause":[],"reason":null,"services":[{"result":"new","service":"api"}],"summary":{"completed":1,"type":"success"},"type":"executed"},"preview":{"dependencies":[],"depths":{"api":0,"web":0},"namespace":"shop-production","operations":[{"display_name":"api-7c5332885658","index":0,"machine_id":"a5c34610152840faa932bd5a5878ddb4","machine_name":"gamma","operation":{"machine_id":"a5c34610152840faa932bd5a5878ddb4","old_container_id":"03b64a47d7201fd16b7748d811cf178824c76e8837aa13e6de037e3df949f272","skip_health_monitor":false,"spec":{"configs":[],"container":{"cap_add":[],"cap_drop":[],"command":[],"config_mounts":[],"entrypoint":["sh","-c","echo api up; sleep 100000"],"environment":{},"extra_hosts":[],"healthcheck":{"state":"disabled"},"hostname":null,"image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","init":null,"labels":{"cloud.ployz.service.id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8"},"open_stdin":false,"pid_mode":null,"privileged":false,"pull_policy":"missing","resources":{"cpu_nanos":null,"device_reservations":[],"devices":[],"memory_bytes":null,"memory_reservation_bytes":null,"shared_memory_bytes":null,"ulimits":{}},"restart":{"name":"unless-stopped"},"stop_signal":"SIGTERM","stop_timeout_secs":30,"sysctls":{},"tty":false,"user":null,"working_directory":null},"mode":{"mode":"replicated","replicas":1},"mounts":[],"name":"api","placement":{"constraints":["node.labels.region==default"]},"ports":[],"pre_deploy":null,"service_id":"88186b88efb14e4a8566bddcac9c7da5","update":{"monitor_millis":null,"order":"start_first"},"volumes":[]},"type":"replace_container"},"service_name":"api","status":{"type":"pending"}}],"placed_on":{"api":["a5c34610152840faa932bd5a5878ddb4"],"web":["f73a7d5f15ed40db8cdb3b0766344083","fd7e32fc1b0e4c44af605bb3a25adacd"]},"preserved_volumes":[],"prune_refusal":null,"storage":[],"volumes_to_create":[],"warnings":[],"would_remove":[]},"prune":true,"push":null,"remove":false,"rolls_back":[],"runner":"cli-2f1f99de-c938-4382-b7cd-c6bf315badd4","runtime_names":{"api":"api","web":"web"},"saved":3,"services":[],"ships":["api","web"],"started_at":1796450871,"status":"applied","steps":[{"ended_at":1796450871000,"name":"queued","started_at":1796450871000},{"ended_at":1796450872337,"name":"planning","started_at":1796450871734},{"ended_at":1796450872969,"name":"pulling_images","started_at":1796450872428},{"ended_at":1796450875271,"name":"starting","service":"api","started_at":1796450872969},{"ended_at":1796450875630,"name":"waiting_for_new_routes","service":"api","started_at":1796450875520},{"ended_at":1796450875590,"name":"switching_traffic","started_at":1796450875520},{"ended_at":1796450908460,"name":"stopping_old","service":"api","started_at":1796450875742},{"ended_at":1796450876294,"name":"checking_ingress","started_at":1796450876038},{"ended_at":1796450908511,"name":"recording","started_at":1796450908461}],"trace_id":"f4280f643f104b39b31b2f2cca6db80c","upload":null}
```

### deploy --events NDJSON (first 15 lines)

```
{"id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","outcome":"pending","rows":[],"type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","outcome":"pending","rows":[],"type":"service"}],"number":3,"status":"queued","type":"deployment"}
{"id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","outcome":"pending","rows":[],"type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":1},"state":"pending"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":2},"phase":"starting","serving":false,"state":"running"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":3},"phase":"creating_container","serving":false,"state":"running"}],"machine_id":"a5c34610152840faa932bd5a5878ddb4","phase":"creating_container","server":"gamma","serving":false,"started_at":1796450872,"state":"running"}],"type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":1},"state":"pending"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":2},"phase":"starting","serving":false,"state":"running"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":4},"phase":"waiting_for_switch","serving":false,"state":"running"}],"machine_id":"a5c34610152840faa932bd5a5878ddb4","server":"gamma","started_at":1796450872,"state":"completed"}],"type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"f4280f64-3f10-4b39-b31b-2f2cca6db80c","nodes":[{"id":"66b9e27c-d8d3-465b-a567-e013d5c66bc8","name":"api","outcome":"deployed","rows":[{"finished_at":1796450875,"history":[{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":1},"state":"pending"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":2},"phase":"starting","serving":false,"state":"running"},{"at":1796450872,"marks":{"f05165977790432c8e906fcd6557b4f2":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796450875,"marks":{"f05165977790432c8e906fcd6557b4f2":6},"state":"completed"}],"machine_id":"a5c34610152840faa932bd5a5878ddb4","server":"gamma","started_at":1796450872,"state":"completed"}],"type":"service"},{"id":"8b4343a1-39ee-459f-af24-09629169a2ac","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"applied","type":"deployment"}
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
      "admitted_at": 1796450915,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796450917,
      "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
      "held": false,
      "id": "026817d8-6fae-4a26-be5b-901d6c4a101e",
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
      "runner": "cli-ada49296-a683-4c30-a661-887a6c9b09a2",
      "saved": 3,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796450915,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796450911,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796450912,
      "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
      "held": false,
      "id": "9c8cc02b-f11e-40e7-94ef-ebd0e7eaa21e",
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
      "runner": "cli-6bcc7e6d-c9dc-444b-9ba5-4c85e6e39438",
      "saved": 3,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796450911,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796450871,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796450876,
      "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
      "held": false,
      "id": "f4280f64-3f10-4b39-b31b-2f2cca6db80c",
      "in_flight": false,
      "live_at": 1796450875,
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
      "runner": "cli-2f1f99de-c938-4382-b7cd-c6bf315badd4",
      "saved": 3,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796450871,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796450827,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796450830,
      "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
      "held": false,
      "id": "0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4",
      "in_flight": false,
      "live_at": 1796450830,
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
      "runner": "cli-b516eec7-7ea5-4874-85e9-ae51c8953eb7",
      "saved": 2,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796450827,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796450818,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796450825,
      "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
      "held": false,
      "id": "0deff43d-0528-4e5e-9083-31724e569a85",
      "in_flight": false,
      "live_at": 1796450824,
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
      "runner": "cli-2eff7353-6c14-44dd-a723-f6dff568176b",
      "saved": 1,
      "services": [],
      "ships": [
        "api",
        "web"
      ],
      "started_at": 1796450818,
      "status": "applied",
      "upload": null
    }
  ],
  "environment": {
    "id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "in_flight": [],
  "latest": {
    "admitted_at": 1796450915,
    "admitted_by": null,
    "ci": null,
    "ended_at": 1796450917,
    "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
    "held": false,
    "id": "026817d8-6fae-4a26-be5b-901d6c4a101e",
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
    "runner": "cli-ada49296-a683-4c30-a661-887a6c9b09a2",
    "saved": 3,
    "services": [],
    "ships": [
      "api",
      "web"
    ],
    "started_at": 1796450915,
    "status": "applied",
    "upload": null
  },
  "next_cursor": null
}
```

### deployment show

```console
$ ployz deployment show 0deff43d-0528-4e5e-9083-31724e569a85
# exit 0
```

stdout:
```
Deployment #1 of shop/production: applied
  Live at 2026-12-05T06:07:04+00:00
  api: serves its new copies
  web: serves its new copies
  api: deployed
  web: deployed
  Steps:
    queued                      +0ms      0ms
    planning                    +813ms    188ms
    pulling_images              +1.0s     4.2s
    starting web                +5.2s     1.6s
    starting api                +5.2s     1.6s
    waiting_for_new_routes web  +6.9s     0ms
    waiting_for_switch web      +6.9s     90ms
    waiting_for_new_routes api  +7.0s     0ms
    switching_traffic           +7.0s     16ms
    recording                   +7.0s     436ms
    checking_ingress            +7.3s     91ms
```

### deployment show --json

```console
$ ployz deployment show 0deff43d-0528-4e5e-9083-31724e569a85 --json
# exit 0
```

stdout:
```
{
  "admitted_at": 1796450818,
  "admitted_by": null,
  "builds": [],
  "ci": null,
  "ended_at": 1796450825,
  "environment": {
    "id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "environment_id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
  "held": false,
  "id": "0deff43d-0528-4e5e-9083-31724e569a85",
  "in_flight": false,
  "live_at": 1796450824,
  "message": "first deploy",
  "namespace": "shop-production",
  "nodes": [
    {
      "id": "66b9e27c-d8d3-465b-a567-e013d5c66bc8",
      "name": "api",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796450824,
          "history": [
            {
              "at": 1796450819,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 1
              },
              "state": "pending"
            },
            {
              "at": 1796450820,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 4
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 13
              },
              "state": "pending"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 14
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 15
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450824,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 18
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450824,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 19
              },
              "state": "completed"
            }
          ],
          "machine_id": "a5c34610152840faa932bd5a5878ddb4",
          "server": "gamma",
          "started_at": 1796450820,
          "state": "completed"
        }
      ],
      "type": "service"
    },
    {
      "id": "8b4343a1-39ee-459f-af24-09629169a2ac",
      "name": "web",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796450824,
          "history": [
            {
              "at": 1796450819,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 2
              },
              "state": "pending"
            },
            {
              "at": 1796450820,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 6
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 7
              },
              "state": "pending"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 8
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 9
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450824,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 16
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450824,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 20
              },
              "state": "completed"
            }
          ],
          "machine_id": "f73a7d5f15ed40db8cdb3b0766344083",
          "server": "alpha",
          "started_at": 1796450820,
          "state": "completed"
        },
        {
          "finished_at": 1796450824,
          "history": [
            {
              "at": 1796450819,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 3
              },
              "state": "pending"
            },
            {
              "at": 1796450820,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 5
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 10
              },
              "state": "pending"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 11
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450823,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 12
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450824,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 17
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796450824,
              "marks": {
                "5743701393cd4e85aab29901126c96c7": 21
              },
              "state": "completed"
            }
          ],
          "machine_id": "fd7e32fc1b0e4c44af605bb3a25adacd",
          "server": "beta",
          "started_at": 1796450820,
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
        "machine_id": "a5c34610152840faa932bd5a5878ddb4",
        "machine_name": "gamma",
        "operation": {
          "machine_id": "a5c34610152840faa932bd5a5878ddb4",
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
                "cloud.ployz.service.id": "66b9e27c-d8d3-465b-a567-e013d5c66bc8"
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
            "service_id": "88186b88efb14e4a8566bddcac9c7da5",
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
        "machine_id": "fd7e32fc1b0e4c44af605bb3a25adacd",
        "machine_name": "beta",
        "operation": {
          "machine_id": "fd7e32fc1b0e4c44af605bb3a25adacd",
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
                "cloud.ployz.service.id": "8b4343a1-39ee-459f-af24-09629169a2ac"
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
            "service_id": "abe3af9a63cd4f7a982e1003532de074",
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
        "machine_id": "f73a7d5f15ed40db8cdb3b0766344083",
        "machine_name": "alpha",
        "operation": {
          "machine_id": "f73a7d5f15ed40db8cdb3b0766344083",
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
                "cloud.ployz.service.id": "8b4343a1-39ee-459f-af24-09629169a2ac"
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
            "service_id": "abe3af9a63cd4f7a982e1003532de074",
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
        "a5c34610152840faa932bd5a5878ddb4"
      ],
      "web": [
        "f73a7d5f15ed40db8cdb3b0766344083",
        "fd7e32fc1b0e4c44af605bb3a25adacd"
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
  "runner": "cli-2eff7353-6c14-44dd-a723-f6dff568176b",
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
  "started_at": 1796450818,
  "status": "applied",
  "steps": [
    {
      "ended_at": 1796450818000,
      "name": "queued",
      "started_at": 1796450818000
    },
    {
      "ended_at": 1796450819001,
      "name": "planning",
      "started_at": 1796450818813
    },
    {
      "ended_at": 1796450823238,
      "name": "pulling_images",
      "started_at": 1796450819028
    },
    {
      "ended_at": 1796450824749,
      "name": "starting",
      "service": "web",
      "started_at": 1796450823166
    },
    {
      "ended_at": 1796450824818,
      "name": "starting",
      "service": "api",
      "started_at": 1796450823238
    },
    {
      "ended_at": 1796450824881,
      "name": "waiting_for_new_routes",
      "service": "web",
      "started_at": 1796450824881
    },
    {
      "ended_at": 1796450824971,
      "name": "waiting_for_switch",
      "service": "web",
      "started_at": 1796450824881
    },
    {
      "ended_at": 1796450824954,
      "name": "waiting_for_new_routes",
      "service": "api",
      "started_at": 1796450824954
    },
    {
      "ended_at": 1796450824970,
      "name": "switching_traffic",
      "started_at": 1796450824954
    },
    {
      "ended_at": 1796450825409,
      "name": "recording",
      "started_at": 1796450824973
    },
    {
      "ended_at": 1796450825376,
      "name": "checking_ingress",
      "started_at": 1796450825285
    }
  ],
  "trace_id": "0deff43d05284e5e908331724e569a85",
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

