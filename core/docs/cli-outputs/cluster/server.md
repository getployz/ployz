### server add: found a Cluster (pipe)

```console
$ ployz server add --standalone --no-install root@192.168.176.2 --name alpha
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
Waiting for the Server to be ready…
Approved this computer's device gp7j5dcpfj on alpha.
```

### server add: join a second Server (TTY)

```console
$ ployz server add --standalone --no-install root@192.168.176.3 --name beta
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Approving Server beta on 10.210.1.0/24 with endpoints 192.168.176.3:51820, 203.0.113.10:51820 (join code 7grqrwwukcophovoejtt). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed.
Added Server beta.
Catching up with your other Servers…
Starting Globals on beta  0/0
Starting Globals on beta  0/0
Starting Globals on beta  0/1                                                   · ingress on beta  pending

Starting Globals on beta  0/1                                                   ⠙ ingress on beta  creating  0.0s

Starting Globals on beta  0/1                                                   ⠹ ingress on beta  creating  0.1s

Starting Globals on beta  0/1                                                   ⠸ ingress on beta  creating  0.2s

Starting Globals on beta  0/1                                                   ⠼ ingress on beta  creating  0.3s

Starting Globals on beta  0/1                                                   ⠴ ingress on beta  creating  0.4s

Starting Globals on beta  0/1                                                   ⠦ ingress on beta  creating  0.5s

Starting Globals on beta  0/1                                                   ⠧ ingress on beta  creating  0.6s

Starting Globals on beta  0/1                                                   ⠇ ingress on beta  creating  0.7s

Starting Globals on beta  0/1                                                   ⠏ ingress on beta  creating  0.8s

Starting Globals on beta  1/1                                                   ✔ ingress on beta  running  0.8s

Starting Globals on beta
✔ ingress on beta  running  0.8s
───────────────────────────
1 running · across 1 server
Server beta is ready.
# exit 0
```

### server add: join a third Server (--json)

```console
$ ployz server add --standalone --no-install root@192.168.176.4 --name gamma --json
# exit 0
```

stdout:
```
{"at":"2026-12-09T17:13:40Z","event":"note","message":"Approving Server gamma on 10.210.2.0/24 with endpoints 192.168.176.4:51820, 203.0.113.10:51820 (join code zjpwgnrd52xjtq6z23rb). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed."}
{"at":"2026-12-09T17:13:42Z","event":"note","message":"Added Server gamma."}
{"at":"2026-12-09T17:13:42Z","event":"note","message":"Catching up with your other Servers…"}
{"at":"2026-12-09T17:13:43Z","event":"note","message":"Starting Globals on gamma"}
{"at":"2026-12-09T17:13:43Z","event":"note","message":"  ingress on gamma: pending"}
{"at":"2026-12-09T17:13:43Z","event":"service","phase":"pending","server":"gamma","service":"ingress"}
{"at":"2026-12-09T17:13:43Z","event":"note","message":"  ingress on gamma: creating"}
{"at":"2026-12-09T17:13:43Z","event":"service","phase":"creating","server":"gamma","service":"ingress"}
{"at":"2026-12-09T17:13:44Z","event":"note","message":"  ingress on gamma: running"}
{"at":"2026-12-09T17:13:44Z","event":"service","phase":"running","server":"gamma","service":"ingress"}
{"at":"2026-12-09T17:13:44Z","event":"note","message":"1 running · across 1 server"}
{"at":"2026-12-09T17:13:44Z","event":"note","message":"Server gamma is ready."}
{"server":{"machine":{"accepts_builds":true,"accepts_ingress":true,"accepts_services":true,"advertised_endpoints":["192.168.176.4:51820","203.0.113.10:51820"],"build_concurrency":null,"id":"4a7ee27bc2314a228ba3dc6a7c3742e1","labels":{"region":"default"},"name":"gamma","public_ip":"203.0.113.10","public_key":"5jHejOD32Uog0Hu4hJ2AFwDOaCkb59zD1M3fVBX2Jhc=","runtime":{"architecture":"x86_64","daemon_version":"0.4.2-beta.1","device_enforcement":null,"docker_version":"29.1.3","hostname":"9fce2aa4a5d2","kernel_version":"6.8.0-151-generic","leaving":false,"management_identity":null,"memory_total_bytes":67421605888,"os_pretty_name":"Ubuntu 24.04.5 LTS","store_filesystem":"ext4","store_syncs_commits":true},"subnet":"10.210.2.0/24"}},"warnings":["Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive."]}
```

