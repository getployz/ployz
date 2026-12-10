### ps

```console
$ ployz ps
# exit 0
```

stdout:
```
SERVICE	SERVER	STATE	RESTARTS	UP
api	beta	running	0	10s
web	gamma	running	0	1m
web	alpha	running	0	44s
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
      "address": "10.210.1.4",
      "admission": "signed",
      "container_id": "a11efbb14c0ff0b288b295ef917a0f0c1afbcca2aba057d0a24d48c32985306a",
      "created_at_unix_nanos": 1796836522267559452,
      "display_name": "api-8ffbeb985cb7",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839960598477168,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "315162d8-450d-484a-acb6-827829622b7f",
        "ployz.creation.key": "314b6b89-498f-4e7b-b318-d2ee32c8873d:5321eeb561cb7b07:0",
        "ployz.deployment.id": "314b6b89-498f-4e7b-b318-d2ee32c8873d",
        "ployz.gen": "1839960598477168",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "161fde8a5eb74619b34ff2599a4bcf3e",
        "ployz.service.name": "api"
      },
      "log_driver": "json-file",
      "machine_id": "33295477ffc144f7a12803048a4cdca1",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796836709041475232
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.2.4",
      "admission": "signed",
      "container_id": "33c7f7ba4c53799641111b04cadb7065c256a26725310fb2c781148f148239e7",
      "created_at_unix_nanos": 1796836486158693868,
      "display_name": "web-08de8552391e",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839960561485921,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "d1415329-5cea-4941-80df-4c5b55456fa8",
        "ployz.creation.key": "b847140a-41ba-44b5-bf58-fcd1a3bde886:1dcf894c3395d700:0",
        "ployz.deployment.id": "b847140a-41ba-44b5-bf58-fcd1a3bde886",
        "ployz.gen": "1839960561485921",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "094c6b731b3f464b9e9ac0e0f909023d",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796836638976797668
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.0.4",
      "admission": "signed",
      "container_id": "8fb8a3ff451b11a67394ff026ad502b34069da623d3bc64328ab44f3d9f4fc58",
      "created_at_unix_nanos": 1796836486142706867,
      "display_name": "web-abcc8c7dec60",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839960561485921,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "d1415329-5cea-4941-80df-4c5b55456fa8",
        "ployz.creation.key": "b847140a-41ba-44b5-bf58-fcd1a3bde886:1dcf894c3395d700:1",
        "ployz.deployment.id": "b847140a-41ba-44b5-bf58-fcd1a3bde886",
        "ployz.gen": "1839960561485921",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "094c6b731b3f464b9e9ac0e0f909023d",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "5c24d23080464796ae26a20a87ea1dc3",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796836674532026485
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
2026-12-09T17:18:37.186537037+00:00 gamma web/33c7f7ba4c53 | tick
2026-12-09T17:18:38.729117648+00:00 alpha web/8fb8a3ff451b | tick
2026-12-09T17:18:39.187634978+00:00 gamma web/33c7f7ba4c53 | tick
```

### logs (all Services) -n 2

```console
$ ployz logs -n 2
# exit 0
```

stdout:
```
2026-12-09T17:18:38.729117648+00:00 alpha web/8fb8a3ff451b | tick
2026-12-09T17:18:39.187634978+00:00 gamma web/33c7f7ba4c53 | tick
```

### logs --json

```console
$ ployz logs web -n 2 --json | head -4
```

stdout (first lines):
```
{"container":"33c7f7ba4c53799641111b04cadb7065c256a26725310fb2c781148f148239e7","container_id":"33c7f7ba4c53799641111b04cadb7065c256a26725310fb2c781148f148239e7","deployment":"b847140a-41ba-44b5-bf58-fcd1a3bde886","hook":null,"level":"info","line":"tick","machine":"gamma","message":"tick\n","service":"web","service_id":"094c6b731b3f464b9e9ac0e0f909023d","stream":"stdout","timestamp":"2026-12-09T17:18:39.187634978+00:00","ts":"2026-12-09T17:18:39.187634978Z"}
{"container":"8fb8a3ff451b11a67394ff026ad502b34069da623d3bc64328ab44f3d9f4fc58","container_id":"8fb8a3ff451b11a67394ff026ad502b34069da623d3bc64328ab44f3d9f4fc58","deployment":"b847140a-41ba-44b5-bf58-fcd1a3bde886","hook":null,"level":"info","line":"tick","machine":"alpha","message":"tick\n","service":"web","service_id":"094c6b731b3f464b9e9ac0e0f909023d","stream":"stdout","timestamp":"2026-12-09T17:18:40.730589095+00:00","ts":"2026-12-09T17:18:40.730589095Z"}
```

### logs --deployment

```console
$ ployz logs --deployment 2ee8c103-7b47-4adf-a98c-2d2854997ec0 -n 2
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

