"""Run under xvfb-run with the path to the built or unpacked quaker executable."""
import contextlib
import json
import os
from pathlib import Path
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time


def wait_for(check):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        result = check()
        if result:
            return result
        time.sleep(0.1)
    raise AssertionError(f"timeout waiting for {check.__name__}")


def main(binary):
    with tempfile.TemporaryDirectory() as tmp, contextlib.ExitStack() as cleanup:
        root = Path(tmp)
        runtime = root / "runtime"
        runtime.mkdir(mode=0o700)
        env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime), XDG_STATE_HOME=str(root / "state"),
                   XDG_SESSION_TYPE="x11", ZED_ALLOW_EMULATED_GPU="1")
        env.pop("WAYLAND_DISPLAY", None)
        sock = runtime / "quaker/control.sock"

        def peer():
            with socket.socket(socket.AF_UNIX) as conn:
                conn.settimeout(3)
                try:
                    conn.connect(str(sock))
                except (FileNotFoundError, ConnectionRefusedError):
                    return None
                cred = struct.Struct("3i")
                pid, uid, _ = cred.unpack(conn.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, cred.size))
                assert uid == os.getuid() and Path(f"/proc/{pid}/exe").samefile(binary)
                conn.sendall(b'{"version":1,"method":"list","params":{}}\n')
                with conn.makefile("rb") as reader:
                    assert json.loads(reader.readline()) == {"ok": True, "data": []}
                return pid

        def launch():
            proc = subprocess.Popen([binary], cwd=root, env=env)
            def close():
                if proc.poll() is None:
                    proc.terminate()
                proc.wait(timeout=5)
            cleanup.callback(close)
            return proc

        def windows():
            result = subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^Quaker$"],
                                    capture_output=True, text=True)
            return result.stdout.splitlines()

        # Simultaneous cold starts must converge on one GUI and one daemon.
        first, second = launch(), launch()
        pid = wait_for(peer)
        second.wait(timeout=5)
        assert second.returncode == 0
        pidfd = os.pidfd_open(pid)
        cleanup.callback(os.close, pidfd)
        cleanup.callback(signal.pidfd_send_signal, pidfd, signal.SIGTERM)
        wait_for(lambda: len(windows()) == 1)
        assert peer() == pid
        first.terminate()
        first.wait(timeout=5)
        assert peer() == pid
        launch()
        wait_for(lambda: len(windows()) == 1)
        assert peer() == pid
        assert (runtime / "quaker/daemon.log").read_text().count("Quaker IPC v1:") == 1
        print("OK: repeated launches reused one GUI and packaged daemon across GUI exit and warm reopen")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