### server add: found a second, separate Cluster (rich ingress progress) (TTY)

```console
$ ployz server add --standalone --no-install root@192.168.176.5 --name solo --cluster-name solo --ployz-config /tmp/ployz-cap-home/solo.yaml
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Switched context to default.
Initialised Server solo.
Waiting for the Server to be ready…
Approved this computer's device nlvzrdp4sj on solo.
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
$ ployz server add root@192.168.176.4
# exit 2
```

stderr:
```
error: Ployz can't ask for the enrollment token, as there's no terminal to ask in, and this context's Cluster runs without Cloud. Add --standalone to join it.
retry: ployz server add root@192.168.176.4 --standalone
```

### server ls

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
      "rtt": null,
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
      "rtt": null,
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

### server show

```console
$ ployz server show alpha
# exit 0
```

stdout:
```
server = alpha
id = 5c24d23080464796ae26a20a87ea1dc3
phase = participating
os = Ubuntu 24.04.5 LTS x86_64
kernel = 6.8.0-151-generic
hostname = 245bea787dfb
daemon = 0.4.2-beta.1
docker = 29.1.3
public ip = 203.0.113.10
subnet = 10.210.0.0/24
accepts = services, builds, ingress
labels = region=default
endpoints = 192.168.176.2:51820, 203.0.113.10:51820
storage = Docker only
store = ext4
cpu = 24 CPUs, load 14.78
memory = 31.1 GB available of 67.4 GB
docker disk = 81.2 GB free of 2 TB
containers = 2
peer = gamma 0.0 ms
peer = beta 0.0 ms
management = device-gp7j5dcpfj
kept volumes = none
```

