"""AWS EC2 backend for verify-cluster: spot instances in one region, booted from an AMI baked once per recipe."""

import boat
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import stat
import tempfile
import threading
import subprocess
import sys
import time
import uuid

REGION = os.environ.get("PLOYZ_VERIFY_AWS_REGION", "eu-north-1")
PROFILE = os.environ.get("PLOYZ_VERIFY_AWS_PROFILE", "ployz-verify")
INSTANCE_TYPE = os.environ.get("PLOYZ_VERIFY_AWS_TYPE", "t3.micro")
FOUNDER_TYPE = os.environ.get("PLOYZ_VERIFY_AWS_FOUNDER_TYPE", INSTANCE_TYPE)
# EC2's default root. A checkout daemon keeps a tenth of it, at least 1 GiB, free beside the Machine Pool, which leaves
# room for a 1 GB Volume; a release or main build before that keeps 10 GiB and refuses ZFS on it, so those get RELEASE_DISK_GIB.
SMALL_DISK_GIB = 8
RELEASE_DISK_GIB = 24
DISK_GIB = os.environ.get("PLOYZ_VERIFY_AWS_DISK_GIB")
# The AMI's snapshot is this size whatever a run asks for, and EC2 can't launch a root smaller than its snapshot.
BAKE_DISK_GIB = SMALL_DISK_GIB
# Each instance powers itself off after this long, and powering off terminates it, so a run whose host died still ends.
TTL_MINUTES = int(os.environ.get("PLOYZ_VERIFY_AWS_TTL_MINUTES", 240))
IPV4 = os.environ.get("PLOYZ_VERIFY_AWS_IPV4")
V6_ONLY_SUBNETS_FROM = 16
BASE_IMAGE = "/aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id"
NAME = "ployz-verify"
RUN_TAG, MACHINE_TAG, OWNER_TAG = "ployz-verify-run", "ployz-verify-machine", "ployz-verify-owner-"
# ls and reap judge an owner by its pid and checkout on this host, so they see only this host's runs.
HOST_TAG, HOST = "ployz-verify-host", socket.gethostname()
LIVE = ["pending", "running", "stopping", "stopped"]
CIDR = "10.77.0.0/16"
STATE = Path.home() / ".cache" / "ployz" / "verify" / "aws"
KEPT_IMAGES = 4
UPLOADING, UPLOADED = threading.Lock(), set()
# Spot and on-demand answers that mean "not here, not now", so the next subnet or on-demand may still launch.
NO_CAPACITY = ("InsufficientInstanceCapacity", "SpotMaxPriceTooLow", "Unsupported", "InsufficientFreeAddressesInSubnet",
               "capacity-not-available")
OVER_QUOTA = ("MaxSpotInstanceCountExceeded", "VcpuLimitExceeded")


def profiles():
    """The profile names in the aws CLI's two files. `aws configure list-profiles` starts the whole CLI to read them."""
    names = set()
    for variable, default in [("AWS_CONFIG_FILE", "config"), ("AWS_SHARED_CREDENTIALS_FILE", "credentials")]:
        path = Path(os.environ.get(variable) or Path.home() / ".aws" / default).expanduser()
        if path.is_file():
            names.update(re.findall(r"""^\[\s*(?:profile\s+)?["']?([^\]"']+?)["']?\s*\]""", path.read_text(), re.M))
    return names


