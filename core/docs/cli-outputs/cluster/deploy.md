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
      "id": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1",
      "lifecycle": "create",
      "name": "api",
      "restarts": [],
      "row": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "api.image",
          "row": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1:source"
        },
        {
          "after": "sh -c 'echo api up; sleep 100000'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "api.startCommand",
          "row": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1:startCommand"
        }
      ],
      "type": "service"
    },
    {
      "comparison": "introduction",
      "data": null,
      "id": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9",
      "lifecycle": "create",
      "name": "web",
      "restarts": [],
      "row": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9:node",
      "settings": [
        {
          "after": "alpine:3.23.3",
          "before": null,
          "canRestore": false,
          "kind": "add",
          "path": "web.image",
          "row": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9:source"
        },
        {
          "after": "sh -c 'echo started; while true; do echo tick; sleep 2; done'",
          "before": null,
          "canRestore": true,
          "kind": "add",
          "path": "web.startCommand",
          "row": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9:startCommand"
        },
        {
          "after": 2,
          "before": 1,
          "canRestore": true,
          "kind": "update",
          "path": "web.replicas",
          "row": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9:replicas"
        }
      ],
      "type": "service"
    }
  ],
  "decision": "allow",
  "environment": {
    "id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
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
  web (depth 0): booting 0/2
  api (depth 0): booting 0/1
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
Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



Deployment #2 stopping_old  2/2                                                 depth 0                                                                           ✔ api  unchanged                                                                ✔ web  switched 2/2  2.0s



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
{"at":"2026-12-05T05:49:01Z","event":"note","message":"api  1 variable added"}
{"at":"2026-12-05T05:49:01Z","event":"note","message":"Add --show-signed to see every detail and the exact text your key signs."}
{"at":"2026-12-05T05:49:01Z","event":"deployment","id":"199c7767-4e40-4f4a-9293-09adec123193","number":3,"state":"started"}
{"at":"2026-12-05T05:49:01Z","deployment":"199c7767-4e40-4f4a-9293-09adec123193","environment":"shop/production","event":"plan","nodes":[{"id":"ef35f5a0-e24b-45f6-893b-acc6df1aafa1","name":"api","type":"service"},{"id":"6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9","name":"web","type":"service"}]}
{"at":"2026-12-05T05:49:02Z","deployment":"199c7767-4e40-4f4a-9293-09adec123193","event":"service","phase":"booting 0/1","service":"api"}
{"at":"2026-12-05T05:49:02Z","deployment":"199c7767-4e40-4f4a-9293-09adec123193","event":"service","phase":"unchanged","service":"web"}
{"at":"2026-12-05T05:49:02Z","event":"note","message":"Deploying #3 of shop/production"}
{"at":"2026-12-05T05:49:02Z","event":"note","message":"  api (depth 0): booting 0/1"}
{"at":"2026-12-05T05:49:02Z","event":"note","message":"  web (depth 0): unchanged"}
{"at":"2026-12-05T05:49:04Z","event":"note","message":"Deployment #3 Live."}
{"at":"2026-12-05T05:49:04Z","event":"note","message":"Deployment #3 stopping_old"}
{"at":"2026-12-05T05:49:04Z","event":"note","message":"  api (depth 0): switched 1/1"}
{"at":"2026-12-05T05:49:04Z","deployment":"199c7767-4e40-4f4a-9293-09adec123193","event":"service","phase":"switched 1/1","service":"api"}
{"at":"2026-12-05T05:49:36Z","event":"note","message":"Deployment #3 of shop/production"}
{"at":"2026-12-05T05:49:36Z","event":"note","message":"1 deployed · 1 unchanged · across 1 server"}
{"admitted_at":1796449741,"admitted_by":null,"approved":[{"digest":"5f481179cfbba51420aa83e5b4f9c407ab1ea28a0e5016210a1c65ed025bc709","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"api","settings":["variables MODE=fast, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo api up; sleep 100000\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"ef35f5a0-e24b-45f6-893b-acc6df1aafa1\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"},{"digest":"832abae812ca2cf22c9c4b9139f102580c736e800e4b135636c8b30d958de658","image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","service":"web","settings":["variables GREETING=hello, PORT=8080","entrypoint [\"sh\",\"-c\",\"echo started; while true; do echo tick; sleep 2; done\"]","healthcheck {\"state\":\"disabled\"}","labels {\"cloud.ployz.service.id\":\"6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9\"}","stop_signal \"SIGTERM\"","stop_timeout_secs 30"],"tag":"alpine:3.23.3"}],"builds":[],"ci":null,"ended_at":1796449744,"environment":{"id":"e8bb44c5-39e5-445f-90b7-970476f2bb93","name":"production","project":"shop","revision":8},"environment_id":"e8bb44c5-39e5-445f-90b7-970476f2bb93","held":false,"id":"199c7767-4e40-4f4a-9293-09adec123193","in_flight":false,"live_at":1796449744,"message":null,"namespace":"shop-production","next":"ployz deployment show 3","nodes":[{"id":"ef35f5a0-e24b-45f6-893b-acc6df1aafa1","name":"api","outcome":"deployed","rows":[{"finished_at":1796449744,"history":[{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":1},"state":"pending"},{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":2},"phase":"starting","serving":false,"state":"running"},{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796449744,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796449744,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796449744,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":6},"state":"completed"}],"machine_id":"eca3f4f59dcb41b5957b35286a13566d","server":"alpha","started_at":1796449742,"state":"completed"}],"type":"service"},{"id":"6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"outcome":{"cause":[],"reason":null,"services":[{"result":"new","service":"api"}],"summary":{"completed":1,"type":"success"},"type":"executed"},"preview":{"dependencies":[],"depths":{"api":0,"web":0},"namespace":"shop-production","operations":[{"display_name":"api-eb545a2f9f7d","index":0,"machine_id":"eca3f4f59dcb41b5957b35286a13566d","machine_name":"alpha","operation":{"machine_id":"eca3f4f59dcb41b5957b35286a13566d","old_container_id":"6d5e289810b0457b5ae5a991269d0434229765773d4443b5dc25df643ca1d5a9","skip_health_monitor":false,"spec":{"configs":[],"container":{"cap_add":[],"cap_drop":[],"command":[],"config_mounts":[],"entrypoint":["sh","-c","echo api up; sleep 100000"],"environment":{},"extra_hosts":[],"healthcheck":{"state":"disabled"},"hostname":null,"image":"alpine:3.23.3@sha256:25109184c71bdad752c8312a8623239686a9a2071e8825f20acb8f2198c3f659","init":null,"labels":{"cloud.ployz.service.id":"ef35f5a0-e24b-45f6-893b-acc6df1aafa1"},"open_stdin":false,"pid_mode":null,"privileged":false,"pull_policy":"missing","resources":{"cpu_nanos":null,"device_reservations":[],"devices":[],"memory_bytes":null,"memory_reservation_bytes":null,"shared_memory_bytes":null,"ulimits":{}},"restart":{"name":"unless-stopped"},"stop_signal":"SIGTERM","stop_timeout_secs":30,"sysctls":{},"tty":false,"user":null,"working_directory":null},"mode":{"mode":"replicated","replicas":1},"mounts":[],"name":"api","placement":{"constraints":["node.labels.region==default"]},"ports":[],"pre_deploy":null,"service_id":"e425b92a28414a60b1cefcdf5744efb1","update":{"monitor_millis":null,"order":"start_first"},"volumes":[]},"type":"replace_container"},"service_name":"api","status":{"type":"pending"}}],"placed_on":{"api":["eca3f4f59dcb41b5957b35286a13566d"],"web":["794b9aaad0d344c6a5eb43b50c148a7b","d3dfcbbd27c84a789f589eb8d618dcd5"]},"preserved_volumes":[],"prune_refusal":null,"storage":[],"volumes_to_create":[],"warnings":[],"would_remove":[]},"prune":true,"push":null,"remove":false,"rolls_back":[],"runner":"cli-1896025a-28bf-463e-b28e-5f6c793cd2b9","runtime_names":{"api":"api","web":"web"},"saved":3,"services":[],"ships":["web","api"],"started_at":1796449741,"status":"applied","steps":[{"ended_at":1796449741000,"name":"queued","started_at":1796449741000},{"ended_at":1796449742105,"name":"planning","started_at":1796449741862},{"ended_at":1796449742621,"name":"pulling_images","started_at":1796449742128},{"ended_at":1796449744081,"name":"starting","service":"api","started_at":1796449742621},{"ended_at":1796449744192,"name":"waiting_for_new_routes","service":"api","started_at":1796449744168},{"ended_at":1796449744177,"name":"switching_traffic","started_at":1796449744168},{"ended_at":1796449776777,"name":"stopping_old","service":"api","started_at":1796449744253},{"ended_at":1796449744411,"name":"checking_ingress","started_at":1796449744318},{"ended_at":1796449776785,"name":"recording","started_at":1796449776777}],"trace_id":"199c77674e404f4a929309adec123193","upload":null}
```

### deploy --events NDJSON (first 15 lines)

```
{"id":"199c7767-4e40-4f4a-9293-09adec123193","nodes":[{"id":"ef35f5a0-e24b-45f6-893b-acc6df1aafa1","name":"api","outcome":"pending","rows":[],"type":"service"},{"id":"6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9","name":"web","outcome":"pending","rows":[],"type":"service"}],"number":3,"status":"queued","type":"deployment"}
{"id":"199c7767-4e40-4f4a-9293-09adec123193","nodes":[{"id":"ef35f5a0-e24b-45f6-893b-acc6df1aafa1","name":"api","outcome":"pending","rows":[{"finished_at":null,"history":[{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":1},"state":"pending"},{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":2},"phase":"starting","serving":false,"state":"running"},{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":3},"phase":"creating_container","serving":false,"state":"running"}],"machine_id":"eca3f4f59dcb41b5957b35286a13566d","phase":"creating_container","server":"alpha","serving":false,"started_at":1796449742,"state":"running"}],"type":"service"},{"id":"6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"running","type":"deployment"}
{"id":"199c7767-4e40-4f4a-9293-09adec123193","nodes":[{"id":"ef35f5a0-e24b-45f6-893b-acc6df1aafa1","name":"api","outcome":"deployed","rows":[{"finished_at":1796449744,"history":[{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":1},"state":"pending"},{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":2},"phase":"starting","serving":false,"state":"running"},{"at":1796449742,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":3},"phase":"creating_container","serving":false,"state":"running"},{"at":1796449744,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":4},"phase":"waiting_for_switch","serving":false,"state":"running"},{"at":1796449744,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":5},"phase":"stopping_container","serving":true,"state":"running"},{"at":1796449744,"marks":{"5746b7214ca3423384dd6c9d1216fb8b":6},"state":"completed"}],"machine_id":"eca3f4f59dcb41b5957b35286a13566d","server":"alpha","started_at":1796449742,"state":"completed"}],"type":"service"},{"id":"6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9","name":"web","outcome":"unchanged","rows":[],"type":"service"}],"number":3,"status":"applied","type":"deployment"}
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
      "admitted_at": 1796449780,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796449780,
      "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
      "held": false,
      "id": "dfe780b5-ea0e-4aba-973c-08e890b7771b",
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
      "runner": "cli-31d9683e-9373-4f85-8dba-5117cd168922",
      "saved": 3,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796449780,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796449778,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796449779,
      "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
      "held": false,
      "id": "6fa8ef7b-20c8-4a47-afee-7b66ac5f0ae2",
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
      "runner": "cli-d2825b17-71b6-41b1-8302-df013b3f2a9c",
      "saved": 3,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796449778,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796449741,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796449744,
      "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
      "held": false,
      "id": "199c7767-4e40-4f4a-9293-09adec123193",
      "in_flight": false,
      "live_at": 1796449744,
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
      "runner": "cli-1896025a-28bf-463e-b28e-5f6c793cd2b9",
      "saved": 3,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796449741,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796449704,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796449707,
      "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
      "held": false,
      "id": "d2703bc8-c184-413e-b99e-a2cc10c1847e",
      "in_flight": false,
      "live_at": 1796449707,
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
      "runner": "cli-f3abc0dd-5d1e-46a8-be7e-baee48104eba",
      "saved": 2,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796449704,
      "status": "applied",
      "upload": null
    },
    {
      "admitted_at": 1796449697,
      "admitted_by": null,
      "ci": null,
      "ended_at": 1796449703,
      "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
      "held": false,
      "id": "d9546b65-dce3-44df-9933-dd2a8bbe9f03",
      "in_flight": false,
      "live_at": 1796449703,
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
      "runner": "cli-edd4b450-d028-4bd6-9f56-5a3e73679cff",
      "saved": 1,
      "services": [],
      "ships": [
        "web",
        "api"
      ],
      "started_at": 1796449697,
      "status": "applied",
      "upload": null
    }
  ],
  "environment": {
    "id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "in_flight": [],
  "latest": {
    "admitted_at": 1796449780,
    "admitted_by": null,
    "ci": null,
    "ended_at": 1796449780,
    "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
    "held": false,
    "id": "dfe780b5-ea0e-4aba-973c-08e890b7771b",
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
    "runner": "cli-31d9683e-9373-4f85-8dba-5117cd168922",
    "saved": 3,
    "services": [],
    "ships": [
      "web",
      "api"
    ],
    "started_at": 1796449780,
    "status": "applied",
    "upload": null
  },
  "next_cursor": null
}
```

### deployment show

```console
$ ployz deployment show d9546b65-dce3-44df-9933-dd2a8bbe9f03
# exit 0
```

stdout:
```
Deployment #1 of shop/production: applied
  Live at 2026-12-05T05:48:23+00:00
  web: serves its new copies
  api: serves its new copies
  api: deployed
  web: deployed
  Steps:
    queued                      +0ms      0ms
    planning                    +367ms    182ms
    pulling_images              +563ms    3.9s
    starting web                +4.3s     1.5s
    starting api                +4.5s     1.4s
    waiting_for_new_routes web  +5.9s     0ms
    waiting_for_switch web      +5.9s     148ms
    waiting_for_new_routes api  +6.0s     0ms
    switching_traffic           +6.0s     12ms
    recording                   +6.0s     174ms
    checking_ingress            +6.1s     81ms
```

### deployment show --json

```console
$ ployz deployment show d9546b65-dce3-44df-9933-dd2a8bbe9f03 --json
# exit 0
```

stdout:
```
{
  "admitted_at": 1796449697,
  "admitted_by": null,
  "builds": [],
  "ci": null,
  "ended_at": 1796449703,
  "environment": {
    "id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
    "name": "production",
    "project": "shop",
    "revision": 8
  },
  "environment_id": "e8bb44c5-39e5-445f-90b7-970476f2bb93",
  "held": false,
  "id": "d9546b65-dce3-44df-9933-dd2a8bbe9f03",
  "in_flight": false,
  "live_at": 1796449703,
  "message": "first deploy",
  "namespace": "shop-production",
  "nodes": [
    {
      "id": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1",
      "name": "api",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796449703,
          "history": [
            {
              "at": 1796449697,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 1
              },
              "state": "pending"
            },
            {
              "at": 1796449699,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 6
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 13
              },
              "state": "pending"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 14
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 15
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449702,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 18
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449703,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 19
              },
              "state": "completed"
            }
          ],
          "machine_id": "eca3f4f59dcb41b5957b35286a13566d",
          "server": "alpha",
          "started_at": 1796449699,
          "state": "completed"
        }
      ],
      "type": "service"
    },
    {
      "id": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9",
      "name": "web",
      "outcome": "deployed",
      "rows": [
        {
          "finished_at": 1796449703,
          "history": [
            {
              "at": 1796449697,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 2
              },
              "state": "pending"
            },
            {
              "at": 1796449699,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 5
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 7
              },
              "state": "pending"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 8
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 9
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449702,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 16
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449703,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 20
              },
              "state": "completed"
            }
          ],
          "machine_id": "794b9aaad0d344c6a5eb43b50c148a7b",
          "server": "beta",
          "started_at": 1796449699,
          "state": "completed"
        },
        {
          "finished_at": 1796449703,
          "history": [
            {
              "at": 1796449697,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 3
              },
              "state": "pending"
            },
            {
              "at": 1796449698,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 4
              },
              "phase": "pulling_image",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 10
              },
              "state": "pending"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 11
              },
              "phase": "starting",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449701,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 12
              },
              "phase": "creating_container",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449702,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 17
              },
              "phase": "waiting_for_switch",
              "serving": false,
              "state": "running"
            },
            {
              "at": 1796449703,
              "marks": {
                "7b45cdd5b77545628762b21141126fc6": 21
              },
              "state": "completed"
            }
          ],
          "machine_id": "d3dfcbbd27c84a789f589eb8d618dcd5",
          "server": "gamma",
          "started_at": 1796449698,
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
        "machine_id": "794b9aaad0d344c6a5eb43b50c148a7b",
        "machine_name": "beta",
        "operation": {
          "machine_id": "794b9aaad0d344c6a5eb43b50c148a7b",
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
                "cloud.ployz.service.id": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9"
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
            "service_id": "7fb555232b9d415699491b971451be17",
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
        "machine_id": "d3dfcbbd27c84a789f589eb8d618dcd5",
        "machine_name": "gamma",
        "operation": {
          "machine_id": "d3dfcbbd27c84a789f589eb8d618dcd5",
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
                "cloud.ployz.service.id": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9"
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
            "service_id": "7fb555232b9d415699491b971451be17",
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
        "machine_id": "eca3f4f59dcb41b5957b35286a13566d",
        "machine_name": "alpha",
        "operation": {
          "machine_id": "eca3f4f59dcb41b5957b35286a13566d",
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
                "cloud.ployz.service.id": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1"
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
            "service_id": "e425b92a28414a60b1cefcdf5744efb1",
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
        "eca3f4f59dcb41b5957b35286a13566d"
      ],
      "web": [
        "794b9aaad0d344c6a5eb43b50c148a7b",
        "d3dfcbbd27c84a789f589eb8d618dcd5"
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
  "runner": "cli-edd4b450-d028-4bd6-9f56-5a3e73679cff",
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
  "started_at": 1796449697,
  "status": "applied",
  "steps": [
    {
      "ended_at": 1796449697000,
      "name": "queued",
      "started_at": 1796449697000
    },
    {
      "ended_at": 1796449697549,
      "name": "planning",
      "started_at": 1796449697367
    },
    {
      "ended_at": 1796449701502,
      "name": "pulling_images",
      "started_at": 1796449697563
    },
    {
      "ended_at": 1796449702770,
      "name": "starting",
      "service": "web",
      "started_at": 1796449701274
    },
    {
      "ended_at": 1796449702910,
      "name": "starting",
      "service": "api",
      "started_at": 1796449701502
    },
    {
      "ended_at": 1796449702884,
      "name": "waiting_for_new_routes",
      "service": "web",
      "started_at": 1796449702884
    },
    {
      "ended_at": 1796449703032,
      "name": "waiting_for_switch",
      "service": "web",
      "started_at": 1796449702884
    },
    {
      "ended_at": 1796449703020,
      "name": "waiting_for_new_routes",
      "service": "api",
      "started_at": 1796449703020
    },
    {
      "ended_at": 1796449703032,
      "name": "switching_traffic",
      "started_at": 1796449703020
    },
    {
      "ended_at": 1796449703207,
      "name": "recording",
      "started_at": 1796449703033
    },
    {
      "ended_at": 1796449703179,
      "name": "checking_ingress",
      "started_at": 1796449703098
    }
  ],
  "trace_id": "d9546b65dce344df9933dd2a8bbe9f03",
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

