#!/usr/bin/env python3
"""Helper commands must not wait on the caller's stdin: `incus launch` reads YAML from a non-terminal one."""

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import signal
import sys
import tempfile
import time
import unittest
import unittest.mock

sys.dont_write_bytecode = True
scripts = Path(__file__).resolve().parents[1]
loader = importlib.machinery.SourceFileLoader("verify_cluster", str(scripts / "verify-cluster"))
cluster = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(cluster)


class OpenStdin(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.commands = cluster.Commands(dict(manifest=str(Path(directory.name) / "cluster.json")))
        # An agent shell hands its children a pipe that never reaches EOF.
        read, write = os.pipe()
        saved = os.dup(0)
        os.dup2(read, 0)
        os.close(read)
        self.addCleanup(os.close, write)
        self.addCleanup(os.close, saved)
        self.addCleanup(os.dup2, saved, 0)

    def test_a_command_that_reads_stdin_sees_eof(self):
        result = self.commands(["cat"], timeout=5)
        self.assertEqual((result.returncode, result.stdout), (0, b""))

    def test_a_caller_can_still_send_input(self):
        self.assertEqual(self.commands(["cat"], input=b"yaml", timeout=5).stdout, b"yaml")


class Doctor(unittest.TestCase):
    def test_every_entry_must_agree_with_the_other_entries_and_the_kernel(self):
        nodes = [dict(name=i, machine_id=i, ssh=i, daemon=dict(source="checkout", version="1")) for i in "abc"]
        run = dict(machines=nodes, binaries={"ployzd": "hash"})
        views = {i: [dict(machine=dict(id=j, public_key=j.upper(), subnet=f"10.210.{n}.0/24"), membership="up")
                     for n, j in enumerate("abc")] for i in "abc"}
        peers = dict(a="C\nB", b="A\nC", c="B\nA")

        def cli(run, commands, args):
            return unittest.mock.Mock(stdout=json.dumps(dict(servers=views[args[2][-1]])))

        def inspect(node, args):
            name = node["name"]
            return unittest.mock.Mock(stdout=f"hash  /proc/1/exe\n1\n{name.upper()}\n{peers[name]}\n".encode())

        backend = unittest.mock.Mock(state=lambda node: "RUNNING", exec=inspect)
        with tempfile.TemporaryDirectory() as directory, unittest.mock.patch.object(cluster, "cli", cli), \
                unittest.mock.patch.object(cluster, "overdue_drains", return_value=[]):
            commands = unittest.mock.Mock(evidence=Path(directory))
            cluster.doctor(run, commands, backend)
            for wrong in ("A", "A\nC\nD", "A\nD"):
                with self.subTest(peers=wrong), self.assertRaises(RuntimeError):
                    peers["b"] = wrong
                    cluster.doctor(run, commands, backend)
            peers["b"] = "A\nC"
            for field, value in (("subnet", "10.210.9.0/24"), ("public_key", "D")):
                machine = views["c"][0]["machine"]
                original = machine[field]
                machine[field] = value
                with self.subTest(field=field), self.assertRaises(RuntimeError):
                    cluster.doctor(run, commands, backend)
                machine[field] = original
            views["a"].append(views["a"][0])
            with self.assertRaises(RuntimeError):
                cluster.doctor(run, commands, backend)


class Enrollment(unittest.TestCase):
    """`--json server add` prints its failure on stdout and leaves stderr empty."""

    def test_a_refused_enrollment_reports_the_printed_error(self):
        error = b'{"error":{"code":"conflict","message":"This Organization\'s Servers can\'t be reached."}}\n'
        result = cluster.subprocess.CompletedProcess([], 1, error, b"")
        with self.assertRaises(RuntimeError) as raised:
            cluster.enrolled(dict(name="machine-1"), result, "/evidence")
        self.assertIn("machine-1: enrollment failed:", str(raised.exception))
        self.assertIn("This Organization's Servers can't be reached.", str(raised.exception))

    def test_a_committed_enrollment_with_an_unavailable_follow_up_is_returned(self):
        response = dict(server=dict(machine=dict(id="m1")), follow_up_error=dict(code="unavailable"))
        result = cluster.subprocess.CompletedProcess([], 3, cluster.json.dumps(response).encode(), b"")
        self.assertEqual(cluster.enrolled(dict(name="machine-1"), result, "/evidence"), response)

    def test_a_pretty_printed_result_is_read_whole(self):
        response = dict(server=dict(machine=dict(id="m1")))
        result = cluster.subprocess.CompletedProcess([], 0, cluster.json.dumps(response, indent=2).encode(), b"")
        self.assertEqual(cluster.enrolled(dict(name="machine-1"), result, "/evidence"), response)

    def test_a_streamed_result_is_the_last_line(self):
        response = dict(server=dict(machine=dict(id="m1")))
        events = b'{"phase":"installing"}\n{"phase":"joining"}\n' + cluster.json.dumps(response).encode() + b"\n"
        result = cluster.subprocess.CompletedProcess([], 0, events, b"")
        self.assertEqual(cluster.enrolled(dict(name="machine-1"), result, "/evidence"), response)



class RuleBuilds(unittest.TestCase):
    """--rule-builds builds ployzd with verify-faults, and only a checkout daemon can carry it."""

    def build(self, cached, cargo_args=""):
        """cluster.build for a rule-builds run whose cache holds `cached`: what it fetched and each cargo command."""
        artifacts = cluster.artifacts
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            fetched, built = [], []

            def fetch(found, destination):
                fetched.append((found.kind, found.extra))
                if found.kind not in cached:
                    return None
                (destination / found.kind).write_bytes(b"cached")
                return dict(revision="cached")

            def harness_build(args, commands, **kwargs):
                built.append(args)
                for name in ("ployz", "ployzd"):
                    output = root / "target" / (artifacts.cross_target(name) or "") / "debug"
                    output.mkdir(parents=True, exist_ok=True)
                    (output / name).write_bytes(name.encode())

            def commands(args, **kwargs):
                stdout = json.dumps(dict(target_directory=str(root / "target"))).encode() if args[1] == "metadata" else b"head\n"
                return cluster.subprocess.CompletedProcess(args, 0, stdout, b"")
            key = lambda kind, extra="": artifacts.Key(kind, "0" * 32, {}, extra)  # noqa: E731
            run = dict(manifest=str(root / "run" / "cluster.json"), rule_builds=True, timings={})
            with unittest.mock.patch.dict(os.environ, {"PLOYZ_VERIFY_CARGO_ARGS": cargo_args}), \
                 unittest.mock.patch.object(artifacts, "key", key), \
                 unittest.mock.patch.object(artifacts, "fetch", fetch), \
                 unittest.mock.patch.object(artifacts, "harness_build", harness_build), \
                 unittest.mock.patch.object(artifacts, "store"), \
                 contextlib.redirect_stderr(io.StringIO()):
                cluster.build(run, commands, daemon="checkout")
        return fetched, built

    def test_a_cached_daemon_rebuilds_only_the_cli_without_the_daemon_feature(self):
        fetched, built = self.build(cached={"ployzd"})
        self.assertIn(("ployzd", "--features ployzd/verify-faults"), fetched)
        self.assertEqual(len(built), 1)
        self.assertIn("ployz", built[0])
        self.assertNotIn("ployzd", built[0])
        self.assertFalse([arg for arg in built[0] if "verify-faults" in arg], built[0])

    def test_each_binary_gets_only_its_own_features_from_the_documented_setting(self):
        _, built = self.build(cached=set(), cargo_args="--features ployz/verify-faults,ployzd/verify-faults")
        features = {args[args.index("-p") + 1]: [arg for arg in args if "verify-faults" in arg] for args in built}
        self.assertEqual(features, {"ployz": ["ployz/verify-faults"],
                                    "ployzd": ["ployzd/verify-faults", "ployzd/verify-faults"]})

    def test_any_daemon_but_the_checkout_is_refused_before_it_is_fetched(self):
        run = dict(rule_builds=True, timings={}, machines=[dict(name="machine-1"), dict(name="machine-2")])
        for specs in (["main"], ["machine-2=v0.3.1"], ["0.3.1"]):
            with self.subTest(specs=specs), \
                 unittest.mock.patch.object(cluster.releases, "resolve") as resolve, \
                 self.assertRaisesRegex(RuntimeError, "--rule-builds needs --daemon checkout"):
                cluster.select_daemons(run, None, specs, default="checkout")
            resolve.assert_not_called()


class PublicIp(unittest.TestCase):
    """A Server's public IP is the address the internet reaches it on, or none."""

    def test_a_private_address_reports_none(self):
        for address in ("10.115.0.12", "192.168.122.48", "fd00::5"):
            self.assertEqual(cluster.public_ip(address), "none", address)


class EnrollPublicIp(unittest.TestCase):
    """Enrollment gives a Boat Server its IPv6 as the public IP, through Cloud too, and leaves a private address none."""

    def enroll(self, address, cloud, help_text=b"--cluster-name <NAME>", release=None):
        calls = []

        def cli(run, commands, args, **kwargs):
            if args[-1] == "--help":
                return cluster.subprocess.CompletedProcess(args, 0, help_text, b"")
            calls.append(args)
            added = cluster.json.dumps(dict(server=dict(machine=dict(id="m1")))).encode()
            return cluster.subprocess.CompletedProcess(args, 0, added, b"")
        run = dict(cloud=dict(url="http://localhost:3000"), passkey_choice=["--no-passkeys"]) if cloud else dict(cli=release)
        node = dict(name="machine-1", ssh="root@203.0.113.1:22", address=address, endpoint=cluster.endpoint(address))
        with unittest.mock.patch.object(cluster, "cli", cli):
            cluster.enroll(run, unittest.mock.Mock(evidence="/evidence"), node, Path("/private"))
        return calls

    def public_ip_flag(self, args):
        return args[args.index("--public-ip") + 1]

    def test_a_standalone_boat_server_enrolls_with_its_ipv6(self):
        calls = self.enroll("2001:41d0:8:829c:100::30", cloud=False)
        self.assertEqual(len(calls), 1)
        self.assertEqual(calls[0][1:3], ["server", "add"])
        self.assertEqual(self.public_ip_flag(calls[0]), "2001:41d0:8:829c:100::30")

    def test_a_cloud_boat_server_sets_its_ipv6_after_enrolling(self):
        calls = self.enroll("2001:41d0:8:829c:100::30", cloud=True)
        self.assertEqual([args[1:3] for args in calls], [["server", "add"], ["server", "set"]])
        self.assertIn("--no-passkeys", calls[0])
        self.assertEqual(calls[1], ["--json", "server", "set", "m1", "--public-ip", "2001:41d0:8:829c:100::30"])

    def test_a_standalone_founder_names_its_cluster_only_when_the_cli_takes_a_name(self):
        named = self.enroll("10.115.0.12", cloud=False, release="0.4.0-beta.6")
        self.assertEqual(named[0][named[0].index("--cluster-name") + 1], "verify")
        unnamed = self.enroll("10.115.0.12", cloud=False, help_text=b"--name <NAME>", release="0.3.19")
        self.assertNotIn("--cluster-name", unnamed[0])

    def test_a_private_address_enrolls_with_no_public_ip_and_sets_none(self):
        for cloud in (False, True):
            calls = self.enroll("10.115.0.12", cloud=cloud)
            self.assertEqual(len(calls), 1, cloud)
            self.assertEqual(self.public_ip_flag(calls[0]), "none")


class Add(unittest.TestCase):
    """add boots and enrolls one more Machine under a name no earlier add used."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.run_ = dict(manifest=str(Path(directory.name) / "cluster.json"), provider="boat", timings={},
                         machines=[dict(name=f"machine-{index}", daemon=dict(source="checkout", version="0.4.0"))
                                   for index in (1, 2)])
        cluster.save(self.run_)
        self.backend = unittest.mock.Mock()

    def add(self, provision):
        with unittest.mock.patch.object(cluster.boat, "boat_json"), \
             unittest.mock.patch.object(cluster.boat, "shortfalls", return_value=[]), \
             unittest.mock.patch.object(cluster, "provision", side_effect=provision), \
             unittest.mock.patch.object(cluster, "require_reachable"), \
             unittest.mock.patch.object(cluster, "enroll"), \
             unittest.mock.patch.object(cluster, "wait_ready"), \
             contextlib.redirect_stdout(io.StringIO()) as printed, contextlib.redirect_stderr(io.StringIO()):
            cluster.add(self.run_, unittest.mock.Mock(evidence="/evidence"), self.backend, None)
        return printed.getvalue()

    def test_a_failed_add_removes_its_guest_and_the_next_add_takes_a_new_name(self):
        with self.assertRaises(RuntimeError):
            self.add(RuntimeError("boat new failed"))
        self.backend.discard.assert_called_once_with("machine-3", "add failed")
        self.assertEqual([node["name"] for node in self.run_["machines"]], ["machine-1", "machine-2"])
        self.assertEqual(self.add(None), "machine-4\n")
        saved = cluster.json.loads(Path(self.run_["manifest"]).read_text())
        self.assertEqual([node["name"] for node in saved["machines"]], ["machine-1", "machine-2", "machine-4"])
        self.assertEqual(saved["machines"][2]["daemon"], self.run_["machines"][0]["daemon"])

    def test_the_new_machine_is_ready_once_it_lists_itself_up_while_a_peer_is_down(self):
        listing = cluster.json.dumps(dict(servers=[dict(machine=dict(id="m1"), membership="down"),
                                                   dict(machine=dict(id="m3"), membership="up")])).encode()
        node = dict(name="machine-3", ssh="root@203.0.113.3:22", machine_id="m3")
        with unittest.mock.patch.object(cluster, "cli", return_value=cluster.subprocess.CompletedProcess([], 3, listing, b"")):
            cluster.joined({}, unittest.mock.Mock(evidence="/evidence"), node, 1)

    def test_roles_enroll_the_server_with_only_those_roles(self):
        calls = []

        def cli(run, commands, args, **kwargs):
            if args[-1] == "--help":
                return cluster.subprocess.CompletedProcess(args, 0, b"", b"")
            calls.append(args)
            added = cluster.json.dumps(dict(server=dict(machine=dict(id="m3")))).encode()
            return cluster.subprocess.CompletedProcess(args, 0, added, b"")
        node = dict(name="machine-3", ssh="root@203.0.113.1:22", address="10.0.0.3", endpoint="10.0.0.3:51820")
        with unittest.mock.patch.object(cluster, "cli", cli):
            cluster.enroll({}, unittest.mock.Mock(evidence="/evidence"), node, Path("/private"), {"ingress"})
        self.assertEqual(calls[0][-3:], ["--accepts-builds=false", "--accepts-services=false", "--accepts-ingress=true"])


class CloudCredentials(unittest.TestCase):
    """On a --cloud run, `cli` is the seeded owner's signed-in device and holds no token."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "private").mkdir()
        self.run_ = dict(manifest=str(root / "cluster.json"), cloud=dict(url="http://localhost:1", organization="ada"))

    def test_the_cli_is_the_device_and_holds_no_token(self):
        with unittest.mock.patch.dict(os.environ, PLOYZ_KEY="ambient"):
            _, environment, _ = cluster.cli_environment(self.run_)
        self.assertNotIn("PLOYZ_KEY", environment)
        self.assertEqual(environment["PLOYZ_CONFIG"], str(cluster.device_config(self.run_)))
        self.assertEqual(environment["PLOYZ_CLOUD_URL"], "http://localhost:1")


class RunState(unittest.TestCase):
    """A run that up never finished, or down never finished, accepts only down."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.manifest = Path(directory.name).resolve() / "cluster.json"

    def write(self, state):
        # A killed up leaves its Machines without address or ssh.
        cluster.save(dict(root=str(cluster.CORE), manifest=str(self.manifest), id="t1", provider="boat", state=state,
                          timings={}, machines=[dict(name="machine-1")]))

    def main(self, *argv, backend=None):
        provider = (unittest.mock.Mock(return_value=backend) if backend else
                    unittest.mock.Mock(side_effect=AssertionError("provider reached")))
        with unittest.mock.patch.object(sys, "argv", ["verify-cluster", *argv]), \
             unittest.mock.patch.object(cluster, "provider", provider):
            return cluster.main()

    def test_a_run_left_starting_or_tearing_down_refuses_every_command_but_down(self):
        manifest = str(self.manifest)
        for state in ("starting", "tearing-down"):
            self.write(state)
            for argv in (["exec", manifest, "machine-1", "--", "true"], ["cli", manifest, "--", "server", "ls"],
                         ["power", "on", manifest, "machine-1"], ["doctor", manifest], ["update", manifest]):
                with self.subTest(state=state, action=argv[0]), self.assertRaisesRegex(RuntimeError, state):
                    self.main(*argv)

    def test_down_removes_a_run_left_starting(self):
        def hung(signum, frame):
            raise TimeoutError("down hung")
        self.addCleanup(signal.signal, signal.SIGALRM, signal.signal(signal.SIGALRM, hung))
        self.addCleanup(signal.alarm, 0)
        self.write("starting")
        signal.alarm(10)
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(self.main("down", "--wait", str(self.manifest), backend=unittest.mock.Mock()), 0)
        self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")

    def test_down_returns_before_a_slow_removal_and_holds_the_run_until_it_ends(self):
        self.write("ready")
        removing = self.manifest.with_name("removing")
        removing.touch()

        def destroy():
            while removing.exists():
                time.sleep(0.02)
        with contextlib.redirect_stdout(io.StringIO()) as said:
            self.assertEqual(self.main("down", str(self.manifest), backend=unittest.mock.Mock(destroy=destroy)), 0)
            self.assertIn("in the background", said.getvalue())
            self.assertEqual(cluster.removal(dict(manifest=str(self.manifest))), "removing")
            removing.unlink()
            unused = unittest.mock.Mock()
            self.assertEqual(self.main("down", "--wait", str(self.manifest), backend=unused), 0)
        unused.destroy.assert_not_called()
        self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")

    def test_a_failed_background_removal_is_logged_listed_and_retried_by_down(self):
        self.write("ready")
        with contextlib.redirect_stdout(io.StringIO()):
            self.main("down", str(self.manifest), backend=unittest.mock.Mock(destroy=unittest.mock.Mock(side_effect=RuntimeError("no Boat"))))
            os.wait()
            self.assertIn("no Boat", (self.manifest.parent / "evidence" / "down.log").read_text())
            self.assertEqual(cluster.removal(dict(manifest=str(self.manifest))), "removal failed")
            self.main("down", "--wait", str(self.manifest), backend=unittest.mock.Mock())
        self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")

    def test_a_down_during_up_leaves_nothing_up_made(self):
        core = self.manifest.parent
        sandboxes = set()
        backend = unittest.mock.Mock()
        backend.create.side_effect = lambda: sandboxes.add("machine-1")
        backend.destroy.side_effect = sandboxes.clear
        downs = []

        def concurrent_down_then_failure(run, *args, **kwargs):
            try:
                downs.append(self.main("down", run["manifest"], backend=backend))
            except RuntimeError as error:
                downs.append(str(error))
            backend.create()
            raise RuntimeError("boot failed")
        args = cluster.argparse.Namespace(provider="boat", machines=1, memory=None, disk=None, bare=False, rule_builds=False,
                                          distro=cluster.boat.DISTROS[0], cloud=False, cloud_attach=False, daemon=None)
        with unittest.mock.patch.object(cluster, "CORE", core), \
             unittest.mock.patch.object(cluster, "preflight"), \
             unittest.mock.patch.object(cluster.host, "owner", return_value={}), \
             unittest.mock.patch.object(cluster, "provider", return_value=backend), \
             unittest.mock.patch.object(cluster, "select_daemons", side_effect=concurrent_down_then_failure), \
             contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()), \
             self.assertRaises(RuntimeError):
            cluster.up(args)
        self.assertEqual(sandboxes, set())
        self.assertEqual(downs, ["Another up, update or teardown is using this run"])
        manifest, = (core / ".verify").glob("*/cluster.json")
        self.assertEqual(json.loads(manifest.read_text())["state"], "removed")

    def write_unknown(self, state):
        self.write(state)
        if state is None:
            run = json.loads(self.manifest.read_text())
            del run["state"]
            cluster.save(run)

    def test_a_run_with_an_unknown_state_refuses_every_command_but_down(self):
        for state, named in (("bogus", "'bogus'"), (None, "None")):
            with self.subTest(state=state):
                self.write_unknown(state)
                with self.assertRaisesRegex(RuntimeError, f"state {named} is unknown"):
                    self.main("doctor", str(self.manifest))
                with contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(self.main("down", "--wait", str(self.manifest), backend=unittest.mock.Mock()), 0)
                self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")

    def reap(self, *found, backend):
        args = cluster.argparse.Namespace(runs=[run["id"] for run in found], older_than=24, force=True, yes=True)
        row = dict(run="", age="", machines="", ram="", owner="", checkout="")
        output = io.StringIO()
        with unittest.mock.patch.object(cluster, "host_runs", return_value=list(found)), \
             unittest.mock.patch.object(cluster.host, "verdict", return_value=(True, "old")), \
             unittest.mock.patch.object(cluster, "describe", side_effect=lambda found, now: dict(row, run=found["id"])), \
             unittest.mock.patch.object(cluster, "provider", return_value=backend), \
             contextlib.redirect_stdout(output):
            cluster.reap(args)
        return {line.split()[0]: line.split()[1] for line in output.getvalue().splitlines()[1:]}

    def found(self, manifest, id="t1"):
        return dict(id=id, provider="boat", owner=dict(manifest=str(manifest)), machines=[dict(name="machine-1")])

    def test_reap_destroys_what_a_removed_run_still_holds(self):
        # A Boat key that may not delete a sandbox stops it, and teardown still ends removed.
        self.write("removed")
        backend = unittest.mock.Mock()
        self.assertEqual(self.reap(self.found(self.manifest), backend=backend), {"t1": "removed"})
        backend.destroy.assert_called_once()
        self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")

    def test_reap_removes_a_run_with_an_unknown_state(self):
        for state in ("bogus", None):
            with self.subTest(state=state):
                self.write_unknown(state)
                backend = unittest.mock.Mock()
                self.assertEqual(self.reap(self.found(self.manifest), backend=backend), {"t1": "removed"})
                backend.destroy.assert_called_once()
                self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")

    def test_one_unreadable_manifest_does_not_stop_reap(self):
        broken = self.manifest.with_name("broken.json")
        broken.write_text("{")
        self.write("ready")
        backend = unittest.mock.Mock()
        rows = self.reap(self.found(broken, id="t0"), self.found(self.manifest), backend=backend)
        self.assertEqual(rows, {"t0": "failed", "t1": "removed"})
        self.assertEqual(json.loads(self.manifest.read_text())["state"], "removed")


class Wait(unittest.TestCase):
    def attempts(self, *results):
        left = iter(results)
        return lambda seconds: cluster.subprocess.CompletedProcess([], *next(left))

    def test_it_ends_on_the_first_success_whose_output_matches(self):
        # A failing command that prints the wanted text, then a success without it, are both still waiting.
        attempt = self.attempts((1, b"ready", b""), (0, b"starting", b""), (0, b"ready", b""), (0, b"never read", b""))
        result, _, met = cluster.wait_until(attempt, cluster.re.compile("ready").search, 30)
        self.assertEqual((result.stdout, met), (b"ready", True))

    def test_it_gives_up_at_the_deadline_with_the_last_output(self):
        result, _, met = cluster.wait_until(lambda left: cluster.subprocess.CompletedProcess([], 0, b"starting", b""),
                                            cluster.re.compile("ready").search, 0.2)
        self.assertEqual((result.stdout, met), (b"starting", False))


class AwsLaunch(unittest.TestCase):
    def test_a_spot_quota_spills_the_rest_to_on_demand_without_asking_every_zone(self):
        aws = sys.modules["aws"] if "aws" in sys.modules else __import__("aws")
        spot_left, calls, ids = [5], [], iter(range(100))

        def run(argv, **kwargs):
            if "run-instances" not in argv:
                found = [dict(InstanceId=item, NetworkInterfaces=[dict(Ipv6Addresses=[dict(Ipv6Address=f"2001:db8::{item[2:]}")])])
                         for item in argv[argv.index("--instance-ids") + 1:]] if "describe-instances" in argv else []
                return cluster.subprocess.CompletedProcess(argv, 0, json.dumps(dict(Reservations=[dict(Instances=found)])).encode(), b"")
            spot, want = "MarketType=spot" in argv, int(argv[argv.index("--count") + 1].split(":")[1])
            calls.append(("spot" if spot else "on-demand", argv[argv.index("--subnet-id") + 1], want))
            if spot and want > spot_left[0]:
                return cluster.subprocess.CompletedProcess(argv, 254, b"", b"(MaxSpotInstanceCountExceeded) Max spot instance count exceeded")
            spot_left[0] -= want if spot else 0
            return cluster.subprocess.CompletedProcess(argv, 0, json.dumps(dict(Instances=[
                dict(InstanceId=f"i-{next(ids)}") for _ in range(want)])).encode(), b"")

        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        run_ = dict(id="r", image="ami-1", manifest=str(Path(directory.name) / "cluster.json"),
                    provider_state=dict(region="eu-north-1", ipv4=False, network=dict(subnets=["a"], v6=["x", "y", "z"], group="g")),
                    machines=[dict(name=f"machine-{index}", daemon=dict(source="checkout")) for index in range(1, 8)])
        with unittest.mock.patch.object(aws, "cli", return_value=["aws"]), unittest.mock.patch.object(aws, "bootstrap", return_value="key"):
            aws.Provider(run_, run, scripts).launch(run_["machines"])
        self.assertEqual([node["market"] for node in run_["machines"]], ["spot"] * 5 + ["on-demand"] * 2)
        self.assertEqual(calls, [("spot", "x", 7), ("spot", "x", 3), ("spot", "x", 4), ("spot", "x", 2), ("spot", "x", 2),
                                 ("spot", "x", 1), ("on-demand", "x", 2)])
        self.assertTrue(all(node["host"].startswith("2001:db8::") for node in run_["machines"]))


if __name__ == "__main__":
    unittest.main()
