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
web	alpha	running	0	48s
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
      "container_id": "c332a3bb4f60473964d014c6c7bc9463ee98d9ac51da9b2857347fc73957587c",
      "created_at_unix_nanos": 1796197263741598296,
      "display_name": "api-b23fa3d08077",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839305997667721,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f",
        "ployz.creation.key": "7520a177-d05d-4497-8c6b-1e162b9125bf:b8996d79b74be751:0",
        "ployz.deployment.id": "7520a177-d05d-4497-8c6b-1e162b9125bf",
        "ployz.gen": "1839305997667721",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "01c3e7c0ba2445b3a36fee6eb49e2358",
        "ployz.service.name": "api"
      },
      "log_driver": "json-file",
      "machine_id": "948c356514904d9586900376f48a4bda",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796197449592932481
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.2.4",
      "admission": "signed",
      "container_id": "3b1eeb646e45b6068ed94416e90e11f77a0564939b2c7615f701205f47b49a2b",
      "created_at_unix_nanos": 1796197225379170608,
      "display_name": "web-c23794f27a30",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839305958335676,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "08689560-8767-4dea-bb0c-fc80b63c084f",
        "ployz.creation.key": "017cd2a1-8084-441b-970c-71b1b5bd4f2c:1224e3142ccf3037:0",
        "ployz.deployment.id": "017cd2a1-8084-441b-970c-71b1b5bd4f2c",
        "ployz.gen": "1839305958335676",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "3f59052643214399beebc83da489626e",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "742f8b958f2a481284f94f290a1a4101",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796197374289812696
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.0.4",
      "admission": "signed",
      "container_id": "d5646cb7d174192667d137f97f3f2cb7674b32083c4830d844b54a751376bd3f",
      "created_at_unix_nanos": 1796197225353255668,
      "display_name": "web-9f819cae795c",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839305958335676,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "08689560-8767-4dea-bb0c-fc80b63c084f",
        "ployz.creation.key": "017cd2a1-8084-441b-970c-71b1b5bd4f2c:1224e3142ccf3037:1",
        "ployz.deployment.id": "017cd2a1-8084-441b-970c-71b1b5bd4f2c",
        "ployz.gen": "1839305958335676",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "3f59052643214399beebc83da489626e",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "1703d190e9484706859888437e9e39f0",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796197411484411100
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
2026-12-02T07:44:18.509814572+00:00 gamma web/3b1eeb646e45 | tick
2026-12-02T07:44:19.704811656+00:00 alpha web/d5646cb7d174 | tick
2026-12-02T07:44:20.510993805+00:00 gamma web/3b1eeb646e45 | tick
```

### logs (all Services) -n 2

```console
$ ployz logs -n 2
# exit 0
```

stdout:
```
2026-12-02T07:44:19.704811656+00:00 alpha web/d5646cb7d174 | tick
2026-12-02T07:44:20.510993805+00:00 gamma web/3b1eeb646e45 | tick
```

### logs --json

```console
$ ployz logs web -n 2 --json | head -4
```

stdout (first lines):
```
{"container":"d5646cb7d174192667d137f97f3f2cb7674b32083c4830d844b54a751376bd3f","container_id":"d5646cb7d174192667d137f97f3f2cb7674b32083c4830d844b54a751376bd3f","deployment":"017cd2a1-8084-441b-970c-71b1b5bd4f2c","hook":null,"level":"info","line":"tick","machine":"alpha","message":"tick\n","service":"web","service_id":"3f59052643214399beebc83da489626e","stream":"stdout","timestamp":"2026-12-02T07:44:19.704811656+00:00","ts":"2026-12-02T07:44:19.704811656Z"}
{"container":"3b1eeb646e45b6068ed94416e90e11f77a0564939b2c7615f701205f47b49a2b","container_id":"3b1eeb646e45b6068ed94416e90e11f77a0564939b2c7615f701205f47b49a2b","deployment":"017cd2a1-8084-441b-970c-71b1b5bd4f2c","hook":null,"level":"info","line":"tick","machine":"gamma","message":"tick\n","service":"web","service_id":"3f59052643214399beebc83da489626e","stream":"stdout","timestamp":"2026-12-02T07:44:20.510993805+00:00","ts":"2026-12-02T07:44:20.510993805Z"}
```

### logs --deployment

```console
$ ployz logs --deployment 91b625f5-57f5-45bf-8613-5f1b35dcc68b -n 2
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