stderr:
```
! Builds may lose their cache: its disk is under the space they keep free.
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
      "192.168.176.2:51820",
      "203.0.113.10:51820"
    ],
    "devices": [
      "225ffe481f2ec7717f972389f52e646798a60614a82bfe6b068f3989c9fd5d72"
    ],
    "founding": {
      "kind": "standalone"
    },
    "id": "5c24d23080464796ae26a20a87ea1dc3",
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
        "capabilities": [
          "ployz.authority.admitted-versions.v1",
          "ployz.authority.key-prior.v1",
          "ployz.authority.parent-versions.v1",
          "ployz.authority.scoped-keys.v1",
          "ployz.backup.bucket.v1",
          "ployz.backup.key-copy.read.v1",
          "ployz.backup.key-copy.v1",
          "ployz.backup.list.v1",
          "ployz.backup.now.v1",
          "ployz.backup.record.read.v1",
          "ployz.baton.hand.v1",
          "ployz.baton.status.v1",
          "ployz.build.grant.holder.v1",
          "ployz.build.grant.inspect.v1",
          "ployz.build.grant.mint.v1",
          "ployz.build.grant.rule.v1",
          "ployz.build.sealed.v1",
          "ployz.build.source.v1",
          "ployz.build.v1",
          "ployz.certificates.policy.v1",
          "ployz.certificates.publish.v1",
          "ployz.cluster.doors.v1",
          "ployz.cluster.name.read.v1",
          "ployz.cluster.name.v1",
          "ployz.container.check.v1",
          "ployz.container.deploy-registry-rule.v1",
          "ployz.container.deploy-rule.v1",
          "ployz.container.ensure-pinned.v1",
          "ployz.container.ensure.v1",
          "ployz.container.exec.v1",
          "ployz.container.inspect.v1",
          "ployz.container.limits.update.v1",
          "ployz.container.list.v1",
          "ployz.container.placement.update.v1",
          "ployz.container.preview-rule.v1",
          "ployz.container.replaces.v1",
          "ployz.container.restore-handoff.v1",
          "ployz.container.retired-fence.v1",
          "ployz.container.selected-commit.v1",
          "ployz.container.signed-version.proposal.v1",
          "ployz.container.signed-version.v1",
          "ployz.env.sealed.v1",
          "ployz.image.ingest.ensure.v1",
          "ployz.image.list.v1",
          "ployz.image.prune.v1",
          "ployz.image.pull-from-machine.sent.v1",
          "ployz.image.pull-from-machine.v1",
          "ployz.image.pull.v1",
          "ployz.ingress.doors.v1",
          "ployz.ingress.login.v1",
          "ployz.ingress.tunnel.v1",
          "ployz.logs.tail.v1",
          "ployz.machine.end-session.v1",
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
          "ployz.sealing.passkey-recover.v1",
          "ployz.sealing.passkey-wrap.v1",
          "ployz.sealing.recover.v1",
          "ployz.sealing.share.v1",
          "ployz.sealing.wrap.v1",
          "ployz.serving.routed-addresses.v1",
          "ployz.serving.routed.v1",
          "ployz.serving.routes.live.v1",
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
          "ployz.volume.mirror.v1",
          "ployz.volume.origin.v1",
          "ployz.volume.remove-exact.v1",
          "ployz.volume.remove.v1",
          "ployz.volume.seed-copy.v1",
          "ployz.volume.seed.v1",
          "ployz.volume.size.set.v1",
          "ployz.volume.size.shrink.v1",
          "ployz.volume.snapshot.list.v1",
          "ployz.volume.snapshot.v1",
          "ployz.volume.start.image.v1",
          "ployz.volume.start.v1",
          "ployz.volume.trash-empty.v1",
          "ployz.volume.trash-restore.v1",
          "ployz.volume.trash.approval.v1",
          "ployz.volume.trash.v1"
        ],
        "daemon_version": "0.4.2-beta.1",
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "245bea787dfb",
        "kernel_version": "6.8.0-151-generic",
        "leaving": false,
        "management_identity": null,
        "memory_total_bytes": 67421605888,
        "os_pretty_name": "Ubuntu 24.04.5 LTS",
        "store_filesystem": "ext4",
        "store_syncs_commits": true
      },
      "subnet": "10.210.0.0/24"
    },
    "management_clients": [
      "device-gp7j5dcpfj"
    ],
    "passkeys": [],
    "phase": "participating",
    "public_key": "VgSvVW2uz1gUUeYYx0ofQPZo2H/mRsQJUudDjbLZKgQ=",
    "removed_grants": [],
    "removed_keys": [],
    "rtts": [
      {
        "address": "[fdcc:e631:de8c:e0f7:d94a:20d0:7bb8:849d]:7570",
        "machine": {
          "id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
          "name": "gamma"
        },
        "peer_id": "5f56b743-b4e0-4394-ade6-44266d86b0c6",
        "statistics": {
          "median_ns": 0,
          "population_stddev_ns": 0
        },
        "wireguard": {
          "state": "up"
        }
      },
      {
        "address": "[fdcc:5807:c40d:3fa3:18c9:edd3:1ee6:a825]:7570",
        "machine": {
          "id": "33295477ffc144f7a12803048a4cdca1",
          "name": "beta"
        },
        "peer_id": "ef3b98e6-b5a6-4a19-8ada-aff74cab6b52",
        "statistics": {
          "median_ns": 0,
          "population_stddev_ns": 0
        },
        "wireguard": {
          "state": "up"
        }
      }
    ],
    "sealing": {
      "kind": "held",
      "public_key": "bK6x3tk2zAjCjxvulaKNgegjccxAs+K2AuqBXOcyLgk="
    },
    "storage": {
      "state": "stateless"
    },
    "store_version": {
      "5f56b743b4e04394ade644266d86b0c6": 3,
      "cc4550b187394f52a1f02d4f8ed900b1": 9,
      "ef3b98e6b5a64a198adaaff74cab6b52": 3
    },
    "telemetry": {
      "bridge": {
        "bridge_attached_endpoints": 1,
        "bridge_free_endpoints": 252,
        "bridge_usable_endpoints": 253
      },
      "host": {
        "build_cache_floor_bytes": 395020645160,
        "cpu_count": 24,
        "docker_root_free_bytes": 81152012288,
        "docker_root_total_bytes": 1975103225856,
        "load_average_milli": 14780,
        "managed_containers": 2,
        "memory_available_bytes": 30919131136,
        "memory_total_bytes": 67421605888,
        "observed_at_unix_seconds": 1796836432
      },
      "scope": "full"
    }
  },
  "upgrade": null,
  "warnings": [
    "Builds may lose their cache: its disk is under the space they keep free."
  ]
}
```

