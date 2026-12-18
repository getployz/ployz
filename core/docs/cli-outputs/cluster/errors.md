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
alpha	default	-	up	Docker only	203.0.113.10	10.210.0.0/24	0.4.2-beta.1	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only	203.0.113.10	10.210.1.0/24	0.4.2-beta.1	Ubuntu 24.04.5 LTS x86_64
gamma	default	-	up	Docker only	203.0.113.10	10.210.2.0/24	0.4.2-beta.1	Ubuntu 24.04.5 LTS x86_64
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
          "192.168.176.2:51820",
          "203.0.113.10:51820"
        ],
        "build_concurrency": null,
        "id": "5c24d23080464796ae26a20a87ea1dc3",
        "labels": {
          "region": "default"
        },
        "name": "alpha",
        "public_ip": "203.0.113.10",
        "public_key": "VgSvVW2uz1gUUeYYx0ofQPZo2H/mRsQJUudDjbLZKgQ=",
        "runtime": {
          "architecture": "x86_64",
          "building": false,
          "daemon_version": "0.4.2-beta.1",
          "device_enforcement": true,
          "docker_disk_flags": {
            "nearly_full": false,
            "under_build_floor": true
          },
          "docker_version": "29.1.3",
          "hostname": "245bea787dfb",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "e7c70cecbcde36f6d80e69520bab5af11211a4cde369b1326aa5d4eeaf8403c6",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796836398,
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
          "192.168.176.3:51820",
          "203.0.113.10:51820"
        ],
        "build_concurrency": null,
        "id": "33295477ffc144f7a12803048a4cdca1",
        "labels": {
          "region": "default"
        },
        "name": "beta",
        "public_ip": "203.0.113.10",
        "public_key": "WAfEDT+jGMnt0x7mqCUYSGrtCGR2On5EaUvOtVU9eGQ=",
        "runtime": {
          "architecture": "x86_64",
          "building": false,
          "daemon_version": "0.4.2-beta.1",
          "device_enforcement": true,
          "docker_disk_flags": {
            "nearly_full": false,
            "under_build_floor": true
          },
          "docker_version": "29.1.3",
          "hostname": "99cf76a88bc4",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "50724835594648cfcb02e227151ea7e93482b12e02f54e649fda8689424ecb83",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796836417,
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
        "median_ns": 384714,
        "population_stddev_ns": 802006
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
          "192.168.176.4:51820",
          "203.0.113.10:51820"
        ],
        "build_concurrency": null,
        "id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
        "labels": {
          "region": "default"
        },
        "name": "gamma",
        "public_ip": "203.0.113.10",
        "public_key": "5jHejOD32Uog0Hu4hJ2AFwDOaCkb59zD1M3fVBX2Jhc=",
        "runtime": {
          "architecture": "x86_64",
          "building": false,
          "daemon_version": "0.4.2-beta.1",
          "device_enforcement": true,
          "docker_disk_flags": {
            "nearly_full": false,
            "under_build_floor": true
          },
          "docker_version": "29.1.3",
          "hostname": "9fce2aa4a5d2",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "a14aac2d91c4144bba0810754bc9ba0ea57025b0c269e05381a09ccaed49d55a",
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "storage": {
            "observed_at_unix_seconds": 1796836422,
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
        "median_ns": 438202,
        "population_stddev_ns": 617393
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
api	beta	running	0	44s
web	alpha	running	0	2m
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
      "address": "10.210.1.5",
      "admission": "signed",
      "container_id": "661912d21feee0f351306fad0adf3196beb4a194d84e1bc3a4f48fb1fc46880f",
      "created_at_unix_nanos": 1796836760928648804,
      "display_name": "api-3459523c9c76",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839960809144447,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "315162d8-450d-484a-acb6-827829622b7f",
        "ployz.creation.key": "c1f0dbc4-971b-4d05-a27d-b7bc43d670ba:7d9f105fd8da684c:0",
        "ployz.deployment.id": "c1f0dbc4-971b-4d05-a27d-b7bc43d670ba",
        "ployz.gen": "1839960809144447",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.origins": "{\"shop-production_vol-49fccc05-9708-4e3e-abfa-391c0781da11\":\"2a9bf88a00822d06cb7a6ca5846c10f204328c6ec166517f6f675d2e2cc3977a\"}",
        "ployz.service.id": "161fde8a5eb74619b34ff2599a4bcf3e",
        "ployz.service.name": "api",
        "ployz.shared-writes": "shop-production_vol-49fccc05-9708-4e3e-abfa-391c0781da11"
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
          "shared_writes": [
            "vol-49fccc05-9708-4e3e-abfa-391c0781da11"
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
            "volume": "vol-49fccc05-9708-4e3e-abfa-391c0781da11"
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
        "service_id": "161fde8a5eb74619b34ff2599a4bcf3e",
        "update": {
          "monitor_millis": null,
          "order": "stop_first"
        },
        "volumes": [
          {
            "reference": "vol-49fccc05-9708-4e3e-abfa-391c0781da11",
            "source": {
              "birth": {
                "made_at": 1796836723302,
                "name": "data",
                "namespace": "shop-production",
                "nonce": "e55b9b21732afc2a43039a671207d046"
              },
              "driver": {
                "name": "local",
                "options": {}
              },
              "kind": "ordinary",
              "labels": {},
              "name": "shop-production_vol-49fccc05-9708-4e3e-abfa-391c0781da11",
              "scope": {
                "logical_name": "vol-49fccc05-9708-4e3e-abfa-391c0781da11",
                "namespace": "shop-production"
              }
            }
          }
        ]
      },
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796836761437544771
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
    },
    {
      "machine_id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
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
      "machine_id": "4a7ee27bc2314a228ba3dc6a7c3742e1"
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
2026-12-09T17:20:16.795583486+00:00 alpha web/8fb8a3ff451b | tick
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
2026-12-09T17:20:18+00:00 alpha ployz | ployz testkit journal entry
2026-12-09T17:20:18+00:00 beta ployz | ployz testkit journal entry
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
Restarted shop-production/web on alpha.
```

stderr:
```
! gamma is down. If it's gone: ployz server forget gamma
```