def cli(region=REGION):
    """The aws command for the verify account: the ployz-verify profile when this host has one, else ambient credentials."""
    return ["aws", *(["--profile", PROFILE] if PROFILE in profiles() else []), "--region", region, "--output", "json"]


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
    if DISK_GIB and int(DISK_GIB) < BAKE_DISK_GIB:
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
    STATE.mkdir(parents=True, exist_ok=True, mode=0o700)
    cached = STATE / f"network-{region}.json"
    with (STATE / f"network-{region}.lock").open("a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        if cached.exists():
            net = json.loads(cached.read_text())
            if isinstance(ec2("describe-subnets", "--subnet-ids", *net["subnets"], *net["v6"], check=False, region=region), dict):
                return net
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
        zones = [zone["ZoneName"] for zone in ec2("describe-availability-zones", "--filters", "Name=zone-type,Values=availability-zone",
                                                  "Name=state,Values=available", region=region)["AvailabilityZones"]]
        prefix = v6.split("::")[0].rsplit(":", 1)
        found = {}
        for named, v6_only in [(NAME, False), (NAME + "-v6", True)]:
            subnets = ec2("describe-subnets", "--filters", f"Name=vpc-id,Values={vpc_id}", f"Name=tag:Name,Values={named}", region=region)["Subnets"]
            have = {subnet["AvailabilityZone"] for subnet in subnets}
            for index, zone in enumerate(zones):
                if zone in have:
                    continue
                subnet_v6 = f"{prefix[0]}:{int(prefix[1], 16) + (V6_ONLY_SUBNETS_FROM if v6_only else 0) + index:x}::/64"
                addressing = ["--ipv6-native"] if v6_only else ["--cidr-block", f"10.77.{index}.0/24"]
                subnet = ec2("create-subnet", "--vpc-id", vpc_id, "--availability-zone", zone, *addressing,
                             "--ipv6-cidr-block", subnet_v6, "--tag-specifications",
                             json.dumps([dict(ResourceType="subnet", Tags=tags({"Name": named}))]), region=region)["Subnet"]
                if not v6_only:
                    ec2("modify-subnet-attribute", "--subnet-id", subnet["SubnetId"], "--map-public-ip-on-launch", region=region)
                ec2("modify-subnet-attribute", "--subnet-id", subnet["SubnetId"], "--assign-ipv6-address-on-creation", region=region)
                subnets.append(subnet)
            found[named] = sorted(subnet["SubnetId"] for subnet in subnets)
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
        net = dict(subnets=found[NAME], v6=found[NAME + "-v6"], group=group)
        cached.write_text(json.dumps(net))
        return net


class Provider:
    # The image holds only Docker and cached ZFS packages, so each Machine runs the real installer.
    installs_per_run = True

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
        founder, *rest = self.run["machines"]
        if FOUNDER_TYPE == INSTANCE_TYPE:
            self.launch(self.run["machines"])
            return
        self.launch([founder], instance_type=FOUNDER_TYPE)
        if rest:
            self.launch(rest)

    def start(self, node):
        if not node.get("instance"):
            self.launch([node])
        self.wait_agent(node)

    def launch(self, nodes, image=None, ipv4=None, instance_type=INSTANCE_TYPE):
        net = self.state_.get("network") or network(self.region)
        ipv4 = self.state_.get("ipv4", True) if ipv4 is None else ipv4
        # A unit, not a one-off runcmd, so the deadline comes back after power_off's reboot; powering off terminates.
        ttl = (f"[Unit]\nAfter=systemd-logind.service\n[Service]\nType=oneshot\nExecStart=/sbin/shutdown -h +{TTL_MINUTES}\n"
               "[Install]\nWantedBy=multi-user.target\n")
        user_data = "#cloud-config\n" + json.dumps(dict(
            disable_root=False, ssh_authorized_keys=[bootstrap()],
            # Docker Hub allows an IPv6 /64 a few anonymous pulls an hour, and a run's Machines share one /64. cloud-init
            # writes this before Docker first starts.
            write_files=[dict(path="/etc/systemd/system/ployz-verify-ttl.service", content=ttl),
                         dict(path="/etc/docker/daemon.json", content=json.dumps({"registry-mirrors": ["https://mirror.gcr.io"]}))],
            runcmd=[["systemctl", "daemon-reload"], ["systemctl", "enable", "ployz-verify-ttl.service"],
                    ["systemctl", "restart", "ployz-verify-ttl.service"]]))
        labels = {RUN_TAG: self.run["id"], HOST_TAG: HOST, "Name": f"{NAME}-{self.run['id']}",
                  **{OWNER_TAG + key: value for key, value in self.run.get("owner", {}).items()}}
        specification = json.dumps([dict(ResourceType=kind, Tags=tags(labels)) for kind in ["instance", "volume"]])
        common = ["run-instances", "--image-id", image or self.run["image"], "--instance-type", instance_type,
                  "--security-group-ids", net["group"], "--user-data", user_data, "--tag-specifications", specification,
                  "--instance-initiated-shutdown-behavior", "terminate",
                  "--block-device-mappings", json.dumps([dict(DeviceName="/dev/sda1", Ebs=dict(
                      VolumeSize=BAKE_DISK_GIB if image else self.disk_gib(), VolumeType="gp3", DeleteOnTermination=True))])]
        if not ipv4:
            common += ["--ipv6-address-count", "1", "--metadata-options", "HttpEndpoint=enabled,HttpProtocolIpv6=enabled"]
        waiting, refusals, launched = list(nodes), [], []
        for market in [["--instance-market-options", "MarketType=spot"], []]:
            quota_may_fit = True
            for subnet in net["subnets"] if ipv4 else net["v6"]:
                count = len(waiting) if quota_may_fit else 0
                while count:
                    result = self.ec2(*common, "--subnet-id", subnet, *market, "--count", f"1:{count}", check=False)
                    if isinstance(result, dict):
                        for node, instance in zip(waiting, result["Instances"]):
                            node.update(instance=instance["InstanceId"], market="spot" if market else "on-demand")
                            launched.append(node)
                        waiting = waiting[len(result["Instances"]):]
                        count = len(waiting)
                        continue
                    refusal = result.stderr.decode(errors="replace").strip()
                    if not any(code in refusal for code in NO_CAPACITY + OVER_QUOTA):
                        raise RuntimeError(f"run-instances failed: {refusal}")
                    refusals.append(refusal)
                    # EC2 refuses a whole call over the spot quota, where short of capacity it launches what it can.
                    over = any(code in refusal for code in OVER_QUOTA)
                    quota_may_fit = not over or count > 1
                    count = count // 2 if over else 0
        if waiting:
            raise RuntimeError(f"{', '.join(node['name'] for node in waiting)}: no subnet had {instance_type} capacity "
                               "or quota, spot or on-demand:\n" + "\n".join(refusals))
        names = {node["instance"]: node for node in launched}
        self.ec2("wait", "instance-running", "--instance-ids", *names, timeout=600)
        with ThreadPoolExecutor(max_workers=len(launched)) as workers:
            list(workers.map(lambda node: self.ec2("create-tags", "--resources", node["instance"], "--tags", json.dumps(tags(
                {MACHINE_TAG: node["name"], "Name": f"{NAME}-{self.run['id']}-{node['name']}"}))), launched))
        found = self.ec2("describe-instances", "--instance-ids", *names)
        for instance in (instance for reservation in found["Reservations"] for instance in reservation["Instances"]):
            node = names[instance["InstanceId"]]
            node["ipv6"] = next((address["Ipv6Address"] for interface in instance["NetworkInterfaces"]
                                 for address in interface.get("Ipv6Addresses", [])), None)
            node["host"] = instance.get("PublicIpAddress") if ipv4 else node["ipv6"]
            if not node["host"] or not node["ipv6"]:
                raise RuntimeError(f"{node['name']}: {node['instance']} has no " + ("public IPv4 or " if ipv4 else "") + "IPv6 address")

    def checkout(self):
        return all(node.get("daemon", {}).get("source") == "checkout" for node in self.run["machines"])

    def public_ipv4(self):
        return IPV4 != "0" if IPV4 else not self.checkout()

    def disk_gib(self):
        if DISK_GIB:
            return int(DISK_GIB)
        return SMALL_DISK_GIB if self.checkout() else RELEASE_DISK_GIB

    def discard(self, name, why):
        print(f"{name}: terminating its instance: {why}", file=sys.stderr)
        ids = {instance["InstanceId"] for instance in self.owned(f"Name=tag:{MACHINE_TAG},Values={name}")}
        ids |= {node["instance"] for node in self.run["machines"] if node["name"] == name and node.get("instance")}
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
        self.commands(["ssh", *self.options(), "-O", "exit", "root@" + node["host"]], check=False)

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
                   for node in self.run["machines"] if node.get("host")]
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
        if not node.get("host"):
            # Teardown collects evidence from every Machine, including ones a failed up never launched.
            return subprocess.CompletedProcess(args, 255, b"", f"{node['name']} has no instance\n".encode())
        return self.commands(["ssh", *self.options(), "root@" + node["host"], shlex.join(args)], **kwargs)

    def push(self, node, source, destination):
        directory = os.path.dirname(destination)
        if os.path.getsize(source) < 1 << 20:
            with open(source, "rb") as content:
                self.exec(node, ["sh", "-ec", 'install -d "$1"; cat > "$2.push"; chmod 0755 "$2.push"; mv "$2.push" "$2"',
                                 "push", directory, destination], stdin=content, timeout=600)
            return
        self.exec(node, ["sh", "-ec", 'install -d "$1"; curl -fsS --retry 3 -K - | zstd -dqc > "$2.push"; chmod 0755 "$2.push"; mv "$2.push" "$2"',
                         "push", directory, destination], input=f'url = "{self.presigned_link(source)}"\n'.encode(), timeout=600)

    def bucket(self):
        account = json.loads(self.commands([*cli(self.region), "sts", "get-caller-identity"]).stdout)["Account"]
        bucket = f"{NAME}-{account}-{self.region}"
        s3 = [*cli(self.region), "s3api"]
        if self.commands([*s3, "head-bucket", "--bucket", bucket, "--expected-bucket-owner", account], check=False).returncode:
            self.commands([*s3, "create-bucket", "--bucket", bucket, "--create-bucket-configuration",
                           f"LocationConstraint={self.region}"])
        self.commands([*s3, "put-bucket-lifecycle-configuration", "--bucket", bucket, "--expected-bucket-owner", account,
                       "--lifecycle-configuration",
                       json.dumps(dict(Rules=[dict(ID="expire", Status="Enabled", Filter=dict(Prefix=""), Expiration=dict(Days=1))]))])
        self.state_["bucket"], self.state_["account"] = bucket, account
        return bucket

    def presigned_link(self, source):
        content = boat.compressed(source)
        key = f"binaries/{hashlib.sha256(content).hexdigest()}.zst"
        with UPLOADING:
            bucket = self.state_.get("bucket") or self.bucket()
            if key not in UPLOADED:
                s3 = [*cli(self.region), "s3api"]
                owner = ["--expected-bucket-owner", self.state_["account"]]
                if self.commands([*s3, "head-object", "--bucket", bucket, "--key", key, *owner], check=False).returncode:
                    with tempfile.NamedTemporaryFile() as staged:
                        staged.write(content)
                        staged.flush()
                        self.commands([*s3, "put-object", "--bucket", bucket, "--key", key, "--body", staged.name, *owner], timeout=600)
                UPLOADED.add(key)
        # The dual-stack endpoint answers IPv6-only Machines; the link signs its host, so it's named here.
        return subprocess.run([*cli(self.region), "s3", "presign", f"s3://{bucket}/{key}", "--expires-in", "3600",
                               "--endpoint-url", f"https://s3.dualstack.{self.region}.amazonaws.com"],
                              capture_output=True, check=True).stdout.decode().strip()

    def address(self, node):
        return node["ipv6"]

    def ssh(self, node):
        return f"root@[{node['host']}]" if ":" in node["host"] else "root@" + node["host"]

    def destroy(self):
        ids = [instance["InstanceId"] for instance in self.owned()]
        if ids:
            self.ec2("terminate-instances", "--instance-ids", *ids)

    def choose_addressing(self):
        self.state_["ipv4"] = self.public_ipv4()
        if not self.state_["ipv4"] and subprocess.run(["ip", "-6", "route", "get", "2600::"], capture_output=True).returncode:
            raise RuntimeError("This host has no IPv6 route, so it can't reach IPv6-only Machines; set PLOYZ_VERIFY_AWS_IPV4=1")

    def prepare(self):
        guest = self.core / "scripts" / "verify" / "prepare-aws.sh"
        base = json.loads(self.commands([*cli(self.region), "ssm", "get-parameter", "--name", BASE_IMAGE]).stdout)["Parameter"]["Value"]
        fingerprint = hashlib.sha256(guest.read_bytes() + base.encode()).hexdigest()[:12]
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
                bootstrap()
                bake.launch([node], image=base, ipv4=True)
                bake.wait_agent(node)
                bake.push(node, guest, "/opt/ployz-verify/prepare-aws.sh")
                bake.exec(node, ["bash", "/opt/ployz-verify/prepare-aws.sh"], timeout=1800)
                # A clone's cloud-init runs again for its own instance id; the bake's run must not leave a scheduled power-off.
                bake.exec(node, ["sh", "-ec", "rm -rf /opt/ployz-verify; shutdown -c; cloud-init clean --logs --seed; sync"])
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
