"""Exercise the released IPC shape using real Cargo builds in an isolated directory."""
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import time
import unittest


class CargoIPC(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="quaker-ipc-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.project = self.root / "project with spaces"
        (self.project / "src").mkdir(parents=True)
        (self.project / "Cargo.toml").write_text(
            '[package]\nname="ipc-test"\nversion="0.1.0"\nedition="2024"\n'
        )
        (self.project / "src/main.rs").write_text(
            'fn main() { for a in std::env::args().skip(1) { println!("{a}"); } '
            'eprintln!("test service started"); '
            'std::thread::sleep(std::time::Duration::from_secs(90)); }'
        )
        self.runtime = self.root / "runtime"
        self.runtime.mkdir(mode=0o700)
        # Keep Quaker's socket private while allowing systemctl to reach the
        # actual user manager's private socket in the systemd integration test.
        if os.getenv("QUAKER_TEST_SYSTEMD") == "1":
            session = Path(os.environ["XDG_RUNTIME_DIR"])
            for name in ("systemd", "bus"):
                (self.runtime / name).symlink_to(session / name)
        self.sock = self.runtime / "quaker/control.sock"
        self.launch_daemon()

    def launch_daemon(self):
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime),
                   XDG_STATE_HOME=str(self.root / "%n state"), CARGO_NET_OFFLINE="true")
        if "XDG_RUNTIME_DIR" in os.environ:
            env.setdefault("DBUS_SESSION_BUS_ADDRESS", "unix:path=" + os.environ["XDG_RUNTIME_DIR"] + "/bus")
        binary = Path(__file__).resolve().parents[1] / "target/debug/quakerd"
        self.daemon = subprocess.Popen([binary], env=env, stderr=subprocess.DEVNULL)
        self.addCleanup(self.end_daemon, self.daemon)
        for _ in range(100):
            self.assertIsNone(self.daemon.poll(), "daemon exited during startup")
            try:
                self.rpc("list")
                return
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(0.025)
        self.fail("IPC socket not ready")

    @staticmethod
    def end_daemon(child):
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=5)

    def rpc(self, method, **params):
        with socket.socket(socket.AF_UNIX) as client:
            client.settimeout(45)
            client.connect(str(self.sock))
            client.sendall(json.dumps(dict(version=1, method=method, params=params)).encode() + b"\n")
            with client.makefile("rb") as reader:
                return json.loads(reader.readline())

    def call(self, method, **params):
        reply = self.rpc(method, **params)
        if method == "start" and not reply["ok"]:
            history = self.rpc("runs", config_id=params["config_id"])["data"]
            if history:
                last = history[0]
                details = self.rpc("logs", run_id=last["id"], stream="build")
                self.fail(f"{reply}, run={last}, build={details}")
        self.assertTrue(reply["ok"], reply)
        return reply["data"]

    def test_import_and_failed_build(self):
        self.assertEqual(self.call("list"), [])
        cfg, = self.call("import", path=str(self.project))
        self.assertEqual(self.call("import", path=str(self.project)), [cfg])
        self.assertEqual(cfg["bin"], "ipc-test")
        args = ["--test", "two words"]
        self.assertEqual(self.call("configure", config_id=cfg["id"], args=args)["args"], args)
        (self.project / "src/main.rs").write_text('compile_error!("expected test failure");')
        err = self.rpc("start", config_id=cfg["id"])
        self.assertEqual(err["error"]["code"], "BUILD_FAILED")
        run, = self.call("runs", config_id=cfg["id"])
        self.assertEqual(run["status"], "failed")
        self.assertIn("expected test failure", self.call("logs", run_id=run["id"], stream="build")["text"])
        self.assertIsNone(self.call("list")[0]["current_run"])

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_launch_quaker_from_its_own_manifest(self):
        repo = Path(__file__).resolve().parents[1]
        cfg, = self.call("import", path=str(repo))
        self.call("configure", config_id=cfg["id"], args=["--version"])
        run = self.call("start", config_id=cfg["id"])
        for _ in range(50):
            if self.call("list")[0]["current_run"] is None:
                break
            time.sleep(.04)
        self.assertEqual(self.call("runs", config_id=cfg["id"])[0]["status"], "exited")
        output = self.call("logs", run_id=run["id"], stream="stdout")["text"]
        self.assertEqual(output.strip(), subprocess.check_output(
            [repo / "target/debug/quakerd", "--version"], text=True).strip())

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_managed_service_survives_reconnect(self):
        cfg, = self.call("import", path=str(self.project))
        args = ["two words", "$HOME", "%n"]
        self.call("configure", config_id=cfg["id"], args=args)
        run = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.assertEqual(run["status"], "running", run)
        for _ in range(50):
            text = self.call("logs", run_id=run["id"], stream="stdout")["text"]
            if text:
                break
            time.sleep(.04)
        self.assertEqual(text.splitlines(), args)
        self.assertIn("test service started", self.call("logs", run_id=run["id"], stream="stderr")["text"])
        self.end_daemon(self.daemon)
        self.launch_daemon()
        saved, = self.call("list")
        self.assertEqual(saved["current_run"]["id"], run["id"])
        self.assertEqual(saved["args"], args)
        self.assertEqual(self.call("start", config_id=cfg["id"])["id"], run["id"])
        err = self.rpc("stop", config_id=cfg["id"], run_id=cfg["id"])
        self.assertEqual(err["error"]["code"], "STALE_RUN")
        self.assertEqual(self.call("stop", config_id=cfg["id"], run_id=run["id"])["status"], "exited")
        self.assertIsNone(self.call("list")[0]["current_run"])
        self.assertEqual(self.call("logs", run_id=run["id"], stream="stdout")["text"], text)

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_reused_unit_name_does_not_stop_replacement(self):
        cfg, = self.call("import", path=str(self.project))
        run = self.call("start", config_id=cfg["id"])
        unit = f"quaker-{run['id']}.service"
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", unit],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        subprocess.run(["systemctl", "--user", "stop", unit], check=True)
        subprocess.run(["systemd-run", "--user", "--quiet", "--unit", unit,
                        "--service-type=exec", "--", "/usr/bin/sleep", "60"], check=True)
        reply = self.rpc("stop", config_id=cfg["id"], run_id=run["id"])
        self.assertEqual(reply["error"]["code"], "STALE_RUN")
        subprocess.run(["systemctl", "--user", "is-active", "--quiet", unit], check=True)


if __name__ == "__main__":
    unittest.main()
