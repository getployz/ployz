### server add: found a Cluster (pipe)

```console
$ ployz server add --standalone --no-install root@192.168.128.2 --name alpha
# exit 0
```

stdout:
```
Initialised Server alpha.
```

stderr:
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Switched context to default.
Waiting for the Server's daemon to start…
Approved this computer's device axi2gf6gzo on alpha.
```

### server add: join a second Server (TTY)

```console
$ ployz server add --standalone --no-install root@192.168.128.3 --name beta
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Approving Server beta on 10.210.1.0/24 with endpoints 192.168.128.3:51820, 203.0.113.10:51820 (join code pm3dxp7ws7gwwctfjdgx). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed.
Added Server beta.
Catching up with your other Servers…
Starting Globals on beta  0/0
Starting Globals on beta  0/1                                                   · ingress on beta  pending

Starting Globals on beta  0/1                                                   ⠋ ingress on beta  creating  0.0s

Starting Globals on beta  0/1                                                   ⠙ ingress on beta  creating  0.1s

Starting Globals on beta  0/1                                                   ⠹ ingress on beta  creating  0.2s

Starting Globals on beta  0/1                                                   ⠸ ingress on beta  creating  0.3s

Starting Globals on beta  0/1                                                   ⠼ ingress on beta  creating  0.4s

Starting Globals on beta  0/1                                                   ⠴ ingress on beta  creating  0.5s

Starting Globals on beta  0/1                                                   ⠦ ingress on beta  creating  0.6s

Starting Globals on beta  0/1                                                   ⠧ ingress on beta  creating  0.7s

Starting Globals on beta  0/1                                                   ⠇ ingress on beta  creating  0.8s

Starting Globals on beta  0/1                                                   ⠏ ingress on beta  creating  0.9s

Starting Globals on beta  0/1                                                   ⠋ ingress on beta  creating  1.0s

Starting Globals on beta  0/1                                                   ⠙ ingress on beta  creating  1.1s

Starting Globals on beta  0/1                                                   ⠹ ingress on beta  creating  1.2s

Starting Globals on beta  0/1                                                   ⠸ ingress on beta  creating  1.3s

Starting Globals on beta  0/1                                                   ⠼ ingress on beta  creating  1.4s

Starting Globals on beta  0/1                                                   ⠴ ingress on beta  creating  1.5s

Starting Globals on beta  0/1                                                   ⠦ ingress on beta  creating  1.6s

Starting Globals on beta  0/1                                                   ⠧ ingress on beta  creating  1.7s

Starting Globals on beta  0/1                                                   ⠇ ingress on beta  creating  1.8s

Starting Globals on beta  0/1                                                   ⠏ ingress on beta  creating  1.9s

Starting Globals on beta  0/1                                                   ⠋ ingress on beta  creating  2.0s

Starting Globals on beta  0/1                                                   ⠙ ingress on beta  creating  2.1s

Starting Globals on beta  0/1                                                   ⠹ ingress on beta  creating  2.2s

Starting Globals on beta  0/1                                                   ⠸ ingress on beta  creating  2.3s

Starting Globals on beta  0/1                                                   ⠼ ingress on beta  creating  2.4s

Starting Globals on beta  0/1                                                   ⠴ ingress on beta  creating  2.5s

Starting Globals on beta  0/1                                                   ⠦ ingress on beta  creating  2.6s

Starting Globals on beta  0/1                                                   ⠧ ingress on beta  creating  2.7s

Starting Globals on beta  0/1                                                   ⠇ ingress on beta  creating  2.8s

Starting Globals on beta  0/1                                                   ⠏ ingress on beta  creating  2.9s

Starting Globals on beta  0/1                                                   ⠋ ingress on beta  creating  3.0s

Starting Globals on beta  0/1                                                   ⠙ ingress on beta  creating  3.1s

Starting Globals on beta  0/1                                                   ⠹ ingress on beta  creating  3.2s

