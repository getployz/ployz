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
! Server gamma is running Services: shop-production/web.
next: ployz server drain gamma
Removing Server gamma through context default:
└─ No Volumes are lost.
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
        "id": "eca3f4f59dcb41b5957b35286a13566d",
        "labels": {
          "region": "default"
        },
        "name": "alpha",
        "public_ip": "203.0.113.10",
        "public_key": "9sd8NRuH2Frr8F93BoJsY1n0ZMuMdMmuMQGCZUOGdxo=",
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
          "hostname": "b9b86169c71f",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "48273b95c60b03bdff3a4fc72da709e7bb44629be88fbcadacde9e4358008e2b",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796449626,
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
        "id": "794b9aaad0d344c6a5eb43b50c148a7b",
        "labels": {
          "region": "default"
        },
        "name": "beta",
        "public_ip": "203.0.113.10",
        "public_key": "OfcB5ZezOhXuAX9fCoTpKpiO1Yah9dUI/pkUpz/zUz8=",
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
          "hostname": "61a5f560ea2e",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "800de82eab11b676c4009bf3e440ae203118f7a1c97f1eee5db229bfe26b4865",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796449649,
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
        "median_ns": 606746,
        "population_stddev_ns": 466835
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
        "id": "d3dfcbbd27c84a789f589eb8d618dcd5",
        "labels": {
          "region": "default"
        },
        "name": "gamma",
        "public_ip": "203.0.113.10",
        "public_key": "oVvxl4LyCsrvW1CUv6xj5SonhD0bXp1hd8L62lhbLEY=",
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
          "hostname": "af260eb98334",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "b9b5062e62b93f4dbab1ed2f7590cb6ae8daddfa3a42a9cf234795e13a42c3c9",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796449655,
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
        "median_ns": 371720,
        "population_stddev_ns": 780346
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
api	alpha	running	0	40s
web	beta	running	0	2m
web	gamma	unknown (gamma not answering)	-	-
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
      "address": "10.210.0.5",
      "admission": "signed",
      "container_id": "ac7388bb83efab35c83129e6c674f3321c8a6f8cf6f3e2304a37d33af62a22e1",
      "created_at_unix_nanos": 1796449975239434649,
      "display_name": "api-c60002454471",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839564741815117,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "ef35f5a0-e24b-45f6-893b-acc6df1aafa1",
        "ployz.creation.key": "b886475e-9a81-40bd-b9cd-c6de5dac7a19:ec647b9c7fdea664:0",
        "ployz.deployment.id": "b886475e-9a81-40bd-b9cd-c6de5dac7a19",
        "ployz.gen": "1839564741815117",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.origins": "{\"shop-production_vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7\":\"a621cfdb649df6bff80f0f8755d133abed7c7e9524f7bd412b909704f1e8b602\"}",
        "ployz.service.id": "e425b92a28414a60b1cefcdf5744efb1",
        "ployz.service.name": "api",
        "ployz.shared-writes": "shop-production_vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7"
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
          "shared_writes": [
            "vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7"
          ],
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
        "mounts": [
          {
            "no_copy": false,
            "read_only": false,
            "subpath": null,
            "target": "/data",
            "volume": "vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7"
          }
        ],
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
          "order": "stop_first"
        },
        "volumes": [
          {
            "reference": "vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7",
            "source": {
              "birth": {
                "made_at": 1796449938802,
                "name": "data",
                "namespace": "shop-production",
                "nonce": "d69a9bc31b07de569cb0a5c37c098671"
              },
              "driver": {
                "name": "local",
                "options": {}
              },
              "kind": "ordinary",
              "labels": {},
              "name": "shop-production_vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7",
              "scope": {
                "logical_name": "vol-a82f6e2c-fdd4-402c-9545-ec584b0844a7",
                "namespace": "shop-production"
              }
            }
          }
        ]
      },
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796449975336852941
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
    },
    {
      "machine_id": "d3dfcbbd27c84a789f589eb8d618dcd5",
      "server": "not_answering",
      "service": "shop-production/web"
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
      "machine_id": "d3dfcbbd27c84a789f589eb8d618dcd5"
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
2026-12-05T05:53:46.885995292+00:00 beta web/e50905d0ab86 | tick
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
2026-12-05T05:53:51+00:00 alpha ployz | ployz testkit journal entry
2026-12-05T05:53:51+00:00 beta ployz | ployz testkit journal entry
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
```

stderr:
```
! gamma is down. If it's gone: ployz server forget gamma
```

