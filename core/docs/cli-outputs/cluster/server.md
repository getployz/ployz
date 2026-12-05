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
Approved this computer's device odn6qxiqwc on alpha.
```

### server add: join a second Server (TTY)

```console
$ ployz server add --standalone --no-install root@192.168.128.3 --name beta
```

TTY rendering (ANSI stripped; carriage-return redraws shown as separate lines; raw in .ansi):
```
! Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive.
Approving Server beta on 10.210.1.0/24 with endpoints 192.168.128.3:51820, 203.0.113.10:51820 (join code sjtgfaspoaegfzw4svzi). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed.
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

Starting Globals on beta  1/1                                                   ✔ ingress on beta  running  0.9s

Starting Globals on beta
✔ ingress on beta  running  0.9s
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
{"at":"2026-12-05T06:06:19Z","event":"note","message":"Approving Server gamma on 10.210.2.0/24 with endpoints 192.168.128.4:51820, 203.0.113.10:51820 (join code lmo6efohqbwpf6cwotst). It will trust the same devices, passkeys and CI or agent keys as the Server that admits it, and none that Server removed."}
{"at":"2026-12-05T06:06:21Z","event":"note","message":"Added Server gamma."}
{"at":"2026-12-05T06:06:21Z","event":"note","message":"Catching up with your other Servers…"}
{"at":"2026-12-05T06:06:23Z","event":"note","message":"Starting Globals on gamma"}
{"at":"2026-12-05T06:06:23Z","event":"note","message":"  ingress on gamma: pending"}
{"at":"2026-12-05T06:06:23Z","event":"service","phase":"pending","server":"gamma","service":"ingress"}
{"at":"2026-12-05T06:06:23Z","event":"note","message":"  ingress on gamma: creating"}
{"at":"2026-12-05T06:06:23Z","event":"service","phase":"creating","server":"gamma","service":"ingress"}
{"at":"2026-12-05T06:06:24Z","event":"note","message":"  ingress on gamma: running"}
{"at":"2026-12-05T06:06:24Z","event":"service","phase":"running","server":"gamma","service":"ingress"}
{"at":"2026-12-05T06:06:24Z","event":"note","message":"1 running · across 1 server"}
{"at":"2026-12-05T06:06:24Z","event":"note","message":"Server gamma is ready."}
{"server":{"machine":{"accepts_builds":true,"accepts_ingress":true,"accepts_services":true,"advertised_endpoints":["192.168.128.4:51820","203.0.113.10:51820"],"build_concurrency":null,"id":"a5c34610152840faa932bd5a5878ddb4","labels":{"region":"default"},"name":"gamma","public_ip":"203.0.113.10","public_key":"wGSRMaHzZo3zuSjpX4X0xdiqixUb0pN3CUm87pcEeHY=","runtime":{"architecture":"x86_64","daemon_version":"0.4.0-beta.6","device_enforcement":null,"docker_version":"29.1.3","hostname":"0e21907c0b31","kernel_version":"6.8.0-151-generic","leaving":false,"management_identity":null,"memory_total_bytes":67421605888,"os_pretty_name":"Ubuntu 24.04.5 LTS","store_filesystem":"ext4","store_syncs_commits":true},"subnet":"10.210.2.0/24"}},"warnings":["Docker only (not recommended): Volumes on this Server get no size limits, and it won't get backups, Server moves or zero-downtime migrations as they arrive."]}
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
Approved this computer's device dvkiqpehsb on solo.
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
id = f73a7d5f15ed40db8cdb3b0766344083
phase = participating
os = Ubuntu 24.04.5 LTS x86_64
kernel = 6.8.0-151-generic
hostname = ea9f0ff99a73
daemon = 0.4.0-beta.6
docker = 29.1.3
public ip = 203.0.113.10
subnet = 10.210.0.0/24
accepts = services, builds, ingress
labels = region=default
endpoints = 192.168.128.2:51820, 203.0.113.10:51820
storage = Docker only
store = ext4
cpu = 24 CPUs, load 17.01
memory = 51.2 GB available of 67.4 GB
docker disk = 131.2 GB free of 2 TB
containers = 2
peer = beta 0.0 ms
peer = gamma 0.0 ms
management = device-odn6qxiqwc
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
      "6506f77b26b020ef9723c86505561dd3e17aa647d946868efa43f509d29fca5d"
    ],
    "founding": {
      "kind": "standalone"
    },
    "id": "f73a7d5f15ed40db8cdb3b0766344083",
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
        "hostname": "ea9f0ff99a73",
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
      "device-odn6qxiqwc"
    ],
    "passkeys": [],
    "phase": "participating",
    "public_key": "uryjYBs2NDBiuY5XwagAlj2NbV4oZaCm0LT0MU0gTC0=",
    "removed_grants": [],
    "removed_keys": [],
    "rtts": [
      {
        "address": "[fdcc:a8a2:94e8:c404:e37d:d7ac:24b4:fbfd]:7570",
        "machine": {
          "id": "fd7e32fc1b0e4c44af605bb3a25adacd",
          "name": "beta"
        },
        "peer_id": "891e6494-4dda-4a31-b83b-025b53a39653",
        "statistics": {
          "median_ns": 0,
          "population_stddev_ns": 0
        },
        "wireguard": {
          "state": "up"
        }
      },
      {
        "address": "[fdcc:c064:9131:a1f3:668d:f3b9:28e9:5f85]:7570",
        "machine": {
          "id": "a5c34610152840faa932bd5a5878ddb4",
          "name": "gamma"
        },
        "peer_id": "a6bda5eb-6291-4c5b-8bc7-71c0dee593b5",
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
      "public_key": "w6LCqv8ch6qzxCmuGG1yZx3G9z2CHz9aehjz+hygPxw="
    },
    "storage": {
      "state": "stateless"
    },
    "store_version": {
      "26c20a38f6094fd78ad402eb2e931959": 8,
      "891e64944dda4a31b83b025b53a39653": 5,
      "a6bda5eb62914c5b8bc771c0dee593b5": 4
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
        "docker_root_free_bytes": 131151888384,
        "docker_root_total_bytes": 1975103225856,
        "load_average_milli": 17010,
        "managed_containers": 2,
        "memory_available_bytes": 51148705792,
        "memory_total_bytes": 67421605888,
        "observed_at_unix_seconds": 1796450792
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
2026-12-05T06:06:33+00:00 alpha ployz | ployz testkit journal entry
2026-12-05T06:06:33+00:00 beta ployz | ployz testkit journal entry
2026-12-05T06:06:33+00:00 gamma ployz | ployz testkit journal entry
```

### server logs --json

```console
$ ployz server logs -n 5 --json | head -5
```

stdout (first lines):
```
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"alpha","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-05T06:06:33+00:00","ts":"2026-12-05T06:06:33.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"beta","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-05T06:06:33+00:00","ts":"2026-12-05T06:06:33.000000000Z"}
{"container":null,"container_id":null,"deployment":null,"hook":null,"level":"info","line":"ployz testkit journal entry","machine":"gamma","message":"ployz testkit journal entry\n","service":"ployz","service_id":null,"stream":"stdout","timestamp":"2026-12-05T06:06:33+00:00","ts":"2026-12-05T06:06:33.000000000Z"}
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
      "id": "a5c34610152840faa932bd5a5878ddb4",
      "join_approval": {
        "body": "{\"admitting_machines\":[\"f73a7d5f15ed40db8cdb3b0766344083\"],\"bootstrap\":[{\"advertised_endpoints\":[\"192.168.128.2:51820\",\"203.0.113.10:51820\"],\"id\":\"f73a7d5f15ed40db8cdb3b0766344083\",\"name\":\"alpha\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[186,188,163,96,27,54,52,48,98,185,142,87,193,168,0,150,61,141,109,94,40,101,160,166,208,180,244,49,77,32,76,45],\"subnet\":\"10.210.0.0/24\"},{\"advertised_endpoints\":[\"192.168.128.3:51820\",\"203.0.113.10:51820\"],\"id\":\"fd7e32fc1b0e4c44af605bb3a25adacd\",\"name\":\"beta\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[168,162,148,232,196,4,227,125,215,172,36,180,251,253,121,165,145,6,240,147,235,5,76,19,134,212,119,156,164,46,246,10],\"subnet\":\"10.210.1.0/24\"}],\"cluster\":\"w6LCqv8ch6qzxCmuGG1yZx3G9z2CHz9aehjz+hygPxw=\",\"devices\":[\"6506f77b26b020ef9723c86505561dd3e17aa647d946868efa43f509d29fca5d\"],\"expires_at\":1796451679862,\"issued_at\":1796450779862,\"machine\":{\"advertised_endpoints\":[\"192.168.128.4:51820\",\"203.0.113.10:51820\"],\"id\":\"a5c34610152840faa932bd5a5878ddb4\",\"name\":\"gamma\",\"policy\":{\"accepts_builds\":true,\"accepts_ingress\":true,\"accepts_services\":true,\"labels\":{\"region\":\"default\"}},\"public_ip\":\"203.0.113.10\",\"public_key\":[192,100,145,49,161,243,102,141,243,185,40,233,95,133,244,197,216,170,139,21,27,210,147,119,9,73,188,238,151,4,120,118],\"subnet\":\"10.210.2.0/24\"},\"network\":\"10.210.0.0/16\",\"sealing_recipient\":[192,100,145,49,161,243,102,141,243,185,40,233,95,133,244,197,216,170,139,21,27,210,147,119,9,73,188,238,151,4,120,118],\"signer\":\"6506f77b26b020ef9723c86505561dd3e17aa647d946868efa43f509d29fca5d\"}",
        "signatures": [
          {
            "key": "6506f77b26b020ef9723c86505561dd3e17aa647d946868efa43f509d29fca5d",
            "signature": "e87a308177c9f5c126218333a9a3d956d53d5f78281b96bce60e2ec2c3dbc575a38811d99892b7586013e75622fe79ba75497e7495f7d0ec2839a4a3d5818203"
          }
        ]
      },
      "labels": {
        "region": "default"
      },
      "name": "gamma",
      "public_ip": "203.0.113.10",
      "public_key": "wGSRMaHzZo3zuSjpX4X0xdiqixUb0pN3CUm87pcEeHY=",
      "runtime": {
        "architecture": "x86_64",
        "daemon_version": "0.4.0-beta.6",
        "device_enforcement": null,
        "docker_version": "29.1.3",
        "hostname": "0e21907c0b31",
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
{"error":{"cause":[],"code":"confirmation_required","details":{"downgrade":[{"server":"a5c34610152840faa932bd5a5878ddb4","version":"0.4.0-beta.6"}],"retry":"ployz --json server upgrade 0.2.3 gamma --allow-downgrade","target":"0.2.3"},"message":"Upgrading to 0.2.3 would downgrade Server gamma from 0.4.0-beta.6, which needs your yes, and nothing prompts under --json. A newer CLI and Ployz Cloud can't reach a Server on it through the relay, so upgrading it again may take SSH. Pass --allow-downgrade to downgrade anyway. Nothing upgraded."}}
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
shop-production/web  moved to gamma, old copy stopped  done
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
Volume store was only on gamma; the Cluster no longer has it.
```

stderr:
```
! Server gamma is running Services: shop-production/web.
! No copies of Replicated Services were seen on the remaining Servers: shop-production/api. Their replicas were not moved.
! Replicated Services may now be under-replicated: shop-production/web. Their replicas were not moved.
next: ployz deploy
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
          "observed_at_unix_seconds": 1796451275,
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