Starting Globals on beta  0/1                                                   ⠸ ingress on beta  creating  3.3s

Starting Globals on beta  0/1                                                   ⠼ ingress on beta  creating  3.4s

Starting Globals on beta  0/1                                                   ⠴ ingress on beta  creating  3.5s

Starting Globals on beta  0/1                                                   ⠦ ingress on beta  creating  3.6s

Starting Globals on beta  0/1                                                   ⠧ ingress on beta  creating  3.7s

Starting Globals on beta  0/1                                                   ⠇ ingress on beta  creating  3.8s

Starting Globals on beta  0/1                                                   ⠏ ingress on beta  creating  4.0s

Starting Globals on beta  0/1                                                   ⠋ ingress on beta  creating  4.1s

Starting Globals on beta  0/1                                                   ⠙ ingress on beta  creating  4.2s

Starting Globals on beta  0/1                                                   ⠹ ingress on beta  creating  4.3s

Starting Globals on beta  0/1                                                   ⠸ ingress on beta  creating  4.4s

Starting Globals on beta  0/1                                                   ⠼ ingress on beta  creating  4.5s

Starting Globals on beta  0/1                                                   ⠴ ingress on beta  creating  4.6s

Starting Globals on beta  0/1                                                   ⠦ ingress on beta  creating  4.7s

Starting Globals on beta  1/1                                                   ✔ ingress on beta  running  4.7s

Starting Globals on beta
✔ ingress on beta  running  4.7s
───────────────────────────
1 running · across 1 server
Server beta is ready.
# exit 0
```

### server add: join a third Server (--json)

```console
$ ployz server add --standalone --no-install root@192.168.128.4 --name gamma --json
# exit 0
```

stdout:
```
{"at":"2026-12-02T07:39:34Z","event":"note","message":"Approving Server gamma on 10.210.2.0/24 with endpoints 192.168.128.4:51820, 203.0.113.10:51820 (join code gs3wl6jfcnc5evrtwp52). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed."}
{"at":"2026-12-02T07:39:36Z","event":"note","message":"Added Server gamma."}
{"at":"2026-12-02T07:39:36Z","event":"note","message":"Catching up with your other Servers…"}
{"at":"2026-12-02T07:39:39Z","event":"note","message":"Starting Globals on gamma"}
{"at":"2026-12-02T07:39:39Z","event":"note","message":"  ingress on gamma: pending"}
{"at":"2026-12-02T07:39:39Z","event":"service","phase":"pending","server":"gamma","service":"ingress"}
{"at":"2026-12-02T07:39:39Z","event":"note","message":"  ingress on gamma: creating"}
{"at":"2026-12-02T07:39:39Z","event":"service","phase":"creating","server":"gamma","service":"ingress"}
{"at":"2026-12-02T07:39:40Z","event":"note","message":"  ingress on gamma: running"}
{"at":"2026-12-02T07:39:40Z","event":"service","phase":"running","server":"gamma","service":"ingress"}
{"at":"2026-12-02T07:39:40Z","event":"note","message":"1 running · across 1 server"}
{"at":"2026-12-02T07:39:40Z","event":"note","message":"Server gamma is ready."}
{"server":{"machine":{"accepts_builds":true,"accepts_ingress":true,"accepts_services":true,"advertised_endpoints":["192.168.128.4:51820","203.0.113.10:51820"],"build_concurrency":null,"id":"742f8b958f2a481284f94f290a1a4101","labels":{"region":"default"},"name":"gamma","public_ip":"203.0.113.10","public_key":"OqR192mBxaqfnNRxA7ndQpc+NsL8S2Cr8IJr7u6puF0=","runtime":{"architecture":"x86_64","daemon_version":"0.4.0-beta.5","device_enforcement":null,"docker_version":"29.1.3","hostname":"9dd9a3bbe264","kernel_version":"6.8.0-151-generic","leaving":false,"management_identity":null,"memory_total_bytes":67421605888,"os_pretty_name":"Ubuntu 24.04.5 LTS","pool_committable_bytes":null,"running_builds":0,"store_filesystem":"ext4","store_syncs_commits":true},"subnet":"10.210.2.0/24"}},"warnings":["Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive."]}
```

### server add: found a second, separate Cluster (rich ingress progress) (TTY)

```console
$ ployz server add --standalone --no-install root@192.168.128.5 --name solo --cluster-name solo --ployz-config /tmp/ployz-cap-home/solo.yaml
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Switched context to default.
Initialised Server solo.
Waiting for the Server to be ready…
Approved this computer's device kdfgj4rbbq on solo.
# exit 0
```

### server add: unreachable destination

```console
$ ployz server add --standalone --no-install root@10.255.255.1 --ssh-timeout 3
# exit 1
```

stderr:
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
error: Ployz couldn't reach your Server's daemon.
  cause: SSH connection to root@10.255.255.1 timed out after 3 seconds; a slow or distant Server may need --ssh-timeout 60
```

