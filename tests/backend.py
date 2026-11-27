"""Exercise Quaker IPC using isolated projects, state, and real build tools."""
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
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime), XDG_CONFIG_HOME=str(self.root / "config"),
                   XDG_STATE_HOME=str(self.root / "%n state"), CARGO_NET_OFFLINE="true")
        if "XDG_RUNTIME_DIR" in os.environ:
            env.setdefault("DBUS_SESSION_BUS_ADDRESS", "unix:path=" + os.environ["XDG_RUNTIME_DIR"] + "/bus")
        binary = os.getenv("QUAKER_TEST_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quakerd"
        self.daemon = subprocess.Popen([binary, "--daemon"], env=env, stderr=subprocess.DEVNULL)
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

    def node_project(self, directory, scripts=None):
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "package.json").write_text(json.dumps({
            "name": "web-client", "scripts": scripts or {"dev": "node server.js"},
        }))
        (directory / "server.js").write_text(
            'console.log(JSON.stringify(process.argv.slice(2))); setInterval(() => {}, 1000);'
        )
        return directory

    def test_groups_discovery_and_mcp(self):
        src = self.root / "sources"
        web = self.node_project(src / "web")
        self.node_project(src / "node_modules" / "discard")
        self.node_project(src / "library", {"build": "echo building"})
        self.project.rename(src / "api")
        self.project = src / "api"
        (src / "cycle").symlink_to(src, target_is_directory=True)
        alias = self.root / "linked-api"
        alias.symlink_to(self.project, target_is_directory=True)
        api, = self.call("import", path=str(alias))
        frontend, = self.call("import", path=str(web))
        self.assertEqual(self.call("groups"), [])
        members = [api["project_id"], frontend["project_id"]]
        group = self.call("scan_group", path=str(src))
        self.assertCountEqual([p["id"] for p in group["projects"]], members)
        self.assertEqual(group, self.call("scan_group", path=str(src)))
        team = self.call("create_group", name="联调")
        gid = team["id"]
        err = self.rpc("add_to_group", group_id=gid, project_ids=[members[0], "missing"])
        self.assertEqual(err["error"]["code"], "NOT_FOUND")
        self.assertEqual(self.call("group", group_id=gid)["projects"], [])
        team = self.call("add_to_group", group_id=gid, project_ids=members + members)
        self.assertEqual(len(team["projects"]), 2)
        lookup_path = str(alias / "src/main.rs")
        ctx = self.call("resolve_path", path=lookup_path)
        self.assertEqual(ctx["projects"][0]["id"], members[0])
        self.assertCountEqual([g["id"] for g in ctx["groups"]], [gid, group["id"]])
        self.assertEqual(self.call("resolve_path", path=str(src))["groups"], [group])
        self.assertEqual(self.rpc("resolve_path", path=str(self.runtime))["error"]["code"], "NOT_FOUND")
        self.call("configure", config_id=api["id"], args=["private-test-value"])
        binary = os.getenv("QUAKER_TEST_MCP_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quakerd"
        messages = [
            {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                                                         "clientInfo": {"name": "integration", "version": "1"}}},
            {"method": "notifications/initialized"},
            {"id": 2, "method": "tools/list"},
            {"id": 3, "method": "tools/call", "params": {"name": "quaker_resolve_path", "arguments": {"path": lookup_path}}},
            {"id": 4, "method": "tools/call", "params": {"name": "quaker_group_projects", "arguments": {"group_id": gid}}},
            {"id": 5, "method": "tools/call", "params": {"name": "start", "arguments": {"config_id": api["id"]}}},
        ]
        proc = subprocess.run([binary, "mcp", "--stdio"], env=dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime)),
                              input="".join(json.dumps(dict(jsonrpc="2.0", **m)) + "\n" for m in messages),
                              text=True, capture_output=True, timeout=15, check=True)
        self.assertNotIn("private-test-value", proc.stdout)
        replies = [json.loads(line) for line in proc.stdout.splitlines()]
        self.assertEqual([r["id"] for r in replies], [1, 2, 3, 4, 5])
        self.assertEqual(len(replies[1]["result"]["tools"]), 2)
        self.assertEqual(replies[2]["result"]["structuredContent"], ctx)
        self.assertEqual(replies[3]["result"]["structuredContent"], team)
        self.assertEqual(replies[4]["error"]["code"], -32602)
        self.call("remove_from_group", group_id=gid, project_ids=[members[1]])
        self.end_daemon(self.daemon)
        self.launch_daemon()
        self.assertEqual(len(self.call("group", group_id=gid)["projects"]), 1)
        self.assertEqual(self.call("group", group_id=group["id"]), group)

    def test_partial_scan_and_empty_scan(self):
        broken = self.project / "broken"
        broken.mkdir()
        (broken / "package.json").write_text("{invalid")
        self.assertEqual(self.rpc("scan_group", path=str(broken))["error"]["code"], "INVALID")
        self.assertEqual(self.call("groups"), [])
        group = self.call("scan_group", path=str(self.project))
        self.assertEqual(len(group["projects"]), 1)
        self.assertEqual(group["warnings"][0]["path"], str(broken / "package.json"))
        self.assertEqual(self.rpc("import", path=str(broken))["error"]["code"], "INVALID")

    def test_declared_maven_entry_and_kotlin_boot(self):
        module = self.root / "kotlin"
        src = module / "src/main/kotlin/app"
        src.mkdir(parents=True)
        (module / "pom.xml").write_text("""<project xmlns="http://maven.apache.org/POM/4.0.0">
            <modelVersion>4.0.0</modelVersion><groupId>quaker.test</groupId><artifactId>kt</artifactId>
            <version>1</version><properties><entry>app.Tool</entry></properties>
            <build><plugins><plugin><artifactId>maven-jar-plugin</artifactId>
            <configuration><archive><manifest><mainClass>${entry}</mainClass></manifest></archive></configuration>
            </plugin></plugins></build></project>""")
        (src / "Boot.kt").write_text('@file:JvmName("Server")\npackage app\n@SpringBootApplication\n'
                                     'class Boot\nfun main(args: Array<String>) = runApplication<Boot>(*args)\n')
        configs = self.call("import", path=str(module))
        self.assertEqual([c["bin"] for c in configs], ["app.Server", "app.Tool"])
        self.assertEqual(configs[0]["project_id"], configs[1]["project_id"])

    def test_frontend_workspaces(self):
        root = self.root / "frontend"
        member = self.node_project(root / "apps" / "web", {"dev:test": "node server.js", "preview": "node server.js", "build": "echo build"})
        self.node_project(root / "apps" / "excluded")
        (root / "package.json").write_text(json.dumps({"private": True, "workspaces": {"packages": ["apps/*", "!apps/excluded"]}}))
        configs = self.call("import", path=str(root))
        self.assertEqual([c["bin"] for c in configs], ["dev:test", "preview"])
        self.assertTrue(all(c["root"] == str(member) for c in configs))
        (root / "package.json").unlink()
        (root / "pnpm-workspace.yaml").write_text("packages:\n  - apps/*\n  - '!apps/excluded'\n")
        self.assertEqual(self.call("import", path=str(root)), configs)

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires Maven, JDK and systemd user manager")
    def test_maven_reactor_spring_boot(self):
        root = self.root / "maven reactor"
        lib = root / "shared"
        app = root / "backend"
        for path in [lib, app]:
            (path / "src/main/java/example").mkdir(parents=True)
        parent = "<groupId>quaker.test</groupId><artifactId>reactor</artifactId><version>1</version>"
        (root / "pom.xml").write_text(f"""<project><modelVersion>4.0.0</modelVersion>{parent}<packaging>pom</packaging>
            <modules><module>shared</module><module>backend</module></modules>
            <properties><maven.compiler.release>17</maven.compiler.release></properties>
            <build><plugins>
            <plugin><artifactId>maven-compiler-plugin</artifactId><version>3.13.0</version></plugin>
            <plugin><artifactId>maven-dependency-plugin</artifactId><version>3.7.1</version></plugin>
            </plugins></build></project>""")
        prefix = f"<project><modelVersion>4.0.0</modelVersion><parent>{parent}</parent>"
        (lib / "pom.xml").write_text(prefix + "<artifactId>shared</artifactId></project>")
        (app / "pom.xml").write_text(prefix + """<artifactId>backend</artifactId><dependencies>
            <dependency><groupId>quaker.test</groupId><artifactId>shared</artifactId><version>1</version></dependency>
            <dependency><groupId>org.springframework.boot</groupId><artifactId>spring-boot-autoconfigure</artifactId>
            <version>3.5.7</version></dependency></dependencies></project>""")
        (lib / "src/main/java/example/Shared.java").write_text(
            'package example; public class Shared { public static String hello() {return "shared";} }')
        (app / "src/main/java/example/Boot.java").write_text("""package example;
import org.springframework.boot.SpringApplication;
import org.springframework.boot.autoconfigure.SpringBootApplication;
@SpringBootApplication
public class Boot {
    public static void main(String[] args) throws Exception {
        var ctx = SpringApplication.run(Boot.class, args);
        System.out.println(String.join("|", Shared.hello(), ctx.getEnvironment().getActiveProfiles()[0],
              args[0], System.getenv("QUAKER_APP_ENV"), System.getProperty("q.flag"),
              String.valueOf(Object.class.getModule().isOpen("java.lang", Boot.class.getModule()))));
        Thread.sleep(120000);
    }
}""")
        home = self.root / "config/jdock"
        home.mkdir(parents=True)
        (home / "config.toml").write_text(f"""[global]
profile = "dev"
jvm_args = ["-Dq.flag=jvm"]
app_args = ["two words"]
[programs."{app}"]
profile = "test"
[programs."{app}".env]
QUAKER_APP_ENV = "from module"
""")
        cfg, = self.call("import", path=str(root))
        self.assertEqual((cfg["kind"], cfg["bin"], cfg["root"]), ("maven", "example.Boot", str(root)))
        self.assertEqual(self.call("import", path=str(app)), [cfg])
        self.assertEqual(self.call("group", group_id=self.call("scan_group", path=str(root))["id"])["projects"][0]["id"], cfg["project_id"])
        run = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            text = self.call("logs", run_id=run["id"], stream="stdout")["text"]
            if "shared|test|two words|from module|jvm|true" in text:
                break
            time.sleep(.1)
        self.assertIn("shared|test|two words|from module|jvm|true", text + self.call("logs", run_id=run["id"], stream="stderr")["text"])
        self.assertEqual(self.call("stop", config_id=cfg["id"], run_id=run["id"])["status"], "exited")
        (lib / "src/main/java/example/Shared.java").write_text("invalid java")
        self.assertEqual(self.rpc("start", config_id=cfg["id"])["error"]["code"], "BUILD_FAILED")
        failed = self.call("runs", config_id=cfg["id"])[0]
        self.assertEqual(failed["status"], "failed")
        self.assertIn("Shared.java", self.call("logs", run_id=failed["id"], stream="build")["text"])

    def test_settings_inheritance(self):
        (self.project / "src/bin").mkdir()
        (self.project / "src/bin/extra.rs").write_text("fn main() {}")
        configs = self.call("import", path=str(self.project))
        first, second = configs
        project = first["project_id"]
        self.assertEqual(project, second["project_id"])
        self.call("type_configure", kind="cargo", args=["global"])
        self.assertEqual(self.call("type_settings", kind="cargo")["args"], ["global"])
        self.assertEqual(self.call("type_settings", kind="node")["args"], [])
        self.assertTrue(all(c["args"] == ["global"] for c in self.call("list")))
        self.call("project_configure", project_id=project, args=["project"])
        self.assertEqual(self.call("project_settings", project_id=project)["args"], ["project"])
        self.assertEqual(self.call("configure", config_id=first["id"], args=[])["args_source"], "target")
        self.call("type_configure", kind="cargo", args=["updated"])
        self.assertEqual([c["args"] for c in self.call("list")], [[], ["project"]])
        restored = self.call("configure", config_id=first["id"], args=None)
        self.assertEqual(restored["args"], ["project"])
        self.assertEqual(restored["args_source"], "project")
        self.call("project_configure", project_id=project, args=None)
        self.assertTrue(all(c["args"] == ["updated"] and c["args_source"] == "type" for c in self.call("list")))
        self.assertEqual(self.rpc("project_configure", project_id=project, args=["\x00"])["error"]["code"], "INVALID")

    def test_migrates_existing_cargo_history(self):
        import sqlite3
        self.end_daemon(self.daemon)
        path = self.root / "%n state/quaker/state.db"
        path.rename(path.with_suffix(".fresh"))
        with sqlite3.connect(path) as db:
            db.executescript("""
                CREATE TABLE configs (id TEXT PRIMARY KEY, root TEXT NOT NULL, package TEXT NOT NULL,
                    bin TEXT NOT NULL, manifest TEXT NOT NULL, args TEXT NOT NULL DEFAULT '[]', UNIQUE(root,package,bin));
                CREATE TABLE runs (id TEXT PRIMARY KEY, config_id TEXT NOT NULL REFERENCES configs(id),
                    status TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '', invocation TEXT);
                CREATE UNIQUE INDEX active_run ON runs(config_id) WHERE status NOT IN ('exited','failed');
            """)
            db.execute("INSERT INTO configs VALUES(?,?,?,?,?,?)",
                       ("saved", str(self.project), "ipc-test", "ipc-test", str(self.project / "Cargo.toml"), '["kept"]'))
            db.execute("INSERT INTO runs VALUES('old-run','saved','exited','finished',NULL)")
        self.launch_daemon()
        cfg, = self.call("import", path=str(self.project))
        self.assertEqual((cfg["id"], cfg["args"]), ("saved", ["kept"]))
        self.assertEqual(self.call("runs", config_id="saved")[0]["id"], "old-run")
        self.assertEqual(self.call("resolve_path", path=str(self.project))["projects"][0]["id"], cfg["project_id"])

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_node_group_member_launch(self):
        web = self.node_project(self.project / "web")
        group = self.call("scan_group", path=str(self.project))
        frontend, = [p for p in group["projects"] if p["kind"] == "node"]
        self.assertEqual(frontend["path"], str(web))
        args = ["two words", "$HOME", "%n", "--port=0"]
        self.call("type_configure", kind="node", args=args)
        cid = frontend["targets"][0]["config_id"]
        run = self.call("start", config_id=cid)
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            output = self.call("logs", run_id=run["id"], stream="stdout")["text"]
            if json.dumps(args, separators=(",", ":")) in output:
                break
            time.sleep(.04)
        self.assertIn(json.dumps(args, separators=(",", ":")), output)
        self.assertEqual(self.call("stop", config_id=cid, run_id=run["id"])["status"], "exited")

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
