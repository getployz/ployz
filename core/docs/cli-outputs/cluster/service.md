### service ls

```console
$ ployz service ls
# exit 0
```

stdout:
```
SERVICE	PRIVATE DNS	SOURCE	NEXT DEPLOY
api	api	image	-
web	web	image	-
```

### service inspect

```console
$ ployz service inspect web
# exit 0
```

stdout:
```
service = web
private dns = web
source = image
cpuLimit = No limit (default)
healthcheck = - (default)
image = "alpine:3.23.3" (no default)
maxRetries = 10 (default)
memLimit = No limit (default)
placement = - (default)
preDeployCommand = - (default)
preDeployTimeout = 300 (default)
privateDns = "web" (default)
registryCredential = - (default)
replicas = 2 (default 1)
restartPolicy = "unless-stopped" (default)
snapshotBeforeStart = None (default)
startCommand = "sh -c 'echo started; while true; do echo tick; sleep 2; done'" (no default)
stopGracePeriod = 30 (default)
stopSignal = Auto (default)
template = - (default)
updateOrder = Automatic (default)
autoDeploy = false (default)
env.GREETING = "hello"
env.GREETING.exported = false (default)
domains = -
```

### service inspect --json

```console
$ ployz service inspect web --json
# exit 0
```

stdout:
```
{
  "applied": true,
  "change": null,
  "changes": [],
  "domains": [],
  "environment": {
    "id": "8648e073-2beb-4071-835f-51e48bddc845",
    "name": "production",
    "project": "shop",
    "revision": 10
  },
  "id": "d1415329-5cea-4941-80df-4c5b55456fa8",
  "lineage": "d1415329-5cea-4941-80df-4c5b55456fa8",
  "name": "web",
  "private_dns": "web",
  "rollout": null,
  "row": "d1415329-5cea-4941-80df-4c5b55456fa8:node",
  "settings": [
    {
      "apply": "staged",
      "default": null,
      "path": "web.cpuLimit",
      "value": null
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.healthcheck",
      "value": null
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.image",
      "value": "alpine:3.23.3"
    },
    {
      "apply": "staged",
      "default": 10,
      "path": "web.maxRetries",
      "value": 10
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.memLimit",
      "value": null
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.placement",
      "value": null
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.preDeployCommand",
      "value": null
    },
    {
      "apply": "staged",
      "default": 300,
      "path": "web.preDeployTimeout",
      "value": 300
    },
    {
      "apply": "staged",
      "default": "web",
      "path": "web.privateDns",
      "value": "web"
    },
    {
      "apply": "immediate",
      "default": null,
      "path": "web.registryCredential",
      "value": null
    },
    {
      "apply": "staged",
      "default": 1,
      "path": "web.replicas",
      "value": 2
    },
    {
      "apply": "staged",
      "default": "unless-stopped",
      "path": "web.restartPolicy",
      "value": "unless-stopped"
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.snapshotBeforeStart",
      "value": null
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.startCommand",
      "value": "sh -c 'echo started; while true; do echo tick; sleep 2; done'"
    },
    {
      "apply": "staged",
      "default": 30,
      "path": "web.stopGracePeriod",
      "value": 30
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.stopSignal",
      "value": null
    },
    {
      "apply": "immediate",
      "default": null,
      "path": "web.template",
      "value": null
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.updateOrder",
      "value": null
    },
    {
      "apply": "immediate",
      "default": false,
      "path": "web.autoDeploy",
      "value": false
    },
    {
      "apply": "staged",
      "default": null,
      "path": "web.env.GREETING",
      "row": "d1415329-5cea-4941-80df-4c5b55456fa8:variables.GREETING",
      "value": "hello"
    },
    {
      "apply": "staged",
      "default": false,
      "path": "web.env.GREETING.exported",
      "value": false
    }
  ],
  "source": "image",
  "template": null,
  "values": {
    "autoDeploy": false,
    "env": {
      "GREETING": "hello"
    },
    "image": "alpine:3.23.3",
    "maxRetries": 10,
    "preDeployTimeout": 300,
    "privateDns": "web",
    "replicas": 2,
    "restartPolicy": "unless-stopped",
    "startCommand": "sh -c 'echo started; while true; do echo tick; sleep 2; done'",
    "stopGracePeriod": 30
  }
}
```

### service stop

```console
$ ployz service stop api
# exit 0
```

stdout:
```
Stopped shop-production/api on beta.
```

### service start

```console
$ ployz service start api
# exit 0
```

stdout:
```
Started shop-production/api on beta.
```

### service restart

```console
$ ployz service restart web
# exit 0
```

stdout:
```
Restarted shop-production/web on gamma.
Restarted shop-production/web on alpha.
```

### service restart --json

```console
$ ployz service restart api --json
# exit 0
```

stdout:
```
{
  "container_failures": [],
  "containers": [
    {
      "action": "restart",
      "container_id": "a11efbb14c0ff0b288b295ef917a0f0c1afbcca2aba057d0a24d48c32985306a",
      "machine_id": "33295477ffc144f7a12803048a4cdca1",
      "service": "shop-production/api"
    }
  ],
  "failures": [],
  "notes": [
    "Restarted shop-production/api on beta."
  ],
  "omitted": [],
  "untouched": []
}
```

### service stop unknown

```console
$ ployz service stop nope
# exit 1
```

stderr:
```
error: No Service named nope in Environment production
valid: api, web
```

### service port-forward (killed after 4s)

```console
$ ployz service port-forward web 0:80
```

stdout:
```
Forwarding 127.0.0.1:44249 to shop-production/web (web-08de8552391e) port 80.
```

stderr:
```
Ctrl-C stops it.
# exit 124
```

### service port-forward --json (killed after 4s)

stdout:
```
{"container":"33c7f7ba4c53799641111b04cadb7065c256a26725310fb2c781148f148239e7","local":"127.0.0.1:44407","remote":"10.210.2.4:80","service":"shop-production/web"}
```

stderr:
```
# exit 124
```

