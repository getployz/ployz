### ps

```console
$ ployz ps
# exit 0
```

stdout:
```
SERVICE	SERVER	STATE	RESTARTS	UP
api	gamma	running	0	11s
web	beta	running	0	48s
web	alpha	running	0	1m
```

### ps --json

```console
$ ployz ps --json
# exit 0
```

stdout:
```
{
  "containers": [
    {
      "address": "10.210.2.4",
      "admission": "signed",
      "container_id": "5e74cad829a75071b1ff813a67fcfafeac7a42c44d1e52a7ee4b6d88587e821c",
      "created_at_unix_nanos": 1796450873194343320,
      "display_name": "api-8bcceea75c76",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839565693364476,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "66b9e27c-d8d3-465b-a567-e013d5c66bc8",
        "ployz.creation.key": "f4280f64-3f10-4b39-b31b-2f2cca6db80c:6e87af5d604b0c07:0",
        "ployz.deployment.id": "f4280f64-3f10-4b39-b31b-2f2cca6db80c",
        "ployz.gen": "1839565693364476",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "88186b88efb14e4a8566bddcac9c7da5",
        "ployz.service.name": "api"
      },
      "log_driver": "json-file",
      "machine_id": "a5c34610152840faa932bd5a5878ddb4",
      "namespace": "shop-production",
      "resolved_spec": {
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
          "environment": {
            "MODE": "<redacted>",
            "PORT": "<redacted>"
          },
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796451078466109925
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.1.4",
      "admission": "signed",
      "container_id": "b41ee576a7778eda00ba91ad630af3f3e3bd9d92c28b100d349a04b4537be9be",
      "created_at_unix_nanos": 1796450828349855489,
      "display_name": "web-1cabc80f198d",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839565647592561,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "8b4343a1-39ee-459f-af24-09629169a2ac",
        "ployz.creation.key": "0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4:dab348f6c43b01d0:0",
        "ployz.deployment.id": "0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4",
        "ployz.gen": "1839565647592561",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "abe3af9a63cd4f7a982e1003532de074",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "fd7e32fc1b0e4c44af605bb3a25adacd",
      "namespace": "shop-production",
      "resolved_spec": {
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
          "environment": {
            "GREETING": "<redacted>",
            "PORT": "<redacted>"
          },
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796451041981130659
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.0.4",
      "admission": "signed",
      "container_id": "e7ffa1aa61629a822893774c0905e2948ebc73e40419efcd9654ac9d43e9c65f",
      "created_at_unix_nanos": 1796450828297978674,
      "display_name": "web-3b18a8ccf20d",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839565647592561,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "8b4343a1-39ee-459f-af24-09629169a2ac",
        "ployz.creation.key": "0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4:dab348f6c43b01d0:1",
        "ployz.deployment.id": "0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4",
        "ployz.gen": "1839565647592561",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "abe3af9a63cd4f7a982e1003532de074",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "f73a7d5f15ed40db8cdb3b0766344083",
      "namespace": "shop-production",
      "resolved_spec": {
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
          "environment": {
            "GREETING": "<redacted>",
            "PORT": "<redacted>"
          },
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796451006354381050
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    }
  ],
  "failures": [],
  "omitted": []
}
```

### logs web -n 3

```console
$ ployz logs web -n 3
# exit 0
```

stdout:
```
2026-12-05T06:11:28.719459390+00:00 alpha web/e7ffa1aa6162 | tick
2026-12-05T06:11:30.418732164+00:00 beta web/b41ee576a777 | tick
2026-12-05T06:11:30.721174844+00:00 alpha web/e7ffa1aa6162 | tick
```

### logs (all Services) -n 2

```console
$ ployz logs -n 2
# exit 0
```

stdout:
```
2026-12-05T06:11:32.420071601+00:00 beta web/b41ee576a777 | tick
2026-12-05T06:11:32.734777833+00:00 alpha web/e7ffa1aa6162 | tick
```

### logs --json

```console
$ ployz logs web -n 2 --json | head -4
```

stdout (first lines):
```
{"container":"b41ee576a7778eda00ba91ad630af3f3e3bd9d92c28b100d349a04b4537be9be","container_id":"b41ee576a7778eda00ba91ad630af3f3e3bd9d92c28b100d349a04b4537be9be","deployment":"0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4","hook":null,"level":"info","line":"tick","machine":"beta","message":"tick\n","service":"web","service_id":"abe3af9a63cd4f7a982e1003532de074","stream":"stdout","timestamp":"2026-12-05T06:11:32.420071601+00:00","ts":"2026-12-05T06:11:32.420071601Z"}
{"container":"e7ffa1aa61629a822893774c0905e2948ebc73e40419efcd9654ac9d43e9c65f","container_id":"e7ffa1aa61629a822893774c0905e2948ebc73e40419efcd9654ac9d43e9c65f","deployment":"0a1a2e2b-d20a-4a69-b671-4bb7bd3df8c4","hook":null,"level":"info","line":"tick","machine":"alpha","message":"tick\n","service":"web","service_id":"abe3af9a63cd4f7a982e1003532de074","stream":"stdout","timestamp":"2026-12-05T06:11:32.734777833+00:00","ts":"2026-12-05T06:11:32.734777833Z"}
```

### logs --deployment

```console
$ ployz logs --deployment 0deff43d-0528-4e5e-9083-31724e569a85 -n 2
# exit 1
```

stderr:
```
error: no running container came from this Deployment
```

### logs unknown service

```console
$ ployz logs nope
# exit 1
```

stderr:
```
error: nope is not in Environment production, and its logs are not kept. Ployz Cloud keeps the logs of removed Services; sign in to read them.
valid: api, web
```

### exec

```console
$ ployz exec web -- echo hello from exec
# exit 0
```

stdout:
```
hello from exec
```

### exec --json

```console
$ ployz exec web --json -- echo hi
# exit 2
```

stdout:
```
{"error":{"cause":[],"code":"invalid_argument","details":null,"message":"ployz exec does not support --json"}}
```

### exec failing command

```console
$ ployz exec web -- sh -c echo\ oops\ \>\&2\;\ exit\ 3
# exit 3
```

stderr:
```
oops
```

### exec unknown service

```console
$ ployz exec nope -- true
# exit 1
```

stderr:
```
error: No Service named nope in Environment production
valid: api, web
```

