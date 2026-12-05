### ps

```console
$ ployz ps
# exit 0
```

stdout:
```
SERVICE	SERVER	STATE	RESTARTS	UP
api	alpha	running	0	10s
web	gamma	running	0	1m
web	beta	running	0	44s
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
      "address": "10.210.0.4",
      "admission": "signed",
      "container_id": "26834982ccfc875e299d9340923b91d29e025489b533cb22bf627aa1ea3698e4",
      "created_at_unix_nanos": 1796449742709736476,
      "display_name": "api-1d741b7f3029",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839564535938326,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1",
        "ployz.creation.key": "199c7767-4e40-4f4a-9293-09adec123193:efdc4ace03f23adf:0",
        "ployz.deployment.id": "199c7767-4e40-4f4a-9293-09adec123193",
        "ployz.gen": "1839564535938326",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "e425b92a28414a60b1cefcdf5744efb1",
        "ployz.service.name": "api"
      },
      "log_driver": "json-file",
      "machine_id": "eca3f4f59dcb41b5957b35286a13566d",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796449924571533285
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.2.4",
      "admission": "signed",
      "container_id": "55ebc5017b898c7cae186aaeeeaf4b8a347be074fcbdbc863faf3fe12359190e",
      "created_at_unix_nanos": 1796449705476147941,
      "display_name": "web-ca44b0fc5819",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839564497985529,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9",
        "ployz.creation.key": "d2703bc8-c184-413e-b99e-a2cc10c1847e:8c96e51f7376473d:1",
        "ployz.deployment.id": "d2703bc8-c184-413e-b99e-a2cc10c1847e",
        "ployz.gen": "1839564497985529",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "7fb555232b9d415699491b971451be17",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "d3dfcbbd27c84a789f589eb8d618dcd5",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796449856668482812
      },
      "runtime": {
        "health": "not_configured",
        "state": "running"
      }
    },
    {
      "address": "10.210.1.4",
      "admission": "signed",
      "container_id": "e50905d0ab86b8b8cf3b43ada53f17351e7efb8ae8f3351902afb3d62b97f071",
      "created_at_unix_nanos": 1796449705479104789,
      "display_name": "web-5d873ca857e8",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839564497985529,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "6ec1ff6c-2199-40cb-9346-2ddb19dfa2f9",
        "ployz.creation.key": "d2703bc8-c184-413e-b99e-a2cc10c1847e:8c96e51f7376473d:0",
        "ployz.deployment.id": "d2703bc8-c184-413e-b99e-a2cc10c1847e",
        "ployz.gen": "1839564497985529",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.service.id": "7fb555232b9d415699491b971451be17",
        "ployz.service.name": "web"
      },
      "log_driver": "json-file",
      "machine_id": "794b9aaad0d344c6a5eb43b50c148a7b",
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
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796449890594559177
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
2026-12-05T05:52:12.932523353+00:00 gamma web/55ebc5017b89 | tick
2026-12-05T05:52:14.820565980+00:00 beta web/e50905d0ab86 | tick
2026-12-05T05:52:14.930419393+00:00 gamma web/55ebc5017b89 | tick
```

### logs (all Services) -n 2

```console
$ ployz logs -n 2
# exit 0
```

stdout:
```
2026-12-05T05:52:14.820565980+00:00 beta web/e50905d0ab86 | tick
2026-12-05T05:52:14.930419393+00:00 gamma web/55ebc5017b89 | tick
```

### logs --json

```console
$ ployz logs web -n 2 --json | head -4
```

stdout (first lines):
```
{"container":"e50905d0ab86b8b8cf3b43ada53f17351e7efb8ae8f3351902afb3d62b97f071","container_id":"e50905d0ab86b8b8cf3b43ada53f17351e7efb8ae8f3351902afb3d62b97f071","deployment":"d2703bc8-c184-413e-b99e-a2cc10c1847e","hook":null,"level":"info","line":"tick","machine":"beta","message":"tick\n","service":"web","service_id":"7fb555232b9d415699491b971451be17","stream":"stdout","timestamp":"2026-12-05T05:52:14.820565980+00:00","ts":"2026-12-05T05:52:14.820565980Z"}
{"container":"55ebc5017b898c7cae186aaeeeaf4b8a347be074fcbdbc863faf3fe12359190e","container_id":"55ebc5017b898c7cae186aaeeeaf4b8a347be074fcbdbc863faf3fe12359190e","deployment":"d2703bc8-c184-413e-b99e-a2cc10c1847e","hook":null,"level":"info","line":"tick","machine":"gamma","message":"tick\n","service":"web","service_id":"7fb555232b9d415699491b971451be17","stream":"stdout","timestamp":"2026-12-05T05:52:14.930419393+00:00","ts":"2026-12-05T05:52:14.930419393Z"}
```

### logs --deployment

```console
$ ployz logs --deployment d9546b65-dce3-44df-9933-dd2a8bbe9f03 -n 2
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