### server logs -n 5

```console
$ ployz server logs -n 5
# exit 0
```

stdout:
```
2026-12-09T17:13:52+00:00 alpha ployz | ployz testkit journal entry
2026-12-09T17:13:52+00:00 beta ployz | ployz testkit journal entry
2026-12-09T17:13:52+00:00 gamma ployz | ployz testkit journal entry
```

### server logs --json

```console
$ ployz server logs -n 5 --json | head -5
```

stdout (first lines):
```
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"alpha","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-09T17:13:53+00:00","ts":"2026-12-09T17:13:53.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"beta","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-09T17:13:53+00:00","ts":"2026-12-09T17:13:53.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"gamma","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-09T17:13:53+00:00","ts":"2026-12-09T17:13:53.000000000Z"}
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
        "192.168.176.4:51820",
        "203.0.113.10:51820"
      ],
      "build_concurrency": null,
      "id": "4a7ee27bc2314a228ba3dc6a7c3742e1",
      "join_approval": {
        "body": "{\"admitting_machines\":[\"5c24d23080464796ae26a20a87ea1dc3\"],\"bootstrap\":[{\"advertised_endpoints\":[\"192.168.176.2:51820\",\"203.0.113.10:51820\"],\"id\":\"5c24d23080464796ae26a20a87ea1dc3\",\"name\":\"alpha\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[86,4,175,85,109,174,207,88,20,81,230,24,199,74,31,64,246,104,216,127,230,70,196,9,82,231,67,141,178,217,42,4],\"subnet\":\"10.210.0.0/24\"},{\"advertised_endpoints\":[\"192.168.176.3:51820\",\"203.0.113.10:51820\"],\"id\":\"33295477ffc144f7a12803048a4cdca1\",\"name\":\"beta\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[88,7,196,13,63,163,24,201,237,211,30,230,168,37,24,72,106,237,8,100,118,58,126,68,105,75,206,181,85,61,120,100],\"subnet\":\"10.210.1.0/24\"}],\"cluster\":\"bK6x3tk2zAjCjxvulaKNgegjccxAs+K2AuqBXOcyLgk=\",\"devices\":[\"225ffe481f2ec7717f972389f52e646798a60614a82bfe6b068f3989c9fd5d72\"],\"expires_at\":1796837320716,\"issued_at\":1796836420716,\"machine\":{\"advertised_endpoints\":[\"192.168.176.4:51820\",\"203.0.113.10:51820\"],\"id\":\"4a7ee27bc2314a228ba3dc6a7c3742e1\",\"name\":\"gamma\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[230,49,222,140,224,247,217,74,32,208,123,184,132,157,128,23,0,206,104,41,27,231,220,195,212,205,223,84,21,246,38,23],\"subnet\":\"10.210.2.0/24\"},\"network\":\"10.210.0.0/16\",\"sealing_recipient\":[230,49,222,140,224,247,217,74,32,208,123,184,132,157,128,23,0,206,104,41,27,231,220,195,212,205,223,84,21,246,38,23],\"signer\":\"225ffe481f2ec7717f972389f52e646798a60614a82bfe6b068f3989c9fd5d72\"}",
        "signatures": [
          {
            "key": "225ffe481f2ec7717f972389f52e646798a60614a82bfe6b068f3989c9fd5d72",
            "signature": "daf8b5580c315cdd0812ce3e958983d263659d3d7c6de2b07d1cb3f1b2f298c0299dbc20044165d9c788ab9136a0e290265013746310f075f3757488a3a3d609"
          }
        ]
      },
      "labels": {
        "region": "default"
      },
      "name": "gamma",
      "public_ip": "203.0.113.10",
      "public_key": "5jHejOD32Uog0Hu4hJ2AFwDOaCkb59zD1M3fVBX2Jhc=",
      "runtime": {
        "architecture": "x86_64",
        "daemon_version": "0.4.2-beta.1",
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "9fce2aa4a5d2",
        "kernel_version": "6.8.0-151-generic",
        "leaving": false,
        "management_identity": null,
        "memory_total_bytes": 67421605888,
        "os_pretty_name": "Ubuntu 24.04.5 LTS",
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
error: Upgrading to 0.2.3 would downgrade Server gamma from 0.4.2-beta.1, which needs your yes, and there's no terminal to ask in. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded.
retry: ployz server upgrade 0.2.3 gamma --allow-downgrade
```

