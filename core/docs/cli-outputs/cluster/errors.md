### server show unknown

```console
$ ployz server show nope
# exit 1
```

stderr:
```
error: Could not show Server nope.
  cause: No Server named "nope"
inspect: ployz server ls
```

### service inspect unknown

```console
$ ployz service inspect nope
# exit 1
```

stderr:
```
error: No Service named nope in Environment production
valid: web, api
```

### server rm without --yes

```console
$ ployz server rm gamma
# exit 4
```

stderr:
```
Removing Server gamma through context default:
└─ Volumes only this Server holds, lost with it:
   └─ store
Based on what the connected Server can see; other Servers may hold more.

error: Remove Server gamma needs your yes, and there's no terminal to ask in. Nothing removed.
retry: ployz server rm gamma --yes
```

### server drain unknown

```console
$ ployz server drain nope
# exit 1
```

stderr:
```
error: Server nope was not found
```

### server ls (gamma stopped)

```console
$ ployz server ls
# exit 0
```

stdout:
```
SERVER	REGION	POOL	MEMBERSHIP	STORAGE	PUBLIC IP	SUBNET	DAEMON	OS
alpha	default	-	up	Docker only	203.0.113.10	10.210.0.0/24	0.4.0-beta.6	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only	203.0.113.10	10.210.1.0/24	0.4.0-beta.6	Ubuntu 24.04.5 LTS x86_64
gamma	default	-	up	Docker only	203.0.113.10	10.210.2.0/24	0.4.0-beta.6	Ubuntu 24.04.5 LTS x86_64
```

stderr:
```
! Server alpha's builds may lose their cache: its disk is under the space they keep free.
! Server beta's builds may lose their cache: its disk is under the space they keep free.
! Server gamma's builds may lose their cache: its disk is under the space they keep free.
```

### server ls --json (gamma stopped)

```console
$ ployz server ls --json
# exit 0
```

stdout:
```
{
  "failures": [],
  "omitted": [],
  "servers": [
    {
      "gateway": "10.210.0.1",
      "machine": {
        "accepts_builds": true,
        "accepts_ingress": true,
        "accepts_services": true,
        "advertised_endpoints": [
          "192.168.128.2:51820",
          "203.0.113.10:51820"
        ],
        "build_concurrency": null,
        "id": "f73a7d5f15ed40db8cdb3b0766344083",
        "labels": {
          "region": "default"
        },
        "name": "alpha",
        "public_ip": "203.0.113.10",
        "public_key": "uryjYBs2NDBiuY5XwagAlj2NbV4oZaCm0LT0MU0gTC0=",
        "runtime": {
          "architecture": "x86_64",
          "building": false,
          "daemon_version": "0.4.0-beta.6",
          "device_enforcement": true,
          "docker_disk_flags": {
            "nearly_full": false,
            "under_build_floor": true
          },
          "docker_version": "29.1.3",
          "hostname": "ea9f0ff99a73",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "adaa87cc9ad2349d672113ba2cb73d96351f437380431f90e10c2d5aae3320a3",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796450754,
            "storage": {
              "state": "stateless"
            }
          },
          "store_filesystem": "ext4",
          "store_syncs_commits": true
        },
        "subnet": "10.210.0.0/24"
      },
      "membership": "up",
      "rtt": null,
      "selected_endpoint": null,
      "storage": {
        "state": "stateless"
      }
    },
    {
      "gateway": "10.210.1.1",
      "machine": {
        "accepts_builds": true,
        "accepts_ingress": true,
        "accepts_services": true,
        "advertised_endpoints": [
          "192.168.128.3:51820",
          "203.0.113.10:51820"
        ],
        "build_concurrency": null,
        "id": "fd7e32fc1b0e4c44af605bb3a25adacd",
        "labels": {
          "region": "default"
        },
        "name": "beta",
        "public_ip": "203.0.113.10",
        "public_key": "qKKU6MQE433XrCS0+/15pZEG8JPrBUwThtR3nKQu9go=",
        "runtime": {
          "architecture": "x86_64",
          "building": false,
          "daemon_version": "0.4.0-beta.6",
          "device_enforcement": true,
          "docker_disk_flags": {
            "nearly_full": false,
            "under_build_floor": true
          },
          "docker_version": "29.1.3",
          "hostname": "9039fe500084",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "168986678145957eadb7e4ab907cecef882f98d5f8cc26ff4ad4a868f11e1112",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796450776,
            "storage": {
              "state": "stateless"
            }
          },
          "store_filesystem": "ext4",
          "store_syncs_commits": true
        },
        "subnet": "10.210.1.0/24"
      },
      "membership": "up",
      "membership_evidence": {
        "kind": "up"
      },
      "path": {
        "large_packets": "carried",
        "mtu": 1420
      },
      "rtt": {
        "median_ns": 2738262,
        "population_stddev_ns": 5542282
      },
      "selected_endpoint": null,
      "storage": {
        "state": "stateless"
      },
      "wireguard": {
        "state": "up"
      }
    },
    {
      "gateway": "10.210.2.1",
      "machine": {
        "accepts_builds": true,
        "accepts_ingress": true,
        "accepts_services": true,
        "advertised_endpoints": [
          "192.168.128.4:51820",
          "203.0.113.10:51820"
        ],
        "build_concurrency": null,
        "id": "a5c34610152840faa932bd5a5878ddb4",
        "labels": {
          "region": "default"
        },
        "name": "gamma",
        "public_ip": "203.0.113.10",
        "public_key": "wGSRMaHzZo3zuSjpX4X0xdiqixUb0pN3CUm87pcEeHY=",
        "runtime": {
          "architecture": "x86_64",
          "building": false,
          "daemon_version": "0.4.0-beta.6",
          "device_enforcement": true,
          "docker_disk_flags": {
            "nearly_full": false,
            "under_build_floor": true
          },
          "docker_version": "29.1.3",
          "hostname": "0e21907c0b31",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "9d41c8bbe616842f786ebc6e0bbe7c8e1186b2b692571a4bc723f46463409a9d",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796450781,
            "storage": {
              "state": "stateless"
            }
          },
          "store_filesystem": "ext4",
          "store_syncs_commits": true
        },
        "subnet": "10.210.2.0/24"
      },
      "membership": "up",
      "membership_evidence": {
        "kind": "up"
      },
      "path": {
        "large_packets": "carried",
        "mtu": 1420
      },
      "rtt": {
        "median_ns": 1431997,
        "population_stddev_ns": 627007
      },
      "selected_endpoint": null,
      "storage": {
        "state": "stateless"
      },
      "wireguard": {
        "state": "up"
      }
    }
  ],
  "warnings": [
    "Server alpha's builds may lose their cache: its disk is under the space they keep free.",
    "Server beta's builds may lose their cache: its disk is under the space they keep free.",
    "Server gamma's builds may lose their cache: its disk is under the space they keep free."
  ]
}
```