### server add: without --standalone (needs Cloud login)

```console
$ ployz server add root@192.168.128.4
# exit 1
```

stderr:
```
error: Ployz can't ask for the enrollment token, as there's no terminal to ask in. Pass it with --token-stdin, --token-file or PLOYZ_ENROLL_TOKEN.
next: ployz login
```

### server ls

```console
$ ployz server ls
# exit 0
```

stdout:
```
SERVER	REGION	POOL	MEMBERSHIP	STORAGE	DISK	PUBLIC IP	SUBNET	DAEMON	OS
alpha	default	-	up	Docker only, as of 1m ago	1.0 ms, as of 1m ago	203.0.113.10	10.210.0.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only, as of 22s ago	2.7 ms, as of 22s ago	203.0.113.10	10.210.1.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
gamma	default	-	up	Docker only, as of 12s ago	0.8 ms, as of 12s ago	203.0.113.10	10.210.2.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
```

### server ls --json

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
          "memory_available_bytes": 51628429312,
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "pool_committable_bytes": 377957122048,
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
            "observed_at_unix_seconds": 1796197166,
            "write_micros": 2702
          },
          "docker_version": "29.1.3",
          "hostname": "07fa87c44dbf",
          "kernel_version": "6.8.0-151-generic",
          "leaving": false,
          "management_identity": "7fb3bcc91fb4d64b302620b8df183051a03b6570739fe66b3f247f51e399474c",
          "memory_available_bytes": 54524874752,
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "pool_committable_bytes": 342523641856,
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
        "median_ns": 322819,
        "population_stddev_ns": 0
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
          "memory_available_bytes": 52033511424,
          "memory_total_bytes": 67421605888,
          "os_pretty_name": "Ubuntu 24.04.5 LTS",
          "pool_committable_bytes": 342523641856,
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
      "membership": "up",
      "membership_evidence": {
        "kind": "up"
      },
      "path": {
        "large_packets": "carried",
        "mtu": 1420
      },
      "rtt": {
        "median_ns": 286061,
        "population_stddev_ns": 0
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

### server show

```console
$ ployz server show alpha
# exit 0
```

stdout:
```
server = alpha
id = 1703d190e9484706859888437e9e39f0
phase = participating
os = Ubuntu 24.04.5 LTS x86_64
kernel = 6.8.0-151-generic
hostname = 9d5927147c30
daemon = 0.4.0-beta.5
docker = 29.1.3
public ip = 203.0.113.10
subnet = 10.210.0.0/24
accepts = services, builds, ingress
labels = region=default
endpoints = 192.168.128.2:51820, 203.0.113.10:51820
storage = Docker only
store = ext4
cpu = 24 CPUs, load 17.23
memory = 51 GB available of 67.4 GB
docker disk = 442.1 GB free of 2 TB
containers = 2
peer = beta 0.3 ms
peer = gamma 0.2 ms
management = device-axi2gf6gzo
kept volumes = none
```

### server show --json

```console
$ ployz server show alpha --json
# exit 0
```

stdout:
```
{
  "kept_volumes": [],
  "server": {
    "advertised_endpoints": [
      "192.168.128.2:51820",
      "203.0.113.10:51820"
    ],
    "devices": [
      "58db7a4eb461e085617853aa460e51c7e3292c6f4207d8fe615b233713393936"
    ],
    "founding": {
      "kind": "standalone"
    },
    "id": "1703d190e9484706859888437e9e39f0",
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
        "capabilities": [
          "ployz.authority.key-prior.v1",
          "ployz.authority.parent-versions.v1",
          "ployz.authority.scoped-keys.v1",
          "ployz.build.free.v1",
          "ployz.build.grant.holder.v1",
          "ployz.build.grant.inspect.v1",
          "ployz.build.grant.mint.v1",
          "ployz.build.grant.rule.v1",
          "ployz.build.sealed.v1",
          "ployz.build.v1",
          "ployz.certificates.policy.v1",
          "ployz.certificates.publish.v1",
          "ployz.cluster.doors.v1",
          "ployz.cluster.name.read.v1",
          "ployz.cluster.name.v1",
          "ployz.container.deploy-registry-rule.v1",
          "ployz.container.deploy-rule.v1",
          "ployz.container.ensure-pinned.v1",
          "ployz.container.ensure.v1",
          "ployz.container.exec.v1",
          "ployz.container.free-receipt.v1",
          "ployz.container.inspect.v1",
          "ployz.container.limits.update.v1",
          "ployz.container.list.v1",
          "ployz.container.placement.update.v1",
          "ployz.container.preview-rule.v1",
          "ployz.container.replaces.v1",
          "ployz.container.signed-version.proposal.v1",
          "ployz.container.signed-version.v1",
          "ployz.env.sealed.v1",
          "ployz.image.ingest.ensure.v1",
          "ployz.image.list.v1",
          "ployz.image.prune.v1",
          "ployz.image.pull-free.v1",
          "ployz.image.pull-from-machine.sent.v1",
          "ployz.image.pull-from-machine.v1",
          "ployz.image.pull.v1",
          "ployz.ingress.doors.v1",
          "ployz.ingress.tunnel.v1",
          "ployz.logs.tail.v1",
          "ployz.machine.bridge-address-parts.v1",
          "ployz.machine.enroll-for-recovery.v1",
          "ployz.machine.enroll.v1",
          "ployz.machine.forget-versions.v1",
          "ployz.machine.forget.v1",
          "ployz.machine.inspect.v1",
          "ployz.machine.join-trust.v1",
          "ployz.machine.join.approve.v1",
          "ployz.machine.join.confirm.v1",
          "ployz.machine.join.device-approval.v1",
          "ployz.machine.join.peers.v1",
          "ployz.machine.join.pending.v1",
          "ployz.machine.key-step.v1",
          "ployz.machine.leave.v1",
          "ployz.machine.list.v1",
          "ployz.machine.register.v1",
          "ployz.machine.set-device.v1",
          "ployz.machine.set-key.v1",
          "ployz.machine.set-management-client.v1",
          "ployz.machine.set-push-target.v1",
          "ployz.machine.storage-observation.v1",
          "ployz.machine.update.v1",
          "ployz.machine.upgrade.exact.v1",
          "ployz.machine.upgrade.request.v1",
          "ployz.management.scope.v1",
          "ployz.metrics.live.v1",
          "ployz.network.select-endpoint.v1",
          "ployz.placement.rows.v1",
          "ployz.preview.close.v1",
          "ployz.preview.home.v1",
          "ployz.preview.list.v1",
          "ployz.private-access.approval.v1",
          "ployz.private-access.v1",
          "ployz.rpc.describe-contract.v1",
          "ployz.rule.passkey.v1",
          "ployz.runtime.changes.v1",
          "ployz.sealing.generate.v1",
          "ployz.sealing.install.v1",
          "ployz.sealing.recover.v1",
          "ployz.sealing.share.v1",
          "ployz.sealing.wrap.v1",
          "ployz.serving.routed-addresses.v1",
          "ployz.serving.routes.batch.v1",
          "ployz.serving.routes.v1",
          "ployz.storage.inspect.v1",
          "ployz.storage.prepare.v1",
          "ployz.volume.copy.floor.v1",
          "ployz.volume.copy.inspect.v1",
          "ployz.volume.copy.set.v1",
          "ployz.volume.cut.running.v1",
          "ployz.volume.keep-written.v1",
          "ployz.volume.kept.list.v1",
          "ployz.volume.kept.remove.v1",
          "ployz.volume.list.v1",
          "ployz.volume.origin.v1",
          "ployz.volume.remove.v1",
          "ployz.volume.seed-copy.v1",
          "ployz.volume.seed.v1",
          "ployz.volume.size.set.v1",
          "ployz.volume.size.shrink.v1",
          "ployz.volume.start.image.v1",
          "ployz.volume.start.v1",
          "ployz.volume.trash-empty.v1",
          "ployz.volume.trash-restore.v1",
          "ployz.volume.trash.approval.v1",
          "ployz.volume.trash.v1"
        ],
        "daemon_version": "0.4.0-beta.5",
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "9d5927147c30",
        "kernel_version": "6.8.0-151-generic",
        "leaving": false,
        "management_identity": null,
        "memory_total_bytes": 67421605888,
        "os_pretty_name": "Ubuntu 24.04.5 LTS",
        "pool_committable_bytes": null,
        "running_builds": 0,
        "store_filesystem": "ext4",
        "store_syncs_commits": true
      },
      "subnet": "10.210.0.0/24"
    },
    "management_clients": [
      "device-axi2gf6gzo"
    ],
    "passkeys": [],
    "phase": "participating",
    "public_key": "06cuMS0CCBbnSfzpXMuAXP/dXLCuvYQUS+wn/kJ0KUI=",
    "removed_grants": [],
    "removed_keys": [],
    "rtts": [
      {
        "address": "[fdcc:3592:c99a:ef88:d7fb:3632:53ec:f84b]:7570",
        "machine": {
          "id": "948c356514904d9586900376f48a4bda",
          "name": "beta"
        },
        "path": {
          "large_packets": "carried",
          "mtu": 1420
        },
        "peer_id": "565bdc3e-36f1-4eea-b84b-a184eeedfeac",
        "statistics": {
          "median_ns": 322819,
          "population_stddev_ns": 0
        },
        "wireguard": {
          "state": "up"
        }
      },
      {
        "address": "[fdcc:3aa4:75f7:6981:c5aa:9f9c:d471:3b9]:7570",
        "machine": {
          "id": "742f8b958f2a481284f94f290a1a4101",
          "name": "gamma"
        },
        "path": {
          "large_packets": "carried",
          "mtu": 1420
        },
        "peer_id": "b300c136-09d9-4121-882c-aef15e4a470b",
        "statistics": {
          "median_ns": 286061,
          "population_stddev_ns": 0
        },
        "wireguard": {
          "state": "up"
        }
      }
    ],
    "sealing": {
      "kind": "held",
      "public_key": "0T79SEmFKMrQY6WMYYf1i7dDBBglR1Empntbtc2+WnI="
    },
    "storage": {
      "state": "stateless"
    },
    "store_version": {
      "0e9243c7a9a5494a986cead52628eca6": 14,
      "565bdc3e36f14eeab84ba184eeedfeac": 4,
      "b300c13609d94121882caef15e4a470b": 4
    },
    "telemetry": {
      "bridge": {
        "bridge_attached_endpoints": 1,
        "bridge_free_addresses": {
          "free": 63,
          "open": 125,
          "preview": 32,
          "signed_data": 32
        },
        "bridge_free_endpoints": 252,
        "bridge_usable_endpoints": 253
      },
      "host": {
        "cpu_count": 24,
        "docker_root_free_bytes": 442070319104,
        "docker_root_total_bytes": 1975103225856,
        "load_average_milli": 17230,
        "managed_containers": 2,
        "memory_available_bytes": 50944258048,
        "memory_total_bytes": 67421605888,
        "observed_at_unix_seconds": 1796197189
      },
      "scope": "full"
    }
  },
  "upgrade": null
}
```

### server logs -n 5

```console
$ ployz server logs -n 5
# exit 0
```

stdout:
```
2026-12-02T07:39:50+00:00 alpha ployz | ployz testkit journal entry
2026-12-02T07:39:50+00:00 beta ployz | ployz testkit journal entry
2026-12-02T07:39:50+00:00 gamma ployz | ployz testkit journal entry
```

### server logs --json

```console
$ ployz server logs -n 5 --json | head -5
```

stdout (first lines):
```
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"alpha","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-02T07:39:50+00:00","ts":"2026-12-02T07:39:50.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"beta","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-02T07:39:50+00:00","ts":"2026-12-02T07:39:50.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"gamma","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-02T07:39:50+00:00","ts":"2026-12-02T07:39:50.000000000Z"}
```

### server clean (list orphan Namespaces)

```console
$ ployz server clean
# exit 0
```

stdout:
```
NAMESPACE	SERVICES	VOLUMES
```

stderr:
```
Every Namespace on the Servers that answered is in a Project.
```

### server clean --json

```console
$ ployz server clean --json
# exit 0
```

stdout:
```
{
  "failures": [],
  "namespaces": [],
  "next": null,
  "omitted": []
}
```

### server build-cache-clear

```console
$ ployz server build-cache-clear
# exit 0
```

stdout:
```
Cleared this host user's Ployz build cache.
```

### server build-cache-clear --json

```console
$ ployz server build-cache-clear --json
# exit 0
```

stdout:
```
{
  "build_cache": {
    "cleared": true
  }
}
```

### server set (labels)

```console
$ ployz server set gamma --label-add zone=b
# exit 0
```

stdout:
```
Updated Server gamma.
```

### server set --json

```console
$ ployz server set gamma --label-rm zone --json
# exit 0
```

stdout:
```
{
  "endpoint": null,
  "next": null,
  "notes": [
    "Updated Server gamma."
  ],
  "public_ip_pinned": false,
  "server": {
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
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "9dd9a3bbe264",
        "kernel_version": "6.8.0-151-generic",
        "leaving": false,
        "management_identity": null,
        "memory_total_bytes": 67421605888,
        "os_pretty_name": "Ubuntu 24.04.5 LTS",
        "pool_committable_bytes": null,
        "running_builds": 0,
        "store_filesystem": "ext4",
        "store_syncs_commits": true
      },
      "subnet": "10.210.2.0/24"
    }
  }
}
```

### server set (no change flags)

```console
$ ployz server set gamma
# exit 2
```

stderr:
```
error: at least one setting flag is required
```

### server upgrade to an older release, without --allow-downgrade

```console
$ ployz server upgrade 0.2.3 gamma
# exit 4
```

stderr:
```
error: Upgrading to 0.2.3 would downgrade Server gamma from 0.4.0-beta.5, which needs your yes, and there's no terminal to ask in. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded.
retry: ployz server upgrade 0.2.3 gamma --allow-downgrade
```

### server upgrade to an older release --json, without --allow-downgrade

```console
$ ployz server upgrade 0.2.3 gamma --json
# exit 4
```

stdout:
```
{"error":{"cause":[],"code":"confirmation_required","details":{"downgrade":[{"server":"742f8b958f2a481284f94f290a1a4101","version":"0.4.0-beta.5"}],"retry":"ployz --json server upgrade 0.2.3 gamma --allow-downgrade","target":"0.2.3"},"message":"Upgrading to 0.2.3 would downgrade Server gamma from 0.4.0-beta.5, which needs your yes, and nothing prompts under --json. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded."}}
```

### server forget (standalone)

```console
$ ployz server forget
# exit 1
```

stderr:
```
error: Not signed in to Cloud.
next: ployz login
```

### server drain (live) (TTY)

```console
$ ployz server drain beta
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
Server beta no longer accepts Services.
Still on beta: ployz-system/ingress, ployz-system/ingress-holder
Turning the services role back on does not move anything back.
# exit 0
```

### server drain --json (rerun)

```console
$ ployz server drain beta --json
# exit 0
```

stdout:
```
{
  "complete": true,
  "note": "Turning the services role back on does not move anything back.",
  "notes": [
    "Server beta already accepts no Services."
  ],
  "remaining": {
    "kind": "observed",
    "services": [
      "ployz-system/ingress",
      "ployz-system/ingress-holder"
    ],
    "unchosen": []
  },
  "server": {
    "accepts_builds": true,
    "accepts_ingress": true,
    "accepts_services": false,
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
      "memory_available_bytes": 57170964480,
      "memory_total_bytes": 67421605888,
      "os_pretty_name": "Ubuntu 24.04.5 LTS",
      "pool_committable_bytes": 371514671104,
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
  "services": [],
  "services_role": "already_off",
  "stopped": null
}
```

### server set --accepts-services=true

```console
$ ployz server set beta --accepts-services=true
# exit 0
```

stdout:
```
Updated Server beta.
```

### server rm --yes

```console
$ ployz server rm gamma --yes
# exit 0
```

stdout:
```
Removed Server gamma.
```

stderr:
```
! Server gamma is running Services: shop-production/web.
! Replicated Services may now be under-replicated: shop-production/web. Their replicas were not moved.
```

### server rm --json (unknown now)

```console
$ ployz server rm gamma --yes --json
# exit 0
```

stdout:
```
{
  "cloud_kept": null,
  "cloud_released": null,
  "data_loss": [],
  "next": null,
  "no_copies": [],
  "notes": [
    "Removed Server gamma."
  ],
  "server": {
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
          "observed_at_unix_seconds": 1796197604,
          "write_micros": 468
        },
        "docker_version": "29.1.3",
        "hostname": "9dd9a3bbe264",
        "kernel_version": "6.8.0-151-generic",
        "leaving": false,
        "management_identity": "b060af7ec589b8d14b3185ab1eb645d6b31421077b610520d11e6270042ba7d2",
        "memory_available_bytes": 57311227904,
        "memory_total_bytes": 67421605888,
        "os_pretty_name": "Ubuntu 24.04.5 LTS",
        "pool_committable_bytes": 371514671104,
        "running_builds": 0,
        "storage": {
          "observed_at_unix_seconds": 1796197604,
          "storage": {
            "state": "stateless"
          }
        },
        "store_filesystem": "ext4",
        "store_syncs_commits": true
      },
      "subnet": "10.210.2.0/24"
    }
  },
  "still_running": false,
  "under_replicated": [
    "shop-production/web"
  ],
  "warnings": [
    "Server gamma is running Services: shop-production/web.",
    "Replicated Services may now be under-replicated: shop-production/web. Their replicas were not moved."
  ]
}
```

### server ls after rm

```console
$ ployz server ls
# exit 0
```

stdout:
```
SERVER	REGION	POOL	MEMBERSHIP	STORAGE	DISK	PUBLIC IP	SUBNET	DAEMON	OS
alpha	default	-	up	Docker only, as of 8m ago	1.0 ms, as of 8m ago	203.0.113.10	10.210.0.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only, as of 7m ago	0.8 ms, as of 1m ago	203.0.113.10	10.210.1.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
gamma	default	-	up	Docker only, as of 4s ago	0.5 ms, as of 4s ago	203.0.113.10	10.210.2.0/24	0.4.0-beta.5	Ubuntu 24.04.5 LTS x86_64
```