### server upgrade to an older release --json, without --allow-downgrade

```console
$ ployz server upgrade 0.2.3 gamma --json
# exit 4
```

stdout:
```
{"error":{"cause":[],"code":"confirmation_required","details":{"downgrade":[{"server":"4a7ee27bc2314a228ba3dc6a7c3742e1","version":"0.4.2-beta.1"}],"retry":"ployz --json server upgrade 0.2.3 gamma --allow-downgrade","target":"0.2.3"},"message":"Upgrading to 0.2.3 would downgrade Server gamma from 0.4.2-beta.1, which needs your yes, and nothing prompts under --json. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded."}}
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
shop-production/api  stays on beta (its Volume is on beta)
Still on beta: ployz-system/ingress, ployz-system/ingress-holder, shop-production/api
Turning the services role back on does not move anything back.
error: shop-production/api stays on beta.
# exit 3
```

### server drain --json (rerun)

```console
$ ployz server drain beta --json
# exit 3
```

stdout:
```
{
  "complete": false,
  "note": "Turning the services role back on does not move anything back.",
  "notes": [
    "Server beta already accepts no Services.",
    "shop-production/api  stays on beta (its Volume is on beta)"
  ],
  "remaining": {
    "kind": "observed",
    "services": [
      "ployz-system/ingress",
      "ployz-system/ingress-holder",
      "shop-production/api"
    ],
    "unchosen": []
  },
  "server": {
    "accepts_builds": true,
    "accepts_ingress": true,
    "accepts_services": false,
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
  "services": [
    {
      "reason": {
        "kind": "volume",
        "server": {
          "id": "33295477ffc144f7a12803048a4cdca1",
          "name": "beta"
        }
      },
      "result": "stays",
      "service": "shop-production/api"
    }
  ],
  "services_role": "already_off",
  "stopped": null
}
```

stderr:
```
error: shop-production/api stays on beta.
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
          "observed_at_unix_seconds": 1796836859,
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
  "under_replicated": []
}
```

### server ls after rm

```console
$ ployz server ls
# exit 0
```

stdout:
```
SERVER	REGION	POOL	MEMBERSHIP	STORAGE	PUBLIC IP	SUBNET	DAEMON	OS
alpha	default	-	up	Docker only	203.0.113.10	10.210.0.0/24	0.4.2-beta.1	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only	203.0.113.10	10.210.1.0/24	0.4.2-beta.1	Ubuntu 24.04.5 LTS x86_64
```

stderr:
```
! Server alpha's builds may lose their cache: its disk is under the space they keep free.
! Server beta's builds may lose their cache: its disk is under the space they keep free.
```

