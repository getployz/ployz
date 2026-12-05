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
Waiting for the Server to be ready…
Approved this computer's device 3eigsuec46 on alpha.
```

### server add: join a second Server (TTY)

```console
$ ployz server add --standalone --no-install root@192.168.128.3 --name beta
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Approving Server beta on 10.210.1.0/24 with endpoints 192.168.128.3:51820, 203.0.113.10:51820 (join code rsqobl7rghapmjo4bboq). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed.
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
$ ployz server add --standalone --no-install root@192.168.128.4 --name gamma --json
# exit 0
```

stdout:
```
{"at":"2026-12-05T05:47:33Z","event":"note","message":"Approving Server gamma on 10.210.2.0/24 with endpoints 192.168.128.4:51820, 203.0.113.10:51820 (join code j2ugjqd2rwasf55n7rqe). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed."}
{"at":"2026-12-05T05:47:35Z","event":"note","message":"Added Server gamma."}
{"at":"2026-12-05T05:47:35Z","event":"note","message":"Catching up with your other Servers…"}
{"at":"2026-12-05T05:47:37Z","event":"note","message":"Starting Globals on gamma"}
{"at":"2026-12-05T05:47:37Z","event":"note","message":"  ingress on gamma: pending"}
{"at":"2026-12-05T05:47:37Z","event":"service","phase":"pending","server":"gamma","service":"ingress"}
{"at":"2026-12-05T05:47:37Z","event":"note","message":"  ingress on gamma: creating"}
{"at":"2026-12-05T05:47:37Z","event":"service","phase":"creating","server":"gamma","service":"ingress"}
{"at":"2026-12-05T05:47:38Z","event":"note","message":"  ingress on gamma: running"}
{"at":"2026-12-05T05:47:38Z","event":"service","phase":"running","server":"gamma","service":"ingress"}
{"at":"2026-12-05T05:47:38Z","event":"note","message":"1 running · across 1 server"}
{"at":"2026-12-05T05:47:38Z","event":"note","message":"Server gamma is ready."}
{"server":{"machine":{"accepts_builds":true,"accepts_ingress":true,"accepts_services":true,"advertised_endpoints":["192.168.128.4:51820","203.0.113.10:51820"],"build_concurrency":null,"id":"d3dfcbbd27c84a789f589eb8d618dcd5","labels":{"region":"default"},"name":"gamma","public_ip":"203.0.113.10","public_key":"oVvxl4LyCsrvW1CUv6xj5SonhD0bXp1hd8L62lhbLEY=","runtime":{"architecture":"x86_64","daemon_version":"0.4.0-beta.6","device_enforcement":null,"docker_version":"29.1.3","hostname":"af260eb98334","kernel_version":"6.8.0-151-generic","leaving":false,"management_identity":null,"memory_total_bytes":67421605888,"os_pretty_name":"Ubuntu 24.04.5 LTS","store_filesystem":"ext4","store_syncs_commits":true},"subnet":"10.210.2.0/24"}},"warnings":["Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive."]}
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
Approved this computer's device j2dm7dxdbt on solo.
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
# exit 2
```

stderr:
```
error: Ployz can't ask for the enrollment token, as there's no terminal to ask in, and this context's Cluster runs without Cloud. Add --standalone to join it.
retry: ployz server add '<DESTINATION>' --standalone
```

### server ls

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
id = eca3f4f59dcb41b5957b35286a13566d
phase = participating
os = Ubuntu 24.04.5 LTS x86_64
kernel = 6.8.0-151-generic
hostname = b9b86169c71f
daemon = 0.4.0-beta.6
docker = 29.1.3
public ip = 203.0.113.10
subnet = 10.210.0.0/24
accepts = services, builds, ingress
labels = region=default
endpoints = 192.168.128.2:51820, 203.0.113.10:51820
storage = Docker only
store = ext4
cpu = 24 CPUs, load 17.92
memory = 54 GB available of 67.4 GB
docker disk = 120.7 GB free of 2 TB
containers = 2
peer = gamma 0.0 ms
peer = beta 0.0 ms
management = device-3eigsuec46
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
      "192.168.128.2:51820",
      "203.0.113.10:51820"
    ],
    "devices": [
      "0ed381b368f5da73221f6b0efa3b8a4d3f85a729150768c1e2192691f55f9de7"
    ],
    "founding": {
      "kind": "standalone"
    },
    "id": "eca3f4f59dcb41b5957b35286a13566d",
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
        "capabilities": [
          "ployz.authority.key-prior.v1",
          "ployz.authority.parent-versions.v1",
          "ployz.authority.scoped-keys.v1",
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
          "ployz.ingress.tunnel.v1",
          "ployz.logs.tail.v1",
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
          "ployz.volume.origin.v1",
          "ployz.volume.remove-exact.v1",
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
        "daemon_version": "0.4.0-beta.6",
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "b9b86169c71f",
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
      "device-3eigsuec46"
    ],
    "passkeys": [],
    "phase": "participating",
    "public_key": "9sd8NRuH2Frr8F93BoJsY1n0ZMuMdMmuMQGCZUOGdxo=",
    "removed_grants": [],
    "removed_keys": [],
    "rtts": [
      {
        "address": "[fdcc:a15b:f197:82f2:aca:ef5b:5094:bfac]:7570",
        "machine": {
          "id": "d3dfcbbd27c84a789f589eb8d618dcd5",
          "name": "gamma"
        },
        "peer_id": "181fcdfb-164b-47a1-b866-d25eacde234c",
        "statistics": {
          "median_ns": 0,
          "population_stddev_ns": 0
        },
        "wireguard": {
          "state": "up"
        }
      },
      {
        "address": "[fdcc:39f7:1e5:97b3:3a15:ee01:7f5f:a84]:7570",
        "machine": {
          "id": "794b9aaad0d344c6a5eb43b50c148a7b",
          "name": "beta"
        },
        "peer_id": "f40ed102-7eac-4ac1-9d02-372cd1294e42",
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
      "public_key": "WKmSm4IIq1y3pNcxB2eQQHG0oSFgOu/+xHIDE4eTZWw="
    },
    "storage": {
      "state": "stateless"
    },
    "store_version": {
      "181fcdfb164b47a1b866d25eacde234c": 4,
      "5ef21eff7c4b4e12916df4514108ced6": 9,
      "f40ed1027eac4ac19d02372cd1294e42": 3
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
        "docker_root_free_bytes": 120723873792,
        "docker_root_total_bytes": 1975103225856,
        "load_average_milli": 17450,
        "managed_containers": 2,
        "memory_available_bytes": 53799149568,
        "memory_total_bytes": 67421605888,
        "observed_at_unix_seconds": 1796449667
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
2026-12-05T05:47:47+00:00 alpha ployz | ployz testkit journal entry
2026-12-05T05:47:47+00:00 beta ployz | ployz testkit journal entry
2026-12-05T05:47:47+00:00 gamma ployz | ployz testkit journal entry
```

