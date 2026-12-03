"""Exercise an installed Quaker binary on a native Windows or macOS runner."""
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import tempfile
import time
import traceback


def until(probe, description, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = probe()
        if value:
            return value
        time.sleep(0.2)
    raise AssertionError(f"Timed out waiting for {description}")


def verify(binary, root):
    env = os.environ.copy()
    if sys.platform == "win32":
        env["LOCALAPPDATA"] = str(root)
    else:
        env.update(HOME=str(root), TMPDIR=str(root))
    # Preserve the real Rust installation while isolating the application data.
    for key, folder in [("CARGO_HOME", ".cargo"), ("RUSTUP_HOME", ".rustup")]:
        env.setdefault(key, str(Path.home() / folder))

    def cli(*args):
        result = subprocess.run([binary, *args], env=env, capture_output=True, timeout=300)
        if result.returncode:
            raise RuntimeError(f"quaker {args[0]} exited {result.returncode}: {result.stderr.decode(errors='replace')}")
        return json.loads(result.stdout)

    project = root / "service with spaces"
    (project / "src").mkdir(parents=True)
    (project / "Cargo.toml").write_text('[package]\nname="quaker-smoke"\nversion="0.1.0"\nedition="2024"\n')
    (project / "src/main.rs").write_text(
        'fn main() { let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();'
        'println!("{}", listener.local_addr().unwrap().port());'
        'std::thread::sleep(std::time::Duration::from_secs(120)); }'
    )
    node = root / "node with spaces"
    node.mkdir()
    (node / "package.json").write_text(json.dumps({
        "name": "smoke", "scripts": {"dev": "node server.cjs"}
    }))
    (node / "server.cjs").write_text(
        'const s = require("node:net").createServer();'
        's.listen(0, "127.0.0.1", () => console.log(s.address().port));'
    )
    java = root / "java with spaces"
    sources = java / "src/main/java"
    sources.mkdir(parents=True)
    (java / "pom.xml").write_text("""<project><modelVersion>4.0.0</modelVersion>
      <groupId>dev.quaker.test</groupId><artifactId>smoke</artifactId><version>1</version>
      <properties><start-class>Smoke</start-class><maven.compiler.release>17</maven.compiler.release></properties>
      <build><plugins>
      <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
      <plugin><artifactId>maven-dependency-plugin</artifactId><version>3.7.1</version></plugin>
      </plugins></build></project>""")
    (sources / "Smoke.java").write_text(
        'public class Smoke { public static void main(String[] args) throws Exception {'
        'try (var s = new java.net.ServerSocket(0)) { System.out.println(s.getLocalPort());'
        'Thread.sleep(120000); } } }'
    )

    def verify_project(project):
        print(f"Testing project {project.name}", flush=True)
        config, = cli("import", str(project))
        run = cli("start", config["id"])
        try:
            def service_port():
                lines = cli("logs", run["id"])["text"].splitlines()
                return next((int(line) for line in lines if line.isdigit()), None)

            port = until(service_port, "service output")

            def observed():
                rows = cli("dashboard")["instances"]
                return any(row["run_id"] == run["id"] and row["pid"] and
                           any(p["port"] == port for p in row["listeners"]) for row in rows)

            until(observed, "service PID and TCP listener")
            with socket.create_connection(("127.0.0.1", port), timeout=3):
                pass
        finally:
            assert cli("stop", config["id"], run["id"])["status"] == "exited"
        assert cli("runs", config["id"])[0]["id"] == run["id"]
        cli("delete-run", config["id"], run["id"])
        assert cli("runs", config["id"]) == []
        # npm launches node through a script process. Stopping the run must
        # close the server in the descendant as well as its launcher.
        def port_closed():
            with socket.socket() as probe:
                probe.settimeout(1)
                return probe.connect_ex(("127.0.0.1", port)) != 0

        until(port_closed, "project and child processes to stop")

    # Exercise cold activation through the same CLI a user runs. Only terminate
    # the daemon created in this test's private profile.
    assert cli("check")["registered_projects"] == 0
    log = (root / "quaker/daemon.log").read_text(encoding="utf-8")
    pid = int(re.search(r"Quaker IPC v1: .* \(pid (\d+)\)", log)[1])
    try:
        for fixture in (project, node, java):
            verify_project(fixture)
    finally:
        os.kill(pid, signal.SIGTERM)
        if sys.platform == "win32":
            # TerminateProcess is asynchronous. Wait until the kernel releases
            # the daemon lock before removing the fixture or uninstalling the MSI.
            import msvcrt

            def released():
                with (root / "quaker/daemon.lock").open("r+b") as lock:
                    try:
                        msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
                    except OSError:
                        return False
                    return True

            until(released, "daemon shutdown")


if __name__ == "__main__":
    if os.environ.get("GITHUB_ACTIONS") == "true":
        sys.stdout.reconfigure(encoding="utf-8")
        sys.stderr.reconfigure(encoding="utf-8")
    if sys.platform not in {"darwin", "win32"}:
        raise SystemExit("This test needs a native macOS or Windows runner.")
    # Short private path fits the macOS sockaddr_un limit, including in CI.
    with tempfile.TemporaryDirectory(dir="/tmp" if sys.platform == "darwin" else None) as tmp:
        try:
            verify(Path(sys.argv[1]).resolve(strict=True), Path(tmp).resolve())
        except Exception:
            if os.environ.get("GITHUB_ACTIONS") == "true":
                detail = traceback.format_exc().replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
                print(f"::error title=Installed CLI verification failed::{detail}", flush=True)
            raise
