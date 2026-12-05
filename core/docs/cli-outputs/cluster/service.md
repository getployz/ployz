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
privateDns = "web" (default)
registryCredential = - (default)
replicas = 2 (default 1)
restartPolicy = "unless-stopped" (default)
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
    "id": "bd2d1817-9635-4ad1-85d5-b9658aabc6cf",
    "name": "production",
    "project": "shop",
    "revision": 10
  },
  "id": "8b4343a1-39ee-459f-af24-09629169a2ac",
  "lineage": "8b4343a1-39ee-459f-af24-09629169a2ac",
  "name": "web",
  "private_dns": "web",
  "rollout": null,
  "row": "8b4343a1-39ee-459f-af24-09629169a2ac:node",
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
      "row": "8b4343a1-39ee-459f-af24-09629169a2ac:variables.GREETING",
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
Stopped shop-production/api on gamma.
```

### service start

```console
$ ployz service start api
# exit 0
```

stdout:
```
Started shop-production/api on gamma.
```

### service restart

```console
$ ployz service restart web
# exit 0
```

stdout:
```
Restarted shop-production/web on alpha.
Restarted shop-production/web on beta.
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
      "container_id": "5e74cad829a75071b1ff813a67fcfafeac7a42c44d1e52a7ee4b6d88587e821c",
      "machine_id": "a5c34610152840faa932bd5a5878ddb4",
      "service": "shop-production/api"
    }
  ],
  "failures": [],
  "notes": [
    "Restarted shop-production/api on gamma."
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
Forwarding 127.0.0.1:45525 to shop-production/web (web-3b18a8ccf20d) port 80.
```

stderr:
```
Ctrl-C stops it.
# exit 124
```

### service port-forward --json (killed after 4s)

stdout:
```
{"container":"b41ee576a7778eda00ba91ad630af3f3e3bd9d92c28b100d349a04b4537be9be","local":"127.0.0.1:41949","remote":"10.210.1.4:80","service":"shop-production/web"}
```

stderr:
```
# exit 124
```

