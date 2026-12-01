"""AWS EC2 backend for verify-cluster: spot instances in one region, booted from an AMI baked once per recipe."""

import boat
from datetime import datetime
import fcntl
import hashlib
import json
import os
from pathlib import Path
import releases
import shlex
import shutil
import socket
import stat
import subprocess
import sys
import time
import uuid

REGION = os.environ.get("PLOYZ_VERIFY_AWS_REGION", "eu-north-1")
PROFILE = os.environ.get("PLOYZ_VERIFY_AWS_PROFILE", "ployz-verify")
INSTANCE_TYPE = os.environ.get("PLOYZ_VERIFY_AWS_TYPE", "t3.micro")
# The daemon keeps 10 GiB of the root free beside the Machine Pool, and Ubuntu with Docker and the cached images holds
# about 5, so 24 GiB leaves room for a few small Volumes, as an Incus Machine's root does.
DISK_GIB = int(os.environ.get("PLOYZ_VERIFY_AWS_DISK_GIB", 24))
# The AMI's snapshot is this size whatever DISK_GIB a run asks for, and EC2 can't launch a root smaller than its snapshot.
BAKE_DISK_GIB = 24
# Each instance powers itself off after this long, and powering off terminates it, so a run whose host died still ends.
TTL_MINUTES = int(os.environ.get("PLOYZ_VERIFY_AWS_TTL_MINUTES", 240))
BASE_IMAGE = "/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id"
NAME = "ployz-verify"
RUN_TAG, MACHINE_TAG, OWNER_TAG = "ployz-verify-run", "ployz-verify-machine", "ployz-verify-owner-"
# ls and reap judge an owner by its pid and checkout on this host, so they see only this host's runs.
HOST_TAG, HOST = "ployz-verify-host", socket.gethostname()
LIVE = ["pending", "running", "stopping", "stopped"]
CIDR = "10.77.0.0/16"
STATE = Path.home() / ".cache" / "ployz" / "verify" / "aws"
KEPT_IMAGES = 4
# Spot and on-demand answers that mean "not here, not now", so the next subnet or on-demand may still launch.
NO_CAPACITY = ("InsufficientInstanceCapacity", "SpotMaxPriceTooLow", "MaxSpotInstanceCountExceeded", "Unsupported",
               "InsufficientFreeAddressesInSubnet", "capacity-not-available")


def cli(region=REGION):
    """The aws command for the verify account: the ployz-verify profile when this host has one, else ambient credentials."""
    profiles = subprocess.run(["aws", "configure", "list-profiles"], capture_output=True, text=True).stdout.split()
    return ["aws", *(["--profile", PROFILE] if PROFILE in profiles else []), "--region", region, "--output", "json"]


def ec2(*args, commands=None, check=True, region=REGION, **kwargs):
    run = commands or (lambda argv, **options: subprocess.run(argv, capture_output=True, stdin=subprocess.DEVNULL, **options))
    result = run([*cli(region), "ec2", *args], check=False, **kwargs)
    if check and result.returncode:
        raise RuntimeError(f"aws ec2 {' '.join(args[:1])} failed: {result.stderr.decode(errors='replace').strip()}")
    return json.loads(result.stdout or b"{}") if not result.returncode else result


def tags(pairs):
    return [dict(Key=key, Value=str(value)[:256]) for key, value in pairs.items()]


def tagged(resource, key):
    return next((tag["Value"] for tag in resource.get("Tags", []) if tag["Key"] == key), None)


def instances(*filters, region=REGION):
    found = ec2("describe-instances", "--filters", f"Name=instance-state-name,Values={','.join(LIVE)}", *filters, region=region)
    return [instance for reservation in found["Reservations"] for instance in reservation["Instances"]]