### server show gamma (stopped)

```console
$ ployz server show gamma
# exit 1
```

stderr:
```
error: Could not show Server gamma.
  cause: target Machine RPC timed out
```

### ps (gamma stopped)

```console
$ ployz ps
# exit 3
```

stdout:
```
SERVICE	SERVER	STATE	RESTARTS	UP
web	beta	running	0	2m
web	alpha	running	0	2m
api	gamma	unknown (gamma not answering)	-	-
```

stderr:
```
! gamma did not answer; its rows are missing.
```

### ps --json (gamma stopped)

```console
$ ployz ps --json
# exit 3
```

stdout:
```
{
  "containers": [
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
    },
    {
      "machine_id": "a5c34610152840faa932bd5a5878ddb4",
      "server": "not_answering",
      "service": "shop-production/api"
    }
  ],
  "failures": [
    {
      "error": {
        "code": "unavailable",
        "details": {
          "reason": "target_unanswered",
          "timed_out": true
        },
        "message": "target Machine RPC timed out"
      },
      "machine_id": "a5c34610152840faa932bd5a5878ddb4"
    }
  ],
  "omitted": []
}
```

stderr:
```
! gamma did not answer; its rows are missing.
```

### logs (gamma stopped)

```console
$ ployz logs web -n 1
# exit 3
```

stdout:
```
2026-12-05T06:13:16.843656221+00:00 alpha web/e7ffa1aa6162 | tick
```

stderr:
```
! gamma did not answer; its rows are missing.
```

### server logs (gamma stopped)

```console
$ ployz server logs -n 1
# exit 3
```

stdout:
```
2026-12-05T06:13:17+00:00 alpha ployz | ployz testkit journal entry
2026-12-05T06:13:17+00:00 beta ployz | ployz testkit journal entry
```

stderr:
```
! gamma is down. If it's gone: ployz server forget gamma
```

### service restart (gamma stopped)

```console
$ ployz service restart web
# exit 3
```

stdout:
```
Restarted shop-production/web on beta.
Restarted shop-production/web on alpha.
```

stderr:
```
! gamma is down. If it's gone: ployz server forget gamma
```

