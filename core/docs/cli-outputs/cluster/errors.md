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
SERVER	REGION	POOL	MEMBERSHIP	STORAGE	DISK	PUBLIC IP	SUBNET	DAEMON	OS
alpha	default	-	up	Docker only, as of 6m ago	1.0 ms, as of 6m ago	203.0.113.10	10.210.0.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only, as of 5m ago	2.7 ms, as of 5m ago	203.0.113.10	10.210.1.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
gamma	default	-	up	Docker only, as of 5m ago	0.8 ms, as of 5m ago	203.0.113.10	10.210.2.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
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
        "id": "1703d190e9484706859888437e9e39f0",
        "labels": {
          "region": "default"
        },
        "name": "alpha",
        "public_ip": "203.0.113.10",
        "public_key": "06cuMS0CCBbnSfzpXMuAXP/dXLCuvYQUS+wn/kJ0KUI=",
        "runtime": {
          "architecture": "x86_64",
          "daemon_version": "0.4.0-beta.5",
          "device_enforcement": true,
          "disk_sync": {
            "observed_at_unix_seconds": 1796197125,
            "write_micros": 1010
          },
          "docker_version": "29.1.3",
          "hostname": "9d5927147c30",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "0531cab1ea28058996cc044172c7cb627671796e75ad8cc9e2c6ccca1a915e97",
          "memory_available_bytes": 55663161344,
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "pool_committable_bytes": 375809638400,
          "running_builds": 0,
          "storage": {
            "observed_at_unix_seconds": 1796197125,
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
      "slow_disk": false,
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
        "id": "948c356514904d9586900376f48a4bda",
        "join_approval": {
          "body": "{\"admitting_machines\":[\"1703d190e9484706859888437e9e39f0\"],\"bootstrap\":[{\"advertised_endpoints\":[\"192.168.128.2:51820\",\"203.0.113.10:51820\"],\"id\":\"1703d190e9484706859888437e9e39f0\",\"name\":\"alpha\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[211,167,46,49,45,2,8,22,231,73,252,233,92,203,128,92,255,221,92,176,174,189,132,20,75,236,39,254,66,116,41,66],\"subnet\":\"10.210.0.0/24\"}],\"cluster\":\"0T79SEmFKMrQY6WMYYf1i7dDBBglR1Empntbtc2+WnI=\",\"devices\":[\"58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936\"],\"expires_at\":1796198061194,\"issued_at\":1796197161194,\"machine\":{\"advertised_endpoints\":[\"192.168.128.3:51820\",\"203.0.113.10:51820\"],\"id\":\"948c356514904d9586900376f48a4bda\",\"name\":\"beta\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[53,146,201,154,239,136,215,251,54,50,83,236,248,75,100,145,77,109,189,13,117,222,230,101,18,101,243,155,94,254,143,82],\"subnet\":\"10.210.1.0/24\"},\"network\":\"10.210.0.0/16\",\"sealing_recipient\":[53,146,201,154,239,136,215,251,54,50,83,236,248,75,100,145,77,109,189,13,117,222,230,101,18,101,243,155,94,254,143,82],\"signer\":\"58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936\"}",
          "signatures": [
            {
              "key": "58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936",
              "signature": "47b9edf5df062846e036da5d01de339df9eb8a7ebf86c9f8fbafda4b9fedffb6fcb00cd20a01185b1ffa15da6d03f30f91369964e682a242d3f41d9d99b44704"
            }
          ]
        },
        "labels": {
          "region": "default"
        },
        "name": "beta",
        "public_ip": "203.0.113.10",
        "public_key": "NZLJmu+I1/s2MlPs+EtkkU1tvQ113uZlEmXzm17+j1I=",
        "runtime": {
          "architecture": "x86_64",
          "daemon_version": "0.4.0-beta.5",
          "device_enforcement": true,
          "disk_sync": {
            "observed_at_unix_seconds": 1796197526,
            "write_micros": 833
          },
          "docker_version": "29.1.3",
          "hostname": "07fa87c44dbf",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "7fb3bcc91fb4d64b302620b8df183051a03b6570739fe66b3f247f51e399474c",
          "memory_available_bytes": 54824075264,
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "pool_committable_bytes": 374735896576,
          "running_builds": 0,
          "storage": {
            "observed_at_unix_seconds": 1796197166,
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
        "median_ns": 258760,
        "population_stddev_ns": 79327
      },
      "selected_endpoint": null,
      "slow_disk": false,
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
        "id": "742f8b958f2a481284f94f290a1a4101",
        "join_approval": {
          "body": "{\"admitting_machines\":[\"1703d190e9484706859888437e9e39f0\"],\"bootstrap\":[{\"advertised_endpoints\":[\"192.168.128.2:51820\",\"203.0.113.10:51820\"],\"id\":\"1703d190e9484706859888437e9e39f0\",\"name\":\"alpha\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[211,167,46,49,45,2,8,22,231,73,252,233,92,203,128,92,255,221,92,176,174,189,132,20,75,236,39,254,66,116,41,66],\"subnet\":\"10.210.0.0/24\"},{\"advertised_endpoints\":[\"192.168.128.3:51820\",\"203.0.113.10:51820\"],\"id\":\"948c356514904d9586900376f48a4bda\",\"name\":\"beta\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[53,146,201,154,239,136,215,251,54,50,83,236,248,75,100,145,77,109,189,13,117,222,230,101,18,101,243,155,94,254,143,82],\"subnet\":\"10.210.1.0/24\"}],\"cluster\":\"0T79SEmFKMrQY6WMYYf1i7dDBBglR1Empntbtc2+WnI=\",\"devices\":[\"58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936\"],\"expires_at\":1796198074583,\"issued_at\":1796197174583,\"machine\":{\"advertised_endpoints\":[\"192.168.128.4:51820\",\"203.0.113.10:51820\"],\"id\":\"742f8b958f2a481284f94f290a1a4101\",\"name\":\"gamma\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[58,164,117,247,105,129,197,170,159,156,212,113,3,185,221,66,151,62,54,194,252,75,96,171,240,130,107,238,238,169,184,93],\"subnet\":\"10.210.2.0/24\"},\"network\":\"10.210.0.0/16\",\"sealing_recipient\":[58,164,117,247,105,129,197,170,159,156,212,113,3,185,221,66,151,62,54,194,252,75,96,171,240,130,107,238,238,169,184,93],\"signer\":\"58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936\"}",
          "signatures": [
            {
              "key": "58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936",
              "signature": "6ee775d587cfb0d63ca7d20c69ed67cdead5b8a23ee36ca18c62b101b953965b7dd8f5a7eab1bf285feb9d47c18443e07d76e45cc1a5608f90533bcbdf206107"
            }
          ]
        },
        "labels": {
          "region": "default"
        },
        "name": "gamma",
        "public_ip": "203.0.113.10",
        "public_key": "OqR192mBxaqfnNRxA7ndQpc+NsL8S2Cr8IJr7u6puF0=",
        "runtime": {
          "architecture": "x86_64",
          "daemon_version": "0.4.0-beta.5",
          "device_enforcement": true,
          "disk_sync": {
            "observed_at_unix_seconds": 1796197176,
            "write_micros": 787
          },
          "docker_version": "29.1.3",
          "hostname": "9dd9a3bbe264",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "b060af7ec589b8d14b3185ab1eb645d6b31421077b610520d11e6270042ba7d2",
          "memory_available_bytes": 57014915072,
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "pool_committable_bytes": 375809638400,
          "running_builds": 0,
          "storage": {
            "observed_at_unix_seconds": 1796197176,
            "storage": {
              "state": "stateless"
            }
          },
          "store_filesystem": "ext4",
          "store_syncs_commits": true
        },
        "subnet": "10.210.2.0/24"
      },
      "membership": "suspect",
      "membership_evidence": {
        "kind": "suspect"
      },
      "path": {
        "large_packets": "carried",
        "mtu": 1420
      },
      "rtt": {
        "median_ns": 238101,
        "population_stddev_ns": 40478
      },
      "selected_endpoint": null,
      "slow_disk": false,
      "storage": {
        "state": "stateless"
      },
      "wireguard": {
        "state": "up"
      }
    }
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
api	alpha	running	0	1m
web	alpha	running	0	2m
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
      "address": "10.210.0.160",
      "admission": "signed",
      "container_id": "a5a0bdd4aa2724cc5e3cac4e706bec476f424c6f70c91eb5acc8083ade2bb1f2",
      "created_at_unix_nanos": 1796197467477818548,
      "display_name": "api-5ec7227b2f8d",
      "effective_healthcheck": {
        "state": "disabled"
      },
      "gen": 1839306206357480,
      "kind": "service_container",
      "labels": {
        "cloud.ployz.service.id": "9d0150c4-13ca-4b6e-bc6b-520308bcce5f",
        "ployz.creation.key": "b5278861-d6ba-4551-9466-b73a764fcd8d:ee0cd4d1ef4da21f:0",
        "ployz.deployment.id": "b5278861-d6ba-4551-9466-b73a764fcd8d",
        "ployz.gen": "1839306206357480",
        "ployz.managed": "",
        "ployz.namespace": "shop-production",
        "ployz.network.ipv6": "true",
        "ployz.origins": "{\"shop-production_vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72\":\"a0f1df35eec01f8ff6a4935f6e4bb20a141a2d91b8245bcc4715145aab2a6969\"}",
        "ployz.service.id": "01c3e7c0ba2445b3a36fee6eb49e2358",
        "ployz.service.name": "api",
        "ployz.shared-writes": "shop-production_vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72"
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
          "shared_writes": [
            "vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72"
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
            "volume": "vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72"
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
        "service_id": "01c3e7c0ba2445b3a36fee6eb49e2358",
        "update": {
          "monitor_millis": null,
          "order": "stop_first"
        },
        "volumes": [
          {
            "reference": "vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72",
            "source": {
              "birth": {
                "made_at": 1796197463710,
                "name": "data",
                "namespace": "shop-production",
                "nonce": "05ffa20b7a56f4e3b118a56129eecd06"
              },
              "driver": {
                "name": "local",
                "options": {}
              },
              "kind": "ordinary",
              "labels": {},
              "name": "shop-production_vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72",
              "scope": {
                "logical_name": "vol-de6cedfc-808b-4f30-bb0b-353c87d5fc72",
                "namespace": "shop-production"
              }
            }
          }
        ]
      },
      "rotation": "in",
      "run": {
        "restart_count": 0,
        "started_at_unix_nanos": 1796197468355466105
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
  "omitted": [
    {
      "machine_id": "742f8b958f2a481284f94f290a1a4101",
      "reason": "down"
    }
  ]
}
```

stderr:
```
! gamma is down. If it's gone: ployz server forget gamma
```

### logs (gamma stopped)

```console
$ ployz logs web -n 1
# exit 3
```

stdout:
```
2026-12-02T07:45:57.769276233+00:00 alpha web/d5646cb7d174 | tick
```

stderr:
```
! gamma is down. If it's gone: ployz server forget gamma
```

### server logs (gamma stopped)

```console
$ ployz server logs -n 1
# exit 3
```

stdout:
```
2026-12-02T07:45:58+00:00 alpha ployz | ployz testkit journal entry
2026-12-02T07:45:58+00:00 beta ployz | ployz testkit journal entry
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