def runs():
    """Every AWS verify run in the region, from any checkout or host."""
    found = {}
    for instance in instances(f"Name=tag-key,Values={RUN_TAG}", f"Name=tag:{HOST_TAG},Values={HOST}"):
        run = found.setdefault(tagged(instance, RUN_TAG), dict(machines=[], owner={}))
        run["owner"].update({tag["Key"][len(OWNER_TAG):]: tag["Value"] for tag in instance.get("Tags", [])
                             if tag["Key"].startswith(OWNER_TAG)})
        launched = datetime.fromisoformat(instance["LaunchTime"][:19] + "+00:00").timestamp()
        run["machines"].append(dict(name=tagged(instance, MACHINE_TAG), instance=instance["InstanceId"], rss=0, memory=0,
                                    status="Running" if instance["State"]["Name"] == "running" else instance["State"]["Name"].capitalize(),
                                    created=launched))
    for run_id, run in found.items():
        recorded = run["owner"].get("created")
        run.update(id=run_id, created=int(recorded) if recorded else int(min(machine["created"] for machine in run["machines"])))
        run["machines"].sort(key=lambda machine: machine["name"] or "")
    return sorted(found.values(), key=lambda run: run["created"])


def preflight():
    if not shutil.which("aws"):
        raise RuntimeError("The aws CLI is not on PATH; install it or choose another --provider")
    if not shutil.which("zstd"):
        raise RuntimeError("zstd not found; install it")
    if DISK_GIB < BAKE_DISK_GIB:
        raise RuntimeError(f"PLOYZ_VERIFY_AWS_DISK_GIB is {DISK_GIB}; the AMI's root is {BAKE_DISK_GIB} GiB and a launch can't shrink it")
    who = subprocess.run([*cli(), "sts", "get-caller-identity"], capture_output=True, stdin=subprocess.DEVNULL)
    if who.returncode:
        raise RuntimeError(f"AWS credentials for {REGION} don't work; set up the {PROFILE} profile or sign in:\n"
                           + who.stderr.decode(errors="replace").strip())


def bootstrap():
    """The key cloud-init authorizes for root on every instance, until provision installs the run's own."""
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    with (STATE / "key.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if not (STATE / "id_ed25519").exists():
            subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "ployz-verify-aws", "-f", STATE / "id_ed25519"],
                           check=True)
    return (STATE / "id_ed25519.pub").read_text().strip()