### server logs --json

```console
$ ployz server logs -n 5 --json | head -5
```

stdout (first lines):
```
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"alpha","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-05T05:47:48+00:00","ts":"2026-12-05T05:47:48.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"beta","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-05T05:47:48+00:00","ts":"2026-12-05T05:47:48.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"gamma","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-05T05:47:48+00:00","ts":"2026-12-05T05:47:48.000000000Z"}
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
      "id": "d3dfcbbd27c84a789f589eb8d618dcd5",
      "join_approval": {
        "body": "{\"admitting_machines\":[\"eca3f4f59dcb41b5957b35286a13566d\"],\"bootstrap\":[{\"advertised_endpoints\":[\"192.168.128.2:51820\",\"203.0.113.10:51820\"],\"id\":\"eca3f4f59dcb41b5957b35286a13566d\",\"name\":\"alpha\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[246,199,124,53,27,135,216,90,235,240,95,119,6,130,108,99,89,244,100,203,140,116,201,174,49,1,130,101,67,134,119,26],\"subnet\":\"10.210.0.0/24\"},{\"advertised_endpoints\":[\"192.168.128.3:51820\",\"203.0.113.10:51820\"],\"id\":\"794b9aaad0d344c6a5eb43b50c148a7b\",\"name\":\"beta\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[57,247,1,229,151,179,58,21,238,1,127,95,10,132,233,42,152,142,213,134,161,245,213,8,254,153,20,167,63,243,83,63],\"subnet\":\"10.210.1.0/24\"}],\"cluster\":\"WKmSm4IIq1y3pNcxB2eQQHG0oSFgOu/+xHIDE4eTZWw=\",\"devices\":[\"0ed381b368f5da73221f6b0efa3b8a4d3f85a729150768c1e2192691f55f9de7\"],\"expires_at\":1796450553761,\"issued_at\":1796449653761,\"machine\":{\"advertised_endpoints\":[\"192.168.128.4:51820\",\"203.0.113.10:51820\"],\"id\":\"d3dfcbbd27c84a789f589eb8d618dcd5\",\"name\":\"gamma\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[161,91,241,151,130,242,10,202,239,91,80,148,191,172,99,229,42,39,132,61,27,94,157,97,119,194,250,218,88,91,44,70],\"subnet\":\"10.210.2.0/24\"},\"network\":\"10.210.0.0/16\",\"sealing_recipient\":[161,91,241,151,130,242,10,202,239,91,80,148,191,172,99,229,42,39,132,61,27,94,157,97,119,194,250,218,88,91,44,70],\"signer\":\"0ed381b368f5da73221f6b0efa3b8a4d3f85a729150768c1e2192691f55f9de7\"}",
        "signatures": [
          {
            "key": "0ed381b368f5da73221f6b0efa3b8a4d3f85a729150768c1e2192691f55f9de7",
            "signature": "56e53c6802b2db8f4aa51a33d6f1f5c0a888021b35451c97eae50e948aab03f340d0311945de6765497f84043221a9012d96b841d55f9d39d17a8bdd50e42f0a"
          }
        ]
      },
      "labels": {
        "region": "default"
      },
      "name": "gamma",
      "public_ip": "203.0.113.10",
      "public_key": "oVvxl4LyCsrvW1CUv6xj5SonhD0bXp1hd8L62lhbLEY=",
      "runtime": {
        "architecture": "x86_64",
        "daemon_version": "0.4.0-beta.6",
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "af260eb98334",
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
error: Upgrading to 0.2.3 would downgrade Server gamma from 0.4.0-beta.6, which needs your yes, and there's no terminal to ask in. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded.
retry: ployz server upgrade 0.2.3 gamma --allow-downgrade
```

### server upgrade to an older release --json, without --allow-downgrade

```console
$ ployz server upgrade 0.2.3 gamma --json
# exit 4
```

stdout:
```
{"error":{"cause":[],"code":"confirmation_required","details":{"downgrade":[{"server":"d3dfcbbd27c84a789f589eb8d618dcd5","version":"0.4.0-beta.6"}],"retry":"ployz --json server upgrade 0.2.3 gamma --allow-downgrade","target":"0.2.3"},"message":"Upgrading to 0.2.3 would downgrade Server gamma from 0.4.0-beta.6, which needs your yes, and nothing prompts under --json. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded."}}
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
shop-production/web  moved to alpha, old copy stopped  done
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
          "observed_at_unix_seconds": 1796450070,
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
alpha	default	-	up	Docker only	203.0.113.10	10.210.0.0/24	0.4.0-beta.6	Ubuntu 24.04.5 LTS x86_64
beta	default	-	up	Docker only	203.0.113.10	10.210.1.0/24	0.4.0-beta.6	Ubuntu 24.04.5 LTS x86_64
```

stderr:
```
! Server alpha's builds may lose their cache: its disk is under the space they keep free.
! Server beta's builds may lose their cache: its disk is under the space they keep free.
```