def network(region=REGION):
    """The verify VPC: a dual-stack subnet per zone with public IPv4 and IPv6, and one security group. Made on first use."""
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    with (STATE / f"network-{region}.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        named = f"Name=tag:Name,Values={NAME}"
        vpcs = ec2("describe-vpcs", "--filters", named, region=region)["Vpcs"]
        if vpcs:
            vpc = vpcs[0]
        else:
            vpc = ec2("create-vpc", "--cidr-block", CIDR, "--amazon-provided-ipv6-cidr-block",
                      "--tag-specifications", json.dumps([dict(ResourceType="vpc", Tags=tags({"Name": NAME}))]), region=region)["Vpc"]
            ec2("wait", "vpc-available", "--vpc-ids", vpc["VpcId"], region=region)
        vpc_id = vpc["VpcId"]
        for _ in range(30):
            vpc = ec2("describe-vpcs", "--vpc-ids", vpc_id, region=region)["Vpcs"][0]
            blocks = [block for block in vpc.get("Ipv6CidrBlockAssociationSet", [])
                      if block["Ipv6CidrBlockState"]["State"] == "associated"]
            if blocks:
                break
            time.sleep(2)
        else:
            raise RuntimeError(f"{vpc_id} has no IPv6 block")
        v6 = blocks[0]["Ipv6CidrBlock"]
        gateways = ec2("describe-internet-gateways", "--filters", f"Name=attachment.vpc-id,Values={vpc_id}", region=region)["InternetGateways"]
        if gateways:
            gateway = gateways[0]["InternetGatewayId"]
        else:
            gateway = ec2("create-internet-gateway", "--tag-specifications",
                          json.dumps([dict(ResourceType="internet-gateway", Tags=tags({"Name": NAME}))]), region=region)["InternetGateway"]["InternetGatewayId"]
            ec2("attach-internet-gateway", "--internet-gateway-id", gateway, "--vpc-id", vpc_id, region=region)
        table = ec2("describe-route-tables", "--filters", f"Name=vpc-id,Values={vpc_id}", "Name=association.main,Values=true", region=region)["RouteTables"][0]
        routes = {route.get("DestinationCidrBlock") or route.get("DestinationIpv6CidrBlock") for route in table["Routes"]}
        if "0.0.0.0/0" not in routes:
            ec2("create-route", "--route-table-id", table["RouteTableId"], "--destination-cidr-block", "0.0.0.0/0", "--gateway-id", gateway, region=region)
        if "::/0" not in routes:
            ec2("create-route", "--route-table-id", table["RouteTableId"], "--destination-ipv6-cidr-block", "::/0", "--gateway-id", gateway, region=region)
        subnets = ec2("describe-subnets", "--filters", f"Name=vpc-id,Values={vpc_id}", region=region)["Subnets"]
        zones = [zone["ZoneName"] for zone in ec2("describe-availability-zones", "--filters", "Name=zone-type,Values=availability-zone",
                                                  "Name=state,Values=available", region=region)["AvailabilityZones"]]
        have = {subnet["AvailabilityZone"] for subnet in subnets}
        prefix = v6.split("::")[0].rsplit(":", 1)
        for index, zone in enumerate(zones):
            if zone in have:
                continue
            # The VPC's /56 ends in 00; subnet `index` takes the /64 whose last hextet byte is its index.
            subnet_v6 = f"{prefix[0]}:{int(prefix[1], 16) + index:x}::/64"
            subnet = ec2("create-subnet", "--vpc-id", vpc_id, "--availability-zone", zone, "--cidr-block", f"10.77.{index}.0/24",
                         "--ipv6-cidr-block", subnet_v6, "--tag-specifications",
                         json.dumps([dict(ResourceType="subnet", Tags=tags({"Name": NAME}))]), region=region)["Subnet"]
            ec2("modify-subnet-attribute", "--subnet-id", subnet["SubnetId"], "--map-public-ip-on-launch", region=region)
            ec2("modify-subnet-attribute", "--subnet-id", subnet["SubnetId"], "--assign-ipv6-address-on-creation", region=region)
            subnets.append(subnet)
        groups = ec2("describe-security-groups", "--filters", f"Name=vpc-id,Values={vpc_id}", f"Name=group-name,Values={NAME}", region=region)["SecurityGroups"]
        if groups:
            group = groups[0]["GroupId"]
        else:
            group = ec2("create-security-group", "--vpc-id", vpc_id, "--group-name", NAME,
                        "--description", "verify-cluster Machines: SSH, web, WireGuard and ping from anywhere; everything inside the VPC", region=region)["GroupId"]
            anywhere = dict(IpRanges=[dict(CidrIp="0.0.0.0/0")], Ipv6Ranges=[dict(CidrIpv6="::/0")])
            rules = [dict(IpProtocol=protocol, FromPort=port, ToPort=port, **anywhere)
                     for protocol, port in [("tcp", 22), ("tcp", 80), ("tcp", 443), ("udp", 51820)]]
            rules += [dict(IpProtocol="icmp", FromPort=-1, ToPort=-1, IpRanges=[dict(CidrIp="0.0.0.0/0")]),
                      dict(IpProtocol="icmpv6", FromPort=-1, ToPort=-1, Ipv6Ranges=[dict(CidrIpv6="::/0")]),
                      dict(IpProtocol="-1", IpRanges=[dict(CidrIp=CIDR)], Ipv6Ranges=[dict(CidrIpv6=v6)])]
            ec2("authorize-security-group-ingress", "--group-id", group, "--ip-permissions", json.dumps(rules), region=region)
        return dict(subnets=sorted(subnet["SubnetId"] for subnet in subnets), group=group)


class Provider:
    def __init__(self, run, commands, core):
        self.run, self.commands, self.core = run, commands, core
        self.private = Path(run["manifest"]).parent / "private"
        self.state_ = run.setdefault("provider_state", {})
        # down and power reach the run's instances where up launched them, whatever this shell's region is now.
        self.region = self.state_.setdefault("region", REGION)
        runtime = os.environ.get("XDG_RUNTIME_DIR")
        try:
            ours = bool(runtime) and os.stat(runtime).st_uid == os.getuid() and Path(runtime).is_dir()
        except OSError:
            ours = False
        self.control = Path(runtime) / "ployz-aws" if ours else Path(f"/tmp/ployz-aws-{os.getuid()}")

    def ec2(self, *args, **kwargs):
        return ec2(*args, commands=self.commands, region=self.region, **kwargs)

    def owned(self, *filters):
        return instances(f"Name=tag:{RUN_TAG},Values={self.run['id']}", *filters, region=self.region)

    def create(self):
        bootstrap()
        self.state_["network"] = network(self.region)

    def start(self, node, image=None):
        net = self.state_.get("network") or network(self.region)
        # A unit, not a one-off runcmd, so the deadline comes back after power_off's reboot; powering off terminates.
        ttl = (f"[Unit]\nAfter=systemd-logind.service\n[Service]\nType=oneshot\nExecStart=/sbin/shutdown -h +{TTL_MINUTES}\n"
               "[Install]\nWantedBy=multi-user.target\n")
        user_data = "#cloud-config\n" + json.dumps(dict(
            disable_root=False, ssh_authorized_keys=[bootstrap()],
            write_files=[dict(path="/etc/systemd/system/ployz-verify-ttl.service", content=ttl)],
            runcmd=[["systemctl", "daemon-reload"], ["systemctl", "enable", "ployz-verify-ttl.service"],
                    ["systemctl", "restart", "ployz-verify-ttl.service"]]))
        labels = {RUN_TAG: self.run["id"], MACHINE_TAG: node["name"], HOST_TAG: HOST, "Name": f"{NAME}-{self.run['id']}-{node['name']}",
                  **{OWNER_TAG + key: value for key, value in self.run.get("owner", {}).items()}}
        specification = json.dumps([dict(ResourceType=kind, Tags=tags(labels)) for kind in ["instance", "volume"]])
        common = ["run-instances", "--image-id", image or self.run["image"], "--instance-type", INSTANCE_TYPE,
                  "--security-group-ids", net["group"], "--user-data", user_data, "--tag-specifications", specification,
                  "--instance-initiated-shutdown-behavior", "terminate",
                  "--block-device-mappings", json.dumps([dict(DeviceName="/dev/sda1", Ebs=dict(
                      VolumeSize=BAKE_DISK_GIB if image else DISK_GIB, VolumeType="gp3", DeleteOnTermination=True))])]
        refusals = []
        for market in [["--instance-market-options", "MarketType=spot"], []]:
            for subnet in net["subnets"]:
                result = self.ec2(*common, "--subnet-id", subnet, *market, check=False)
                if isinstance(result, dict):
                    node["instance"] = result["Instances"][0]["InstanceId"]
                    node["market"] = "spot" if market else "on-demand"
                    break
                refusal = result.stderr.decode(errors="replace").strip()
                if not any(code in refusal for code in NO_CAPACITY):
                    raise RuntimeError(f"{node['name']}: run-instances failed: {refusal}")
                refusals.append(refusal)
            if "instance" in node:
                break
        else:
            raise RuntimeError(f"{node['name']}: no subnet had {INSTANCE_TYPE} capacity, spot or on-demand:\n" + "\n".join(refusals))
        self.ec2("wait", "instance-running", "--instance-ids", node["instance"], timeout=600)
        instance = self.ec2("describe-instances", "--instance-ids", node["instance"])["Reservations"][0]["Instances"][0]
        node["public"] = instance.get("PublicIpAddress")
        node["ipv6"] = next((address["Ipv6Address"] for interface in instance["NetworkInterfaces"]
                             for address in interface.get("Ipv6Addresses", [])), None)
        if not node["public"] or not node["ipv6"]:
            raise RuntimeError(f"{node['name']}: {node['instance']} has no public IPv4 or IPv6 address")
        self.wait_agent(node)

    def discard(self, name, why):
        print(f"{name}: terminating its instance: {why}", file=sys.stderr)
        ids = [instance["InstanceId"] for instance in self.owned(f"Name=tag:{MACHINE_TAG},Values={name}")]
        if ids:
            self.ec2("terminate-instances", "--instance-ids", *ids)

    def power_off(self, node):
        # As on Boat: a reset that loses the page cache, with the units disabled so nothing starts until power_on.
        self.exec(node, ["bash", "-ec", f"""
systemctl mask {boat.DOCKER_UNITS} >/dev/null
observe=
if [ -e /etc/systemd/system/ployz-observe.service ]; then observe=ployz-observe.service; fi
systemctl disable {boat.PLOYZ_UNITS} $observe >/dev/null 2>&1
sync /etc/systemd/system /etc/systemd/system/*.wants
setsid sh -c 'sleep 1; echo b > /proc/sysrq-trigger' >/dev/null 2>&1 < /dev/null &
"""])
        time.sleep(5)
        self.commands(["ssh", *self.options(), "-O", "exit", self.ssh(node)], check=False)

    def power_on(self, node):
        self.wait_agent(node)
        self.exec(node, ["bash", "-ec", f"""
systemctl unmask {boat.DOCKER_UNITS} >/dev/null
observe=
if [ -e /etc/systemd/system/ployz-observe.service ]; then observe=ployz-observe.service; fi
systemctl enable {boat.PLOYZ_UNITS} $observe
systemctl start ployz.socket ployz-volume-plugin.socket
systemctl start docker ployz.service $observe
"""])

    def state(self, node):
        if node["name"] in self.run.get("powered_off", []):
            return "STOPPED"
        if not node.get("instance"):
            return ""
        found = self.ec2("describe-instances", "--instance-ids", node["instance"], check=False)
        if not isinstance(found, dict):
            return ""
        state = found["Reservations"][0]["Instances"][0]["State"]["Name"]
        return "" if state in ("shutting-down", "terminated") else state.upper()

    def stop_cause(self, node):
        found = self.ec2("describe-instances", "--instance-ids", node["instance"], check=False)
        if isinstance(found, dict):
            return found["Reservations"][0]["Instances"][0].get("StateReason", {}).get("Message")
        return None

    def refresh(self):
        """Push each instance's power-off out again once half its TTL is spent, so a long suite keeps its Machines."""
        renewed, now = self.private / "aws-renewed", time.time()
        last = float(renewed.read_text()) if renewed.exists() else self.run.get("owner", {}).get("created", now)
        if now - last < TTL_MINUTES * 30:
            return
        results = [self.exec(node, ["shutdown", "-h", f"+{TTL_MINUTES}"], check=False, timeout=30).returncode
                   for node in self.run["machines"] if node.get("public")]
        if any(results):
            print("Could not push out every instance's power-off; some stop on their earlier deadline.", file=sys.stderr)
            return
        staged = renewed.parent / f"{renewed.name}.{uuid.uuid4().hex}"
        staged.write_text(str(int(now)))
        os.replace(staged, renewed)

    def wait_agent(self, node, seconds=300):
        deadline = time.monotonic() + seconds
        while True:
            if not self.exec(node, ["true"], check=False, timeout=15).returncode:
                return
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{node['name']}: root SSH to {node.get('instance')} did not answer")
            time.sleep(2)

    def options(self):
        self.control.mkdir(parents=True, exist_ok=True, mode=0o700)
        found = os.lstat(self.control)
        if not stat.S_ISDIR(found.st_mode) or found.st_uid != os.getuid() or found.st_mode & 0o077:
            raise RuntimeError(f"{self.control} must be a directory only you can open; remove it")
        keys = [item for key in [self.private / "id_ed25519", STATE / "id_ed25519"] if key.exists() for item in ["-i", str(key)]]
        # The address comes from the authenticated EC2 API, and provision regenerates host keys after the first connection.
        return ["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=no", "-o", "UserKnownHostsFile=/dev/null",
                "-o", "LogLevel=ERROR", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15", "-o", "IdentitiesOnly=yes",
                *keys, "-o", "ControlMaster=auto", "-o", "ControlPersist=300",
                "-o", "ControlPath=" + str(self.control / (hashlib.sha1(self.run["id"].encode()).hexdigest()[:8] + "-%C"))]

    def exec(self, node, args, **kwargs):
        if not node.get("public"):
            # Teardown collects evidence from every Machine, including ones a failed up never launched.
            return subprocess.CompletedProcess(args, 255, b"", f"{node['name']} has no instance\n".encode())
        return self.commands(["ssh", *self.options(), self.ssh(node), shlex.join(args)], **kwargs)

    def push(self, node, source, destination):
        directory = os.path.dirname(destination)
        if os.path.getsize(source) < 1 << 20:
            with open(source, "rb") as content:
                self.exec(node, ["sh", "-ec", 'install -d "$1"; cat > "$2.push"; chmod 0755 "$2.push"; mv "$2.push" "$2"',
                                 "push", directory, destination], stdin=content, timeout=600)
            return
        self.exec(node, ["sh", "-ec", 'install -d "$1"; zstd -dqc > "$2.push"; chmod 0755 "$2.push"; mv "$2.push" "$2"',
                         "push", directory, destination], input=boat.compressed(source), timeout=600)

    def address(self, node):
        # The public IPv6 is on the interface and reaches the internet, as a Boat sandbox's does; the IPv4 is NAT.
        return node["ipv6"]

    def ssh(self, node):
        return "root@" + node["public"]

    def destroy(self):
        ids = [instance["InstanceId"] for instance in self.owned()]
        if ids:
            self.ec2("terminate-instances", "--instance-ids", *ids)

    def prepare(self):
        guest = self.core / "scripts" / "verify" / "prepare-guest.sh"
        corrosion = boat.corrosion_image(self.core)
        release = self.run["bootstrap_release"]
        base = json.loads(self.commands([*cli(self.region), "ssm", "get-parameter", "--name", BASE_IMAGE]).stdout)["Parameter"]["Value"]
        fingerprint = hashlib.sha256(guest.read_bytes() + corrosion.encode() + release.encode() + base.encode()
                                     + releases.staged().encode()).hexdigest()[:12]
        name = f"{NAME}-{fingerprint}"
        STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
        # One image per recipe; simultaneous runs don't bake it twice.
        with (STATE / f"image-{self.region}.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            found = self.ec2("describe-images", "--owners", "self", "--filters", f"Name=name,Values={name}")["Images"]
            if found and found[0]["State"] == "available":
                self.run["image"] = found[0]["ImageId"]
                return
            print(f"Baking AMI {name} (first run of this recipe only).", file=sys.stderr)
            bake = Provider(dict(id="bake-" + uuid.uuid4().hex[:10], manifest=self.run["manifest"], owner=self.run.get("owner", {}),
                                 provider_state=dict(region=self.region), machines=[dict(name="bake")]), self.commands, self.core)
            bake.private = STATE
            node = bake.run["machines"][0]
            try:
                bake.create()
                bake.start(node, image=base)
                artifacts = Path(self.run["manifest"]).parent / "artifacts" / "bootstrap"
                releases.acquire(release, self.commands, artifacts)
                bake.push(node, artifacts / "ployzd", "/opt/ployz-verify/ployzd")
                bake.push(node, guest, "/opt/ployz-verify/prepare-guest.sh")
                bake.exec(node, ["env", *releases.mirror_environment(), "bash", "/opt/ployz-verify/prepare-guest.sh", release, corrosion],
                          timeout=1800)
                # A clone's cloud-init runs again for its own instance id; the bake's run must not leave a scheduled power-off.
                bake.exec(node, ["sh", "-ec", "shutdown -c; cloud-init clean --logs --seed; sync"])
                image = self.ec2("create-image", "--instance-id", node["instance"], "--name", name, "--tag-specifications",
                                 json.dumps([dict(ResourceType=kind, Tags=tags({"Name": name, NAME: "image"})) for kind in ["image", "snapshot"]]))["ImageId"]
                self.ec2("wait", "image-available", "--image-ids", image, timeout=1800)
                self.run["image"] = image
            finally:
                bake.destroy()
            self.prune(keep=image)

    def prune(self, keep):
        """Deregister all but the newest images and delete their snapshots; a launched instance doesn't need its AMI."""
        images = sorted(self.ec2("describe-images", "--owners", "self", "--filters", f"Name=tag:{NAME},Values=image")["Images"],
                        key=lambda image: image["CreationDate"], reverse=True)
        for image in images[KEPT_IMAGES:]:
            if image["ImageId"] == keep:
                continue
            self.ec2("deregister-image", "--image-id", image["ImageId"], check=False)
            for mapping in image.get("BlockDeviceMappings", []):
                if mapping.get("Ebs", {}).get("SnapshotId"):
                    self.ec2("delete-snapshot", "--snapshot-id", mapping["Ebs"]["SnapshotId"], check=False)
