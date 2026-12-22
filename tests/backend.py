"""Exercise Quaker IPC using isolated projects, state, and real build tools."""
import json
import os
import shlex
import shutil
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

    def launch_daemon(self, **overrides):
        env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime), XDG_CONFIG_HOME=str(self.root / "config"),
                   XDG_STATE_HOME=str(self.root / "%n state"), CARGO_NET_OFFLINE="true")
        if "XDG_RUNTIME_DIR" in os.environ:
            env.setdefault("DBUS_SESSION_BUS_ADDRESS", "unix:path=" + os.environ["XDG_RUNTIME_DIR"] + "/bus")
        binary = os.getenv("QUAKER_TEST_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        env.update(overrides)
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

    def test_groups_discovery_and_ai_queries(self):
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
        cli = os.getenv("QUAKER_TEST_CLI_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        cli_env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime))
        for command, expected in (
            (["resolve-path", lookup_path], ctx),
            (["group-projects", gid], team),
            (["groups"], self.call("groups")),
            (["projects"], self.call("projects")),
            (["list"], self.call("list")),
            (["status", api["id"]], {"config": self.call("list")[0], "instance": None}),
            (["check"], {"registered_projects": 2}),
        ):
            proc = subprocess.run([cli, *command], env=cli_env, text=True, capture_output=True, timeout=15, check=True)
            self.assertEqual(proc.stderr, "")
            if command[0] in ("resolve-path", "group-projects", "check"):
                self.assertNotIn("private-test-value", proc.stdout)
            self.assertEqual(json.loads(proc.stdout), expected)
        skill_home = self.root / "skill-home"
        skill_env = dict(cli_env, HOME=str(skill_home))
        skill_file = skill_home / ".agents/skills/quaker/SKILL.md"
        self.assertEqual(
            json.loads(subprocess.check_output([cli, "skill", "status"], env=skill_env, text=True))["status"],
            "not_installed",
        )
        installed = json.loads(subprocess.check_output([cli, "skill", "install"], env=skill_env, text=True))
        self.assertEqual(installed["action"], "installed")
        self.assertEqual(
            json.loads(subprocess.check_output([cli, "skill", "status"], env=skill_env, text=True))["status"],
            "installed",
        )
        skill_file.write_text("stale skill")
        self.assertEqual(
            json.loads(subprocess.check_output([cli, "skill", "status"], env=skill_env, text=True))["status"],
            "update_available",
        )
        updated = json.loads(subprocess.check_output([cli, "skill", "install"], env=skill_env, text=True))
        self.assertEqual(updated["action"], "updated")
        self.assertEqual(skill_file.read_text(), subprocess.check_output([cli, "skill"], env=skill_env, text=True))

        # CLI settings configuration (--, --empty, --inherit)
        configured = json.loads(subprocess.check_output(
            [cli, "configure", api["id"], "--", "--cli-flag", "two words"], env=cli_env, text=True
        ))
        self.assertEqual(configured["args"], ["--cli-flag", "two words"])
        emptied = json.loads(subprocess.check_output(
            [cli, "configure", api["id"], "--empty"], env=cli_env, text=True
        ))
        self.assertEqual(emptied["args"], [])
        inherited = json.loads(subprocess.check_output(
            [cli, "configure", api["id"], "--inherit"], env=cli_env, text=True
        ))
        self.assertEqual(inherited["args_source"], "default")
        subprocess.run(
            [cli, "configure", api["id"], "--", "private-test-value"],
            env=cli_env, text=True, check=True, capture_output=True,
        )
        missing = subprocess.run([cli, "resolve-path", str(self.runtime)], env=cli_env, text=True,
                                 capture_output=True, timeout=15)
        self.assertNotEqual(missing.returncode, 0)
        self.assertEqual(missing.stdout, "")
        self.assertIn("NOT_FOUND", missing.stderr)
        binary = os.getenv("QUAKER_TEST_MCP_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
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
        self.assertEqual(len(replies[1]["result"]["tools"]), 20)
        self.assertEqual(replies[2]["result"]["structuredContent"], ctx)
        self.assertEqual(replies[3]["result"]["structuredContent"], team)
        self.assertEqual(replies[4]["error"]["code"], -32602)

        ext_messages = [
            {"id": 1, "method": "initialize", "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                                                         "clientInfo": {"name": "integration", "version": "1"}}},
            {"method": "notifications/initialized"},
            {"id": 2, "method": "tools/call", "params": {"name": "quaker_workspace", "arguments": {}}},
            {"id": 3, "method": "tools/call", "params": {"name": "quaker_status", "arguments": {"config_id": api["id"]}}},
            {"id": 4, "method": "tools/call", "params": {"name": "quaker_log_retention"}},
            {"id": 5, "method": "tools/call", "params": {"name": "quaker_configure", "arguments": {
                "scope": "target", "target_id": api["id"], "mode": "set", "args": ["--mcp-configured"]
            }}},
        ]
        ext_proc = subprocess.run([binary, "stdio"], env=dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime)),
                                  input="".join(json.dumps(dict(jsonrpc="2.0", **m)) + "\n" for m in ext_messages),
                                  text=True, capture_output=True, timeout=15, check=True)
        ext_replies = [json.loads(line) for line in ext_proc.stdout.splitlines()]
        self.assertEqual([r["id"] for r in ext_replies], [1, 2, 3, 4, 5])
        self.assertEqual(len(ext_replies[1]["result"]["structuredContent"]["projects"]), 2)
        self.assertEqual(ext_replies[2]["result"]["structuredContent"]["config"]["id"], api["id"])
        self.assertIsNone(ext_replies[2]["result"]["structuredContent"]["instance"])
        self.assertIn("policy", ext_replies[3]["result"]["structuredContent"])
        self.assertEqual(ext_replies[4]["result"]["structuredContent"]["args"], ["--mcp-configured"])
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

    def test_maven_jvm_settings_inheritance(self):
        module = self.root / "maven module"
        module.mkdir()
        (module / "pom.xml").write_text("""<project><modelVersion>4.0.0</modelVersion>
            <groupId>quaker.test</groupId><artifactId>module</artifactId><version>1</version>
            <properties><start-class>app.Main</start-class></properties></project>""")
        config, = self.call("import", path=str(module))
        project = config["project_id"]
        entry = config["id"]
        self.call("type_configure", kind="maven", args=["--app=global"])
        self.call("type_configure", kind="maven", argument_kind="jvm", args=["-Xmx512m"])
        self.assertEqual(self.call("type_settings", kind="maven", argument_kind="jvm")["args"], ["-Xmx512m"])
        scoped = self.call("list")[0]
        self.assertEqual((scoped["args"], scoped["jvm_args"], scoped["jvm_args_source"]),
                         (["--app=global"], ["-Xmx512m"], "type"))

        self.call("project_configure", project_id=project, argument_kind="jvm", args=["-Xmx768m"])
        self.assertEqual(self.call("project_settings", project_id=project, argument_kind="jvm")["args"], ["-Xmx768m"])
        scoped = self.call("configure", config_id=entry, argument_kind="jvm", args=[])
        self.assertEqual((scoped["jvm_args"], scoped["jvm_args_source"]), ([], "target"))
        invalid = self.rpc("configure", config_id=entry, argument_kind="jvm", args=["--add-opens"])
        self.assertEqual(invalid["error"]["code"], "INVALID")
        self.assertEqual(self.call("list")[0], scoped)
        self.assertEqual(self.rpc("type_settings", kind="cargo", argument_kind="jvm")["error"]["code"], "INVALID")

        self.end_daemon(self.daemon)
        self.launch_daemon()
        self.assertEqual(self.call("list")[0], scoped)
        scoped = self.call("configure", config_id=entry, argument_kind="jvm", args=None)
        self.assertEqual((scoped["jvm_args"], scoped["jvm_args_source"]), (["-Xmx768m"], "project"))
        self.call("project_configure", project_id=project, argument_kind="jvm", args=None)
        self.call("type_configure", kind="maven", argument_kind="jvm", args=None)
        scoped = self.call("list")[0]
        self.assertEqual((scoped["args"], scoped["jvm_args"], scoped["jvm_args_source"]),
                         (["--app=global"], [], "default"))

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
              String.valueOf(Object.class.getModule().isOpen("java.util.regex", Boot.class.getModule())),
              String.valueOf(Object.class.getModule().isOpen("java.lang", Boot.class.getModule()))));
        Thread.sleep(120000);
    }
}""")
        home = self.root / "config/quaker"
        home.mkdir(parents=True)
        (home / "maven.toml").write_text(f"""[global]
profile = "dev"
[programs."{app}"]
profile = "test"
[programs."{app}".env]
QUAKER_APP_ENV = "from module"
""")
        cfg, = self.call("import", path=str(root))
        self.assertEqual((cfg["kind"], cfg["bin"], cfg["root"]), ("maven", "example.Boot", str(root)))
        self.assertEqual(self.call("import", path=str(app)), [cfg])
        self.assertEqual(self.call("group", group_id=self.call("scan_group", path=str(root))["id"])["projects"][0]["id"], cfg["project_id"])
        self.call("type_configure", kind="maven", args=["two words"])
        self.call("project_configure", project_id=cfg["project_id"], argument_kind="jvm",
                  args=["-Dq.flag=jvm value", "--add-opens", "java.base/java.util.regex=ALL-UNNAMED"])
        run = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        expected = "shared|test|two words|from module|jvm value|true|false"
        for _ in range(100):
            text = self.call("logs", run_id=run["id"], stream="stdout")["text"]
            if expected in text:
                break
            time.sleep(.1)
        self.assertIn(expected, text + self.call("logs", run_id=run["id"], stream="stderr")["text"])
        self.assertEqual(self.call("stop", config_id=cfg["id"], run_id=run["id"])["status"], "exited")
        (lib / "src/main/java/example/Shared.java").write_text("invalid java")
        self.assertEqual(self.rpc("start", config_id=cfg["id"])["error"]["code"], "BUILD_FAILED")
        failed = self.call("runs", config_id=cfg["id"])[0]
        self.assertEqual(failed["status"], "failed")
        self.assertIn("Shared.java", self.call("logs", run_id=failed["id"], stream="build")["text"])

    def test_maven_runner_selection_and_missing_mvnd(self):
        module = self.root / "runner project"
        module.mkdir()
        (module / "pom.xml").write_text(
            "<project><artifactId>app</artifactId><properties>"
            "<start-class>sample.Main</start-class></properties></project>"
        )
        tools = self.root / "runner-bin"
        tools.mkdir()
        jdk = self.root / "jdk"
        (jdk / "bin").mkdir(parents=True)
        (jdk / "bin/java").touch()
        self.end_daemon(self.daemon)
        self.launch_daemon(PATH=str(tools), JAVA_HOME=str(jdk))
        self.call("env_configure", scan_user_managers=False, toggle_env=["mvnd", True])
        cfg, = self.call("import", path=str(module))
        wrapper = module / "mvnw"
        daemon = tools / "mvnd"
        for executable in (wrapper, daemon):
            executable.write_text(
                '#!/bin/sh\nif [ "$1" = "--version" ]; then echo "mvnd 1.0.6"; exit 0; fi\n'
                'echo "$0 $*"\nexit 1\n'
            )
            executable.chmod(0o755)
        settings = self.root / "config/quaker/maven.toml"
        for config, expected in [
            ("", wrapper),
            ('[global]\nrunner="mvnd"\n', daemon),
            (f'[global]\nrunner="mvnd"\n[programs."{module}"]\nrunner="auto"\n', wrapper),
        ]:
            settings.write_text(config)
            result = self.rpc("start", config_id=cfg["id"])
            self.assertEqual(result["error"]["code"], "BUILD_FAILED")
            run = self.call("runs", config_id=cfg["id"])[0]
            log = self.call("logs", run_id=run["id"], stream="build")["text"]
            self.assertIn(str(expected), log)
            self.assertEqual("-T1" in log, expected == daemon)
            self.assertIn("compile dependency:build-classpath", log)

        settings.write_text(f'[programs."{module}"]\nrunner="mvnd"\n')
        daemon.unlink()
        result = self.rpc("start", config_id=cfg["id"])
        self.assertEqual(result["error"]["code"], "TOOLCHAIN_MISSING")
        self.assertIn("[mvnd]", result["error"]["message"])
        snapshot = self.call("env_check", refresh=True)
        by_id = {item["id"]: item for item in snapshot["environments"]}
        self.assertEqual(by_id["mvnd"]["related_projects"], 1)
        self.assertEqual(by_id["maven"]["related_projects"], 0)
        issues = [i["env_id"] for i in snapshot["project_issues"]]
        self.assertIn("mvnd", issues)
        self.assertNotIn("maven", issues)

    def test_maven_resolution_uses_project_java_home(self):
        project = self.root / "local-jdk"
        project.mkdir()
        (project / "pom.xml").write_text(
            "<project><artifactId>app</artifactId><properties>"
            "<start-class>example.Main</start-class></properties></project>"
        )
        cfg, = self.call("import", path=str(project))
        jdk = self.root / "configured jdk"
        (jdk / "bin").mkdir(parents=True)
        (jdk / "bin/java").touch()
        self.call("maven_build_configure", project_id=cfg["project_id"],
                  change={"setting": "java_home", "value": str(jdk)})
        self.end_daemon(self.daemon)
        tools = self.root / "mvn-bin"
        tools.mkdir()
        mvn = tools / "mvn"
        mvn.write_text(
            '#!/bin/sh\n'
            f'[ "$JAVA_HOME" = {shlex.quote(str(jdk))} ] || exit 2\n'
            'if [ "$1" = "-version" ]; then exit 1; fi\n'
            'echo "build with configured JDK"; exit 1\n'
        )
        mvn.chmod(0o755)
        self.launch_daemon(PATH=str(tools), JAVA_HOME=str(self.root / "unconfigured"))
        self.call("env_configure", scan_user_managers=False)
        result = self.rpc("start", config_id=cfg["id"])
        self.assertEqual(result["error"]["code"], "BUILD_FAILED")
        run, = self.call("runs", config_id=cfg["id"])
        self.assertIn("build with configured JDK", self.call("logs", run_id=run["id"], stream="build")["text"])

    def test_graphical_maven_preferences_apply_to_build_and_preserve_existing_settings(self):
        module = self.root / "module"
        module.mkdir()
        pom = '<project><artifactId>app</artifactId><properties><start-class>example.Main</start-class></properties></project>'
        (module / "pom.xml").write_text(pom)
        cfg, = self.call("import", path=str(module))
        scope = {"project_id": cfg["project_id"]}
        wrapper = module / "mvnw"
        wrapper.write_text('#!/bin/sh\nprintf "%s\\n" "$@" "$MODULE_ENV" "$JAVA_HOME"\nexit 1\n')
        wrapper.chmod(0o755)
        config = self.root / "config/quaker/maven.toml"
        config.parent.mkdir(parents=True, exist_ok=True)
        jdk = self.root / "jdk"
        (jdk / "bin").mkdir(parents=True)
        (jdk / "bin/java").touch()
        config.write_text(f'# existing settings\n[global]\nprofile="demo"\njava_home="{jdk}"\n[global.env]\nAPP_KEY="private-value"\n')

        def change(setting, value, **target):
            return self.call("maven_build_configure", change={"setting": setting, "value": value}, **target)

        def build_log():
            result = self.rpc("start", config_id=cfg["id"])
            self.assertEqual(result["error"]["code"], "BUILD_FAILED")
            run = self.call("runs", config_id=cfg["id"])[0]
            return self.call("logs", run_id=run["id"], stream="build")["text"]

        change("runner", "mvnd")
        change("kotlin_incremental", "on")
        change("kotlin_daemon", "off")
        change("runner", "auto", **scope)
        self.assertIn("-Dkotlin.compiler.incremental=true", build_log())
        change("kotlin_incremental", "project", **scope)
        change("kotlin_daemon", "on", **scope)
        log = build_log()
        self.assertNotIn("kotlin.compiler.incremental", log)
        self.assertIn("-Dkotlin.compiler.daemon=true", log)
        change("kotlin_daemon", None, **scope)
        self.assertIn("-Dkotlin.compiler.daemon=false", build_log())
        view = self.call("maven_build_settings", **scope)
        self.assertEqual(view["global"]["runner"], "mvnd")
        self.assertEqual(view["local"]["kotlin_incremental"], "project")
        self.assertIsNone(view["local"]["kotlin_daemon"])
        self.assertEqual(view["global"]["env_keys"], ["APP_KEY"])
        self.assertEqual(view["global"]["java_home"], str(jdk))
        self.assertEqual(view["global"]["profile"], "demo")
        change("profile", "staging", **scope)
        change("java_home", str(jdk), **scope)
        change("env", {"key": "MODULE_ENV", "value": "global-env"})
        change("env", {"key": "MODULE_ENV", "value": "module-env"}, **scope)
        log = build_log()
        self.assertIn("-Dprofiles.active=staging", log)
        self.assertIn("module-env", log)
        self.assertIn(str(jdk), log)
        change("profile", None, **scope)
        change("java_home", None, **scope)
        change("env", {"key": "MODULE_ENV", "value": None}, **scope)
        log = build_log()
        self.assertIn("-Dprofiles.active=demo", log)
        self.assertIn("global-env", log)
        before = config.read_text()
        for setting, value in [("env", {"key": "JAVA_HOME", "value": "secret"}),
                               ("env", {"key": "A=B", "value": "secret"}),
                               ("profile", " "), ("java_home", "relative")]:
            result = self.rpc("maven_build_configure", change={"setting": setting, "value": value}, **scope)
            self.assertIn("error", result)
        self.assertEqual(config.read_text(), before)
        self.assertNotIn("private-value", str(view))
        self.assertIn('APP_KEY="private-value"', config.read_text())
        self.assertIn("# existing settings", config.read_text())
        self.assertEqual((module / "pom.xml").read_text(), pom)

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
        self.assertEqual(self.call("type_configure", kind="cargo", args=[]),
                         {"kind": "cargo", "args": [], "configured": True})
        self.assertTrue(all(c["args"] == [] and c["args_source"] == "type" for c in self.call("list")))
        self.call("type_configure", kind="cargo", args=None)
        self.assertEqual(self.call("type_settings", kind="cargo"), {"kind": "cargo", "args": [], "configured": False})
        self.assertTrue(all(c["args"] == [] and c["args_source"] == "default" for c in self.call("list")))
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
        self.assertEqual(self.rpc("delete_run", config_id=cid, run_id=run["id"])["error"]["code"], "BUSY")
        self.assertEqual(self.call("runs", config_id=cid)[0]["status"], "running")
        self.assertEqual(self.call("stop", config_id=cid, run_id=run["id"])["status"], "exited")
        self.assertFalse(self.call("delete_run", config_id=cid, run_id=run["id"])["cleanup_pending"])
        self.assertEqual(self.call("runs", config_id=cid), [])

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager and npm")
    def test_runtime_dashboard_tracks_child_listeners_and_resources(self):
        web = self.node_project(self.root / "web", {"dev": "python3 listener.py"})
        (web / "listener.py").write_text(
            "import json, socket, time\n"
            "tcp = socket.socket()\n"
            "tcp.bind(('127.0.0.1', 0))\n"
            "tcp.listen()\n"
            "udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)\n"
            "udp.bind(('127.0.0.1', 0))\n"
            "ports = [[tcp.getsockname()[1], 'TCP', '127.0.0.1'], [udp.getsockname()[1], 'UDP', '127.0.0.1']]\n"
            "if socket.has_ipv6:\n"
            "    try:\n"
            "        tcp6 = socket.socket(socket.AF_INET6)\n"
            "        tcp6.bind(('::1', 0))\n"
            "        tcp6.listen()\n"
            "        ports.append([tcp6.getsockname()[1], 'TCP', '::1'])\n"
            "    except OSError:\n"
            "        pass\n"
            "buffer = bytearray(16 * 1024 * 1024)\n"
            "print(json.dumps(ports), flush=True)\n"
            "until = time.monotonic() + 90\n"
            "while time.monotonic() < until: sum(buffer[:65536])\n"
        )
        cfg, = self.call("import", path=str(web))
        self.assertEqual(self.call("runtime_dashboard")["instances"], [])
        run = self.call("start", config_id=cfg["id"])
        unit = f"quaker-{run['id']}.service"
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", unit],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        def sample():
            snapshot = self.call("runtime_dashboard")
            self.assertLess(abs(time.time() * 1000 - snapshot["sampled_at"]), 5000)
            return snapshot["instances"][0]

        for _ in range(100):
            output = self.call("logs", run_id=run["id"], stream="stdout")["text"]
            if any(line.startswith("[[") for line in output.splitlines()):
                break
            time.sleep(.04)
        ports = json.loads(next(line for line in output.splitlines() if line.startswith("[[")))
        row = sample()
        self.assertTrue(row["listeners_complete"], row)
        self.assertCountEqual(row["listeners"], [
            {"protocol": protocol, "port": port, "address": address}
            for port, protocol, address in ports
        ])
        self.assertEqual((row["config_id"], row["run_id"], row["status"]), (cfg["id"], run["id"], "running"))
        self.assertGreater(row["processes"], 1)
        self.assertGreater(row["pid"], 0)
        self.assertGreater(row["cpu_usec"], 0)
        self.assertGreater(row["memory_bytes"], 16 * 1024 * 1024)
        self.assertIsNone(row["cpu_percent"])
        time.sleep(.25)
        adjacent = sample()
        self.assertGreater(adjacent["cpu_percent"], 0)
        self.assertGreater(adjacent["cpu_usec"], row["cpu_usec"])

        before = self.call("runtime_dashboard")["interfaces"]["lo"]["rx"]
        with socket.create_connection(("127.0.0.1", ports[0][0]), timeout=3):
            pass
        self.assertGreater(self.call("runtime_dashboard")["interfaces"]["lo"]["rx"], before)
        self.call("stop", config_id=cfg["id"], run_id=run["id"])
        self.assertEqual(self.call("runtime_dashboard")["instances"], [])
        restarted = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{restarted['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        fresh = sample()
        self.assertNotEqual(fresh["run_id"], run["id"])
        self.assertIsNone(fresh["cpu_percent"])
        self.call("stop", config_id=cfg["id"], run_id=restarted["id"])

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
        self.assertEqual(self.rpc("start", config_id=cfg["id"])["error"]["code"], "BUILD_FAILED")
        other, _ = self.call("runs", config_id=cfg["id"])
        foreign, = self.call("import", path=str(self.node_project(self.root / "web")))
        self.assertEqual(self.rpc("delete_run", config_id=foreign["id"], run_id=run["id"])["error"]["code"], "NOT_FOUND")

        state = self.root / "%n state" / "quaker"
        runs = state / "runs"
        staged = state / "pending-run-deletions"
        previous_logs = (runs / run["id"] / "build").read_text()
        self.assertEqual(self.call("delete_run", config_id=cfg["id"], run_id=run["id"]),
                         {"run_id": run["id"], "cleanup_pending": False})
        self.assertFalse((runs / run["id"]).exists())
        self.assertEqual(self.rpc("logs", run_id=run["id"], stream="build")["error"]["code"], "NOT_FOUND")
        self.assertEqual(self.rpc("delete_run", config_id=cfg["id"], run_id=run["id"])["error"]["code"], "NOT_FOUND")
        self.assertEqual(self.call("runs", config_id=cfg["id"]), [other])

        self.end_daemon(self.daemon)
        # Exercise recovery on either side of the DB commit using real build output.
        (runs / other["id"]).rename(staged / other["id"])
        (staged / run["id"]).mkdir()
        (staged / run["id"] / "build").write_text(previous_logs)
        self.launch_daemon()
        self.assertEqual(list(staged.iterdir()), [])
        self.assertIn("expected test failure", self.call("logs", run_id=other["id"], stream="build")["text"])

    def test_delete_runs_batch_and_rollback(self):
        import sqlite3
        from concurrent.futures import ThreadPoolExecutor

        failure = 'compile_error!("batch history test");'
        (self.project / "src/main.rs").write_text(failure)
        (self.project / "src/bin").mkdir()
        (self.project / "src/bin/other.rs").write_text(failure)
        cfg, other = self.call("import", path=str(self.project))
        for config in [cfg, cfg, cfg, other]:
            self.assertEqual(self.rpc("start", config_id=config["id"])["error"]["code"], "BUILD_FAILED")
        cid = cfg["id"]
        history = self.call("runs", config_id=cid)
        kept, first, second = history
        foreign, = self.call("runs", config_id=other["id"])
        selected = [first["id"], second["id"]]

        for ids, scope, code in [
            ([], cid, "INVALID"), (selected + [" "], cid, "INVALID"),
            (selected + ["../runs"], cid, "INVALID"), (selected + [None], cid, "INVALID"),
            (selected + [foreign["id"]], cid, "NOT_FOUND"), (selected, "missing-config", "NOT_FOUND"),
        ]:
            with self.subTest(ids=ids, scope=scope):
                self.assertEqual(self.rpc("delete_runs", config_id=scope, run_ids=ids)["error"]["code"], code)
        state = self.root / "%n state/quaker"
        staged = state / "pending-run-deletions"
        collision = staged / second["id"]
        collision.touch()
        self.assertEqual(self.rpc("delete_runs", config_id=cid, run_ids=selected)["error"]["code"], "SYSTEM")
        collision.unlink()
        # Force COMMIT to fail after all selected log directories have been staged.
        with sqlite3.connect(state / "state.db") as db:
            db.execute("CREATE TABLE test_hold (id TEXT REFERENCES runs(id) DEFERRABLE INITIALLY DEFERRED)")
            db.execute("INSERT INTO test_hold VALUES (?)", (first["id"],))
        self.assertEqual(self.rpc("delete_runs", config_id=cid, run_ids=selected)["error"]["code"], "INTERNAL")
        with sqlite3.connect(state / "state.db") as db:
            db.execute("DROP TABLE test_hold")
        self.assertEqual(list(staged.iterdir()), [])
        self.assertEqual(self.call("runs", config_id=cid), history)
        for run_id in selected:
            self.assertIn("batch history test", self.call("logs", run_id=run_id, stream="build")["text"])
            self.assertTrue((state / "runs" / run_id / "build").is_file())

        request = dict(config_id=cid, run_ids=selected + [first["id"], "missing-run"])
        with ThreadPoolExecutor(max_workers=2) as pool:
            futures = [pool.submit(self.rpc, "delete_runs", **request) for _ in range(2)]
            replies = [future.result() for future in futures]
        counts = []
        for reply in replies:
            if reply["ok"]:
                self.assertFalse(reply["data"]["cleanup_pending"])
                counts.append(reply["data"]["deleted_count"])
            else:
                self.assertEqual(reply["error"]["code"], "BUSY")
        self.assertEqual(sum(counts), 2)
        self.assertIn(2, counts)
        self.assertEqual(self.call("delete_runs", **request), {"deleted_count": 0, "cleanup_pending": False})
        self.end_daemon(self.daemon)
        self.launch_daemon()
        self.assertEqual(self.call("runs", config_id=cid), [kept])
        self.assertEqual(self.call("runs", config_id=other["id"]), [foreign])
        for run_id in selected:
            self.assertFalse((state / "runs" / run_id).exists())
            self.assertEqual(self.rpc("logs", run_id=run_id, stream="build")["error"]["code"], "NOT_FOUND")
        for run in [kept, foreign]:
            self.assertIn("batch history test", self.call("logs", run_id=run["id"], stream="build")["text"])

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_delete_runs_preserves_active_instance(self):
        cfg, = self.call("import", path=str(self.project))
        cid = cfg["id"]
        first = self.call("start", config_id=cid)
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{first['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.call("stop", config_id=cid, run_id=first["id"])
        active = self.call("start", config_id=cid)
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{active['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        before = self.call("runs", config_id=cid)
        reply = self.rpc("delete_runs", config_id=cid, run_ids=[first["id"], active["id"]])
        self.assertEqual(reply["error"]["code"], "BUSY")
        self.assertEqual(self.call("runs", config_id=cid), before)
        self.assertEqual(self.call("delete_runs", config_id=cid, run_ids=[first["id"]])["deleted_count"], 1)
        remaining, = self.call("runs", config_id=cid)
        self.assertEqual((remaining["id"], remaining["status"]), (active["id"], "running"))
        self.assertIn("test service started", self.call("logs", run_id=active["id"], stream="stderr")["text"])

    def test_delete_project_cleans_configs_groups_runs_and_preserves_sources(self):
        import sqlite3

        failure = 'compile_error!("delete project history test");'
        (self.project / "src/main.rs").write_text(failure)
        (self.project / "src/bin").mkdir()
        (self.project / "src/bin/worker.rs").write_text(failure)
        web = self.node_project(self.root / "web-keep")

        cfg_a, cfg_b = self.call("import", path=str(self.project))
        web_cfg, = self.call("import", path=str(web))
        pid = cfg_a["project_id"]
        self.assertEqual(pid, cfg_b["project_id"])

        group = self.call("create_group", name="全栈组", project_ids=[pid, web_cfg["project_id"]])
        self.call("project_configure", project_id=pid, args=["--proj-arg"])
        self.call("configure", config_id=cfg_a["id"], args=["--target-arg"])

        for cid in (cfg_a["id"], cfg_b["id"]):
            self.assertEqual(self.rpc("start", config_id=cid)["error"]["code"], "BUILD_FAILED")
        run_a, = self.call("runs", config_id=cfg_a["id"])
        run_b, = self.call("runs", config_id=cfg_b["id"])

        self.assertEqual(self.rpc("delete_project", project_id="  ")["error"]["code"], "INVALID")
        self.assertEqual(
            self.rpc("delete_project", project_id=pid, extra=True)["error"]["code"],
            "INVALID",
        )
        self.assertEqual(
            self.rpc("delete_project", project_id="missing-project")["error"]["code"],
            "NOT_FOUND",
        )

        state = self.root / "%n state/quaker"
        staged = state / "pending-run-deletions"
        with sqlite3.connect(state / "state.db") as db:
            db.execute("CREATE TABLE test_hold_proj (id TEXT REFERENCES projects(id) DEFERRABLE INITIALLY DEFERRED)")
            db.execute("INSERT INTO test_hold_proj VALUES (?)", (pid,))
        self.assertEqual(self.rpc("delete_project", project_id=pid)["error"]["code"], "INTERNAL")
        with sqlite3.connect(state / "state.db") as db:
            db.execute("DROP TABLE test_hold_proj")
        self.assertEqual(list(staged.iterdir()), [])
        for run in (run_a, run_b):
            self.assertTrue((state / "runs" / run["id"] / "build").is_file())

        cli = os.getenv("QUAKER_TEST_CLI_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        cli_env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime))
        deleted = json.loads(
            subprocess.check_output([cli, "delete-project", pid], env=cli_env, text=True)
        )
        self.assertEqual(
            deleted,
            {
                "project_id": pid,
                "deleted_configs": 2,
                "deleted_runs": 2,
                "cleanup_pending": False,
            },
        )
        self.assertEqual(self.rpc("delete_project", project_id=pid)["error"]["code"], "NOT_FOUND")
        self.assertEqual([p["id"] for p in self.call("projects")], [web_cfg["project_id"]])
        self.assertEqual([c["id"] for c in self.call("list")], [web_cfg["id"]])
        self.assertEqual(
            [p["id"] for p in self.call("group", group_id=group["id"])["projects"]],
            [web_cfg["project_id"]],
        )
        self.assertEqual(self.rpc("resolve_path", path=str(self.project))["error"]["code"], "NOT_FOUND")
        for run in (run_a, run_b):
            self.assertFalse((state / "runs" / run["id"]).exists())
            self.assertEqual(
                self.rpc("logs", run_id=run["id"], stream="build")["error"]["code"],
                "NOT_FOUND",
            )
        # Disk source files must remain untouched.
        self.assertTrue((self.project / "Cargo.toml").is_file())
        self.assertTrue((self.project / "src/main.rs").is_file())

        self.end_daemon(self.daemon)
        self.launch_daemon()
        self.assertEqual([p["id"] for p in self.call("projects")], [web_cfg["project_id"]])
        reimported_a, _ = self.call("import", path=str(self.project))
        self.assertEqual(reimported_a["args"], [])
        self.assertEqual(reimported_a["args_source"], "default")

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_delete_project_rejects_active_instance(self):
        cfg, = self.call("import", path=str(self.project))
        pid = cfg["project_id"]
        active = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{active['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        reply = self.rpc("delete_project", project_id=pid)
        self.assertEqual(reply["error"]["code"], "BUSY")
        self.assertEqual([p["id"] for p in self.call("projects")], [pid])
        self.assertEqual(self.call("list")[0]["current_run"]["id"], active["id"])

        self.call("stop", config_id=cfg["id"], run_id=active["id"])
        deleted = self.call("delete_project", project_id=pid)
        self.assertEqual((deleted["deleted_configs"], deleted["deleted_runs"]), (1, 1))
        self.assertEqual(self.call("projects"), [])
        self.assertEqual(self.call("list"), [])

    def test_stacks_crud_env_merge_and_project_delete_cleanup(self):
        web = self.node_project(self.root / "stack-web")
        api, = self.call("import", path=str(self.project))
        frontend, = self.call("import", path=str(web))

        # Key-level env merge across type -> project -> target
        self.call("type_configure", kind="cargo", argument_kind="env", args=["A=type", "B=type"])
        self.call("project_configure", project_id=api["project_id"], argument_kind="env", args=["B=project", "C=project"])
        updated_api = self.call("configure", config_id=api["id"], argument_kind="env", args=["C=target"])
        self.assertEqual(updated_api["env"], ["A=type", "B=project", "C=target"])
        self.assertEqual(updated_api["env_source"], "target")
        self.assertEqual(
            self.rpc("configure", config_id=api["id"], argument_kind="env", args=["INVALID_NO_EQ"])["error"]["code"],
            "INVALID",
        )

        # Create stack via CLI & verify CRUD + persistence
        cli = os.getenv("QUAKER_TEST_CLI_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        cli_env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime))
        created = json.loads(subprocess.check_output(
            [cli, "create-stack", "全栈编排", "--desc", "前后端联调", "--config", api["id"], "--config", frontend["id"], "--env", "B=stack", "--env", "EXTRA=1"],
            env=cli_env, text=True,
        ))
        self.assertEqual(created["name"], "全栈编排")
        self.assertEqual([i["config_id"] for i in created["items"]], [api["id"], frontend["id"]])
        self.assertEqual(len(created["env"]), 2)

        updated = self.call(
            "update_stack",
            stack_id=created["id"],
            items=[{"config_id": frontend["id"], "enabled": True}, {"config_id": api["id"], "enabled": False}],
            env=[{"key": "B", "value": "stack-v2", "enabled": True}],
        )
        self.assertEqual([i["config_id"] for i in updated["items"]], [frontend["id"], api["id"]])
        self.assertFalse(updated["items"][1]["enabled"])
        self.assertNotEqual(updated["env_fingerprint"], created["env_fingerprint"])

        self.end_daemon(self.daemon)
        self.launch_daemon()
        reloaded, = self.call("stacks")
        self.assertEqual(reloaded["id"], created["id"])
        self.assertEqual(reloaded["env_fingerprint"], updated["env_fingerprint"])

        # Deleting a project cleans its stack_items cleanly
        self.call("delete_project", project_id=frontend["project_id"])
        after_proj_del = self.call("stack", stack_id=created["id"])
        self.assertEqual([i["config_id"] for i in after_proj_del["items"]], [api["id"]])

        # Deleting the stack preserves the remaining project
        self.call("delete_stack", stack_id=created["id"])
        self.assertEqual(self.call("stacks"), [])
        self.assertEqual([p["id"] for p in self.call("projects")], [api["project_id"]])

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_stack_one_click_start_env_override_restart_and_stop(self):
        (self.project / "src/main.rs").write_text(
            'fn main() {'
            ' println!("VAR={} KEEP={}", std::env::var("QUAKER_TEST_VAR").unwrap_or_default(), std::env::var("QUAKER_KEEP_VAR").unwrap_or_default());'
            ' std::thread::sleep(std::time::Duration::from_secs(90)); }'
        )
        web = self.node_project(self.root / "stack-web-live")
        (web / "server.js").write_text(
            'console.log("WEB_VAR=" + (process.env.QUAKER_TEST_VAR || "")); setInterval(() => {}, 1000);'
        )
        api, = self.call("import", path=str(self.project))
        frontend, = self.call("import", path=str(web))

        self.call("project_configure", project_id=api["project_id"], argument_kind="env",
                  args=["QUAKER_TEST_VAR=from-project", "QUAKER_KEEP_VAR=kept"])
        self.call("project_configure", project_id=frontend["project_id"], argument_kind="env",
                  args=["QUAKER_TEST_VAR=from-web-project"])

        stack = self.call(
            "create_stack",
            name="一键联调",
            items=[{"config_id": api["id"], "enabled": True}, {"config_id": frontend["id"], "enabled": True}],
            env=[{"key": "QUAKER_TEST_VAR", "value": "from-stack", "enabled": True}],
        )
        report = self.call("start_stack", stack_id=stack["id"])
        for entry in report["results"]:
            self.assertEqual(entry["action"], "started", entry)
            self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{entry['run']['id']}.service"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            self.assertEqual(entry["run"]["stack_id"], stack["id"])
            self.assertEqual(entry["run"]["stack_name"], "一键联调")

        api_run_id = report["results"][0]["run"]["id"]
        web_run_id = report["results"][1]["run"]["id"]
        for _ in range(80):
            api_out = self.call("logs", run_id=api_run_id, stream="stdout")["text"]
            web_out = self.call("logs", run_id=web_run_id, stream="stdout")["text"]
            if "VAR=from-stack KEEP=kept" in api_out and "WEB_VAR=from-stack" in web_out:
                break
            time.sleep(0.05)
        self.assertIn("VAR=from-stack KEEP=kept", api_out)
        self.assertIn("WEB_VAR=from-stack", web_out)

        # Update stack env and one-click restart
        self.call("update_stack", stack_id=stack["id"],
                  env=[{"key": "QUAKER_TEST_VAR", "value": "from-stack-v2", "enabled": True}])
        restarted = self.call("restart_stack", stack_id=stack["id"])
        for entry in restarted["results"]:
            self.assertEqual(entry["action"], "started", entry)
            self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{entry['run']['id']}.service"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        api_run_2 = restarted["results"][0]["run"]["id"]
        for _ in range(80):
            api_out_2 = self.call("logs", run_id=api_run_2, stream="stdout")["text"]
            if "VAR=from-stack-v2 KEEP=kept" in api_out_2:
                break
            time.sleep(0.05)
        self.assertIn("VAR=from-stack-v2 KEEP=kept", api_out_2)

        stopped = self.call("stop_stack", stack_id=stack["id"])
        self.assertEqual([r["action"] for r in stopped["results"]], ["stopped", "stopped"])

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
            [repo / "target/debug/quaker", "--version"], text=True).strip())

    def test_restart_during_build_leaves_request_running(self):
        from concurrent.futures import ThreadPoolExecutor
        module = self.root / "module"
        module.mkdir()
        (module / "pom.xml").write_text(
            '<project><artifactId>test</artifactId><properties><start-class>example.Main</start-class></properties></project>'
        )
        cfg, = self.call("import", path=str(module))
        (module / "mvnw").write_text(
            '#!/bin/sh\ntouch building\nwhile [ ! -f release ]; do sleep .05; done\nexit 1\n')
        (module / "mvnw").chmod(0o755)
        with ThreadPoolExecutor(max_workers=1) as executor:
            build = executor.submit(self.rpc, "start", config_id=cfg["id"])
            try:
                for _ in range(100):
                    if (module / "building").exists() or build.done():
                        break
                    time.sleep(.05)
                self.assertTrue((module / "building").exists())
                self.assertEqual(self.rpc("prepare_daemon_restart")["error"]["code"], "BUSY")
                self.assertEqual(self.call("daemon_info")["pid"], self.daemon.pid)
            finally:
                (module / "release").touch()
            self.assertEqual(build.result(timeout=5)["error"]["code"], "BUILD_FAILED")

    def test_restart_releases_locks_for_new_daemon(self):
        original_pid = self.daemon.pid
        cfg, = self.call("import", path=str(self.project))
        self.assertFalse(self.rpc("prepare_daemon_restart", extra=True)["ok"])
        self.assertEqual(self.call("daemon_info")["pid"], original_pid)
        self.assertEqual(self.call("prepare_daemon_restart")["pid"], original_pid)
        old = self.daemon
        self.launch_daemon()
        self.assertEqual(old.wait(timeout=5), 0)
        self.assertEqual(self.call("daemon_info")["pid"], self.daemon.pid)
        self.assertNotEqual(original_pid, self.daemon.pid)
        self.assertEqual(self.call("list")[0]["id"], cfg["id"])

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
        self.assertEqual(self.call("prepare_daemon_restart")["pid"], self.daemon.pid)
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
        self.assertEqual(self.call("runtime_dashboard")["instances"], [])
        reply = self.rpc("stop", config_id=cfg["id"], run_id=run["id"])
        self.assertEqual(reply["error"]["code"], "STALE_RUN")
        subprocess.run(["systemctl", "--user", "is-active", "--quiet", unit], check=True)

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_cli_lifecycle_and_logs(self):
        cli = os.getenv("QUAKER_TEST_CLI_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        cli_env = dict(os.environ, XDG_RUNTIME_DIR=str(self.runtime))
        cfg, = json.loads(subprocess.check_output(
            [cli, "import", str(self.project)], env=cli_env, text=True
        ))
        subprocess.check_output(
            [cli, "configure", cfg["id"], "--", "cli-arg-1"], env=cli_env, text=True
        )
        run = json.loads(subprocess.check_output(
            [cli, "start", cfg["id"]], env=cli_env, text=True
        ))
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.assertEqual(run["status"], "running", run)

        for _ in range(50):
            out = json.loads(subprocess.check_output(
                [cli, "logs", run["id"], "--stream", "stdout"], env=cli_env, text=True
            ))
            if "cli-arg-1" in out["text"]:
                break
            time.sleep(0.04)
        self.assertIn("cli-arg-1", out["text"])
        err_log = json.loads(subprocess.check_output(
            [cli, "logs", run["id"], "--stream", "stderr"], env=cli_env, text=True
        ))
        self.assertIn("test service started", err_log["text"])

        status = json.loads(subprocess.check_output(
            [cli, "status", cfg["id"]], env=cli_env, text=True
        ))
        self.assertEqual(status["config"]["current_run"]["id"], run["id"])
        self.assertEqual(status["instance"]["run_id"], run["id"])

        restarted = json.loads(subprocess.check_output(
            [cli, "restart", cfg["id"]], env=cli_env, text=True
        ))
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{restarted['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.assertNotEqual(restarted["id"], run["id"])
        self.assertEqual(restarted["status"], "running")

        stopped = json.loads(subprocess.check_output(
            [cli, "stop", cfg["id"]], env=cli_env, text=True
        ))
        self.assertEqual(stopped["status"], "exited")
        runs = json.loads(subprocess.check_output(
            [cli, "runs", cfg["id"]], env=cli_env, text=True
        ))
        self.assertEqual(len(runs), 2)
        deleted = json.loads(subprocess.check_output(
            [cli, "delete-run", cfg["id"], run["id"]], env=cli_env, text=True
        ))
        self.assertFalse(deleted["cleanup_pending"])

    def test_scan_reuses_cargo_resolution_for_success_and_failure(self):
        group = self.root / "repos"
        for name in ("first", "second", "third"):
            shutil.copytree(self.project, group / name)
        self.end_daemon(self.daemon)
        tools = self.root / "tools"
        tools.mkdir()
        counter = self.root / "cargo-version-calls"
        cargo = shutil.which("cargo")
        self.assertIsNotNone(cargo)
        wrapper = tools / "cargo"
        wrapper.write_text(
            '#!/bin/sh\nif [ "$1" = "--version" ]; then\n'
            f'  echo called >> {shlex.quote(str(counter))}\nfi\n'
            f'exec {shlex.quote(cargo)} "$@"\n'
        )
        wrapper.chmod(0o755)
        (tools / "rustc").symlink_to(shutil.which("rustc"))
        self.launch_daemon(PATH=str(tools))
        self.call("env_configure", scan_user_managers=False)
        self.assertEqual(len(self.call("scan_group", path=str(group))["projects"]), 3)
        self.assertEqual(counter.read_text().splitlines(), ["called"])

        # A subsequent scan must retry resolution, but only once for all three manifests.
        wrapper.write_text(f'#!/bin/sh\necho failed >> {shlex.quote(str(counter))}\nexit 1\n')
        self.assertFalse(self.rpc("scan_group", path=str(group))["ok"])
        self.assertEqual(counter.read_text().splitlines(), ["called", "failed"])

    @unittest.skipUnless(shutil.which("node"), "requires Node for a managed Yarn launcher")
    def test_cancel_package_install_preserves_registered_version(self):
        self.end_daemon(self.daemon)
        tools = self.root / "node tools"
        tools.mkdir()
        (tools / "node").symlink_to(shutil.which("node"))
        data = self.root / "data"
        original = data / "quaker/toolchains/yarn/1.22.22"
        (original / "bin").mkdir(parents=True)
        executable = original / "bin/yarn"
        executable.write_text("#!/usr/bin/env node\nconsole.log('1.22.22')\n")
        executable.chmod(0o755)
        config = self.root / "config/quaker/toolchains.toml"
        config.parent.mkdir(parents=True, exist_ok=True)
        node_version = subprocess.check_output([tools / "node", "--version"], text=True).strip()
        config.write_text(
            'scan_user_managers=false\n[managed.yarn]\nversion="1.22.22"\n'
            f'install_dir="{original}"\nexecutable="{executable}"\n'
            f'[managed.node]\nversion="{node_version}"\ninstall_dir="{tools}"\n'
            f'executable="{tools / "node"}"\n'
        )
        marker = self.root / "npm-pid"
        npm = tools / "npm"
        npm.write_text(f'#!/bin/sh\necho $$ > {shlex.quote(str(marker))}\nexec /bin/sleep 60\n')
        npm.chmod(0o755)
        empty_path = self.root / "empty-bin"
        empty_path.mkdir()
        self.launch_daemon(PATH=str(empty_path), XDG_DATA_HOME=str(data))
        job = self.call("env_install", env_id="yarn")
        for _ in range(100):
            if marker.exists() and marker.read_text().strip():
                break
            time.sleep(0.025)
        pid = int(marker.read_text())
        self.call("env_cancel_install", job_id=job["job_id"])
        for _ in range(100):
            status, = self.call("env_install_status", job_id=job["job_id"])
            if status["phase"] == "cancelled":
                break
            time.sleep(0.025)
        self.assertEqual(status["phase"], "cancelled")
        with self.assertRaises(ProcessLookupError):
            os.kill(pid, 0)
        self.assertTrue(executable.is_file())
        self.assertEqual(self.call("env_configure")["managed"]["yarn"]["install_dir"], str(original))
        self.assertEqual(list((original.parents[1] / ".staging").iterdir()), [])
        npm.write_text("#!/bin/sh\nexit 1\n")
        failed = self.call("env_install", env_id="yarn", version="unavailable")
        for _ in range(100):
            last, = self.call("env_install_status", job_id=failed["job_id"])
            if last["phase"] == "failed":
                break
            time.sleep(0.025)
        self.assertEqual(last["phase"], "failed")
        yarn = next(e for e in self.call("env_check", refresh=True)["environments"] if e["id"] == "yarn")
        self.assertEqual((yarn["status"], yarn["version"]), ("available", "1.22.22"))

    def test_env_check_toggles_and_toolchain_missing(self):
        snap = self.call("env_check", refresh=True)
        env_ids = {item["id"]: item for item in snap["environments"]}
        for expected in ("jdk", "maven", "node", "pnpm", "yarn", "rust"):
            self.assertIn(expected, env_ids)
        self.assertTrue(snap["host_checks"])
        self.assertTrue(snap["auto_preflight_check"])

        # Toggle an environment off and ensure env_check marks it disabled.
        self.call("env_configure", toggle_env=["maven", False], policy="managed_first", mirror="cn")
        updated = self.call("env_check", refresh=True)
        self.assertEqual(updated["policy"], "managed_first")
        self.assertEqual(updated["mirror"], "cn")
        maven_item = next(i for i in updated["environments"] if i["id"] == "maven")
        self.assertFalse(maven_item["enabled"])
        self.assertEqual(maven_item["status"], "disabled")

        # Re-enable via CLI and check CLI env check output.
        cli = os.getenv("QUAKER_TEST_CLI_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        cli_env = dict(
            os.environ,
            XDG_RUNTIME_DIR=str(self.runtime),
            XDG_CONFIG_HOME=str(self.root / "config"),
            XDG_STATE_HOME=str(self.root / "%n state"),
        )
        toggled = json.loads(subprocess.check_output(
            [cli, "env", "toggle", "maven", "on"], env=cli_env, text=True
        ))
        self.assertTrue(toggled["enabled_envs"]["maven"])

        # Import a Node project requiring pnpm while pnpm is absent from PATH -> TOOLCHAIN_MISSING.
        pnpm_proj = self.node_project(self.root / "pnpm-web")
        (pnpm_proj / "pnpm-lock.yaml").write_text("lockfileVersion: '9.0'\n")
        cfg, = self.call("import", path=str(pnpm_proj))

        # Ensure an isolated daemon with a fake bin dir that has node/cargo/npm but NO pnpm.
        self.end_daemon(self.daemon)
        fake_bin = self.root / "fake-bin"
        fake_bin.mkdir()
        fake_node = fake_bin / "node"
        fake_node.write_text("#!/bin/sh\necho v22.14.0\n")
        fake_node.chmod(0o755)
        isolated_env = dict(
            PATH=str(fake_bin),
            HOME=str(self.root / "empty-home"),
            XDG_RUNTIME_DIR=str(self.runtime),
            XDG_CONFIG_HOME=str(self.root / "config"),
            XDG_STATE_HOME=str(self.root / "%n state"),
        )
        (self.root / "empty-home").mkdir(exist_ok=True)
        if "XDG_RUNTIME_DIR" in os.environ:
            isolated_env["DBUS_SESSION_BUS_ADDRESS"] = "unix:path=" + os.environ["XDG_RUNTIME_DIR"] + "/bus"
        binary = os.getenv("QUAKER_TEST_BIN") or Path(__file__).resolve().parents[1] / "target/debug/quaker"
        self.daemon = subprocess.Popen([binary, "--daemon"], env=isolated_env, stderr=subprocess.DEVNULL)
        self.addCleanup(self.end_daemon, self.daemon)
        for _ in range(100):
            try:
                self.rpc("list")
                break
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(0.025)
        self.call("env_configure", toggle_env=["node", False], scan_user_managers=False)
        calls = self.root / "node-version-calls"
        fake_node.write_text(f'#!/bin/sh\necho called >> {shlex.quote(str(calls))}\necho v22.14.0\n')
        self.call("env_configure", auto_preflight_check=False, toggle_env=["node", True])
        self.assertIsNone(self.call("env_preflight")["snapshot"])
        self.assertFalse(calls.exists())
        manual = self.call("env_check", refresh=True)
        self.assertFalse(manual["auto_preflight_check"])
        self.assertTrue(calls.exists())
        calls.unlink()
        self.call("env_configure", auto_preflight_check=True, toggle_env=["node", False])
        snapshot = self.call("env_preflight")["snapshot"]
        self.assertFalse(calls.exists())
        self.assertTrue(any("node_modules" in i["message"] for i in snapshot["project_issues"]))

        err = self.rpc("start", config_id=cfg["id"])
        self.assertFalse(err["ok"])
        self.assertEqual(err["error"]["code"], "TOOLCHAIN_MISSING")
        self.assertIn("[pnpm]", err["error"]["message"])

    def test_gradle_jvm_and_bun_fullstack_support(self):
        # 1. Gradle multi-project (Ktor + Quarkus) & gradle:jvm settings inheritance
        groot = self.root / "gradle-workspace"
        api = groot / "services/api"
        (api / "src/main/kotlin/demo").mkdir(parents=True)
        (groot / "settings.gradle.kts").write_text(
            'rootProject.name = "jvm-suite"\ninclude(":services:api")\n'
        )
        (api / "build.gradle.kts").write_text(
            'plugins { kotlin("jvm"); application }\n'
            'application { mainClass.set("io.ktor.server.netty.EngineMain") }\n'
        )
        (api / "src/main/kotlin/demo/App.kt").write_text(
            'package demo\nfun main(args: Array<String>) {}\n'
        )
        gconfigs = self.call("import", path=str(groot))
        self.assertEqual(
            [(c["kind"], c["package"], c["bin"]) for c in gconfigs],
            [
                ("gradle", "api", "demo.AppKt"),
                ("gradle", "api", "io.ktor.server.netty.EngineMain"),
            ],
        )
        self.call("type_configure", kind="gradle", argument_kind="jvm", args=["-Xmx1g"])
        self.assertEqual(
            self.call("type_settings", kind="gradle", argument_kind="jvm")["args"],
            ["-Xmx1g"],
        )
        refreshed = [c for c in self.call("list") if c["kind"] == "gradle"]
        self.assertTrue(
            all((c["jvm_args"], c["jvm_args_source"]) == (["-Xmx1g"], "type") for c in refreshed)
        )
        # Verify gradlew wrapper invocation & build log capture
        jdk = self.root / "gradle-jdk"
        (jdk / "bin").mkdir(parents=True)
        (jdk / "bin/java").touch()
        gradlew = groot / "gradlew"
        gradlew.write_text('#!/bin/sh\necho "gradlew invoked: $*"\nexit 1\n')
        gradlew.chmod(0o755)
        self.call("configure", config_id=gconfigs[0]["id"], argument_kind="env", args=[f"JAVA_HOME={jdk}"])
        g_err = self.rpc("start", config_id=gconfigs[0]["id"])
        self.assertEqual(g_err["error"]["code"], "BUILD_FAILED")
        g_run = self.call("runs", config_id=gconfigs[0]["id"])[0]
        g_log = self.call("logs", run_id=g_run["id"], stream="build")["text"]
        self.assertIn(":services:api:quakerRuntimeClasspath", g_log)
        self.assertNotIn("-x test", g_log)

        # Explicit invalid JAVA_HOME must fail loudly instead of silently falling back
        self.call(
            "configure",
            config_id=gconfigs[0]["id"],
            argument_kind="env",
            args=[f"JAVA_HOME={self.root / 'missing-jdk'}"],
        )
        bad_jdk = self.rpc("start", config_id=gconfigs[0]["id"])
        self.assertFalse(bad_jdk["ok"])
        self.assertIn("无效的 Java Home", bad_jdk["error"]["message"])

        # 2. Bun + Next.js / Wrangler full-stack JS project without requiring Node.js
        bun_proj = self.root / "bun-fullstack"
        bun_proj.mkdir()
        (bun_proj / "package.json").write_text(json.dumps({
            "name": "bun-edge",
            "packageManager": "bun@1.2.4",
            "scripts": {
                "web": "next dev --turbopack",
                "worker": "wrangler dev",
                "build": "next build",
                "typecheck": "tsc --noEmit",
            },
        }))
        bconfigs = self.call("import", path=str(bun_proj))
        self.assertEqual([c["bin"] for c in bconfigs], ["web", "worker"])

        # 3. Auto-probing project-required toolchains (bun & gradle when gradlew is removed)
        gradlew.unlink()
        snap = self.call("env_check", refresh=True)
        by_id = {item["id"]: item for item in snap["environments"]}
        self.assertTrue(by_id["bun"]["enabled"])
        self.assertNotEqual(by_id["bun"]["status"], "disabled")
        self.assertEqual(by_id["bun"]["related_projects"], 1)
        self.assertTrue(by_id["gradle"]["enabled"])
        self.assertNotEqual(by_id["gradle"]["status"], "disabled")

        # 4. Blueprint import rejects non-empty blueprints when 0 nodes match locally
        bad_bp = self.rpc(
            "import_stack",
            blueprint={
                "schema": "quaker.stack.v2-blueprint",
                "name": "unmatched-stack",
                "nodes": [
                    {
                        "config_id": "non-existent-id",
                        "project_name": "no-such-project",
                        "target_name": "no-such-target",
                        "kind": "cargo",
                    }
                ],
                "edges": [],
            },
        )
        self.assertFalse(bad_bp["ok"])
        self.assertEqual(bad_bp["error"]["code"], "INVALID")

    @unittest.skipUnless(os.getenv("QUAKER_TEST_SYSTEMD") == "1", "requires systemd user manager")
    def test_source_watch_zero_downtime_reload_and_hmr_telemetry(self):
        # 1. Cargo zero-downtime watch reload ("build before swap / 编译失败不断服")
        (self.project / "src/main.rs").write_text(
            'fn main() { println!("WATCH_V1"); std::thread::sleep(std::time::Duration::from_secs(90)); }\n'
        )
        cfg, = self.call("import", path=str(self.project))
        state = self.call("set_watch", config_id=cfg["id"], enabled=True)
        self.assertTrue(state["watch_enabled"])
        self.assertTrue(state["capability"]["supports_watch"])

        run1 = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run1['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(80):
            if "WATCH_V1" in self.call("logs", run_id=run1["id"], stream="stdout")["text"]:
                break
            time.sleep(0.05)
        self.assertIn("WATCH_V1", self.call("logs", run_id=run1["id"], stream="stdout")["text"])

        # Let watcher capture baseline for run1
        time.sleep(0.65)

        # Introduce a compile error -> watch_phase transitions to "build_failed", AND run1 stays running!
        (self.project / "src/main.rs").write_text("fn main() { broken_syntax_here!!! }\n")
        for _ in range(120):
            st = self.call("reload_status", config_id=cfg["id"])
            if st["watch_phase"] == "build_failed":
                break
            time.sleep(0.1)
        self.assertEqual(st["watch_phase"], "build_failed", st)
        self.assertEqual(st["last_changed_file"], "src/main.rs")
        live_cfg = self.call("list")[0]
        self.assertEqual(live_cfg["current_run"]["id"], run1["id"])
        self.assertEqual(live_cfg["current_run"]["status"], "running")

        # Fix the source -> watcher builds v2 in staging and atomically swaps to run2!
        (self.project / "src/main.rs").write_text(
            'fn main() { println!("WATCH_V2_RELOADED"); std::thread::sleep(std::time::Duration::from_secs(90)); }\n'
        )
        run2_id = None
        for _ in range(160):
            cur = self.call("list")[0]["current_run"]
            if cur and cur["id"] != run1["id"] and cur["status"] == "running":
                run2_id = cur["id"]
                break
            time.sleep(0.1)
        self.assertIsNotNone(run2_id)
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run2_id}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(80):
            if "WATCH_V2_RELOADED" in self.call("logs", run_id=run2_id, stream="stdout")["text"]:
                break
            time.sleep(0.05)
        self.assertIn("WATCH_V2_RELOADED", self.call("logs", run_id=run2_id, stream="stdout")["text"])
        reloaded_st = self.call("reload_status", config_id=cfg["id"])
        self.assertEqual(reloaded_st["watch_phase"], "reloaded")
        self.assertGreaterEqual(reloaded_st["reload_count"], 1)
        self.call("stop", config_id=cfg["id"], run_id=run2_id)

        # 2. Vite Vue frontend native HMR capability & live HMR stdout telemetry
        vite_dir = self.root / "vite-vue-hmr"
        vite_dir.mkdir()
        (vite_dir / "node_modules").mkdir()
        (vite_dir / "sim.js").write_text(
            'console.log("10:20:01 [vite] hmr update /src/App.vue");\n'
            'console.log("10:20:03 [vite] hmr update /src/views/Home.vue");\n'
            'setInterval(() => {}, 1000);\n'
        )
        (vite_dir / "package.json").write_text(json.dumps({
            "name": "vue-console",
            "scripts": {"dev": "node sim.js && vite"},
            "dependencies": {"vue": "^3.5.0"},
            "devDependencies": {"vite": "^6.0.0"},
        }))
        vcfg, = self.call("import", path=str(vite_dir))
        # Enabling Quaker process-restart watch on a native-HMR target is rejected cleanly
        reject = self.rpc("set_watch", config_id=vcfg["id"], enabled=True)
        self.assertEqual(reject["error"]["code"], "INVALID")
        if shutil.which("node"):
            vrun = self.call("start", config_id=vcfg["id"])
            self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{vrun['id']}.service"],
                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            for _ in range(60):
                snap = self.call("workspace_snapshot")
                vst = snap["reload_states"][vcfg["id"]]
                if vst["hmr_update_count"] >= 2:
                    break
                time.sleep(0.05)
            self.assertEqual(vst["capability"]["label"], "Vue HMR (Vite)")
            self.assertEqual(vst["hmr_update_count"], 2)
            self.assertIn("/src/views/Home.vue", vst["hmr_last_event"])
            self.call("stop", config_id=vcfg["id"], run_id=vrun["id"])

    @unittest.skipUnless(
        os.getenv("QUAKER_TEST_SYSTEMD") == "1" and shutil.which("mvn"),
        "requires Maven, JDK and systemd user manager",
    )
    def test_maven_live_jvm_hotswap_via_ipc(self):
        app = self.root / "hotswap-maven-app"
        src = app / "src/main/java/demo"
        src.mkdir(parents=True)
        (app / "pom.xml").write_text("""<project><modelVersion>4.0.0</modelVersion>
            <groupId>quaker.test</groupId><artifactId>hotswap-demo</artifactId><version>1.0</version>
            <properties>
                <maven.compiler.source>17</maven.compiler.source>
                <maven.compiler.target>17</maven.compiler.target>
                <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
                <start-class>demo.Main</start-class>
            </properties></project>""")
        (src / "Greeter.java").write_text(
            'package demo;\npublic class Greeter { public static String text() { return "HS_BEFORE"; } }\n'
        )
        (src / "Main.java").write_text("""package demo;
public class Main {
    public static void main(String[] args) throws Exception {
        while (true) {
            System.out.println("TICK:" + Greeter.text());
            System.out.flush();
            Thread.sleep(150);
        }
    }
}
""")
        cfg, = self.call("import", path=str(app))
        run = self.call("start", config_id=cfg["id"])
        self.addCleanup(subprocess.run, ["systemctl", "--user", "stop", f"quaker-{run['id']}.service"],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        for _ in range(100):
            if "TICK:HS_BEFORE" in self.call("logs", run_id=run["id"], stream="stdout")["text"]:
                break
            time.sleep(0.05)
        self.assertIn("TICK:HS_BEFORE", self.call("logs", run_id=run["id"], stream="stdout")["text"])
        dash_before = self.call("runtime_dashboard")
        inst_before = next(i for i in dash_before["instances"] if i["config_id"] == cfg["id"])
        pid_before = inst_before["pid"]
        self.assertIsNotNone(pid_before)

        # Modify method body and trigger IPC `hotswap`
        time.sleep(1.1)  # Ensure source file mtime advances for javac incremental check
        (src / "Greeter.java").write_text(
            'package demo;\npublic class Greeter { public static String text() { return "HS_AFTER_LIVE"; } }\n'
        )
        report = self.call("hotswap", config_id=cfg["id"])
        self.assertEqual(report["mode"], "redefined", report)
        self.assertEqual(report["pid"], pid_before)
        self.assertIn("demo.Greeter", report["updated_classes"])

        for _ in range(60):
            if "TICK:HS_AFTER_LIVE" in self.call("logs", run_id=run["id"], stream="stdout")["text"]:
                break
            time.sleep(0.05)
        self.assertIn("TICK:HS_AFTER_LIVE", self.call("logs", run_id=run["id"], stream="stdout")["text"])

        # PID and run_id remain identical (zero restart!)
        dash_after = self.call("runtime_dashboard")
        inst_after = next(i for i in dash_after["instances"] if i["config_id"] == cfg["id"])
        self.assertEqual(inst_after["pid"], pid_before)
        self.assertEqual(inst_after["run_id"], run["id"])

        # Structural change (adding a new method) returns HOTSWAP_STRUCTURAL_CHANGE while keeping JVM alive
        time.sleep(1.1)
        (src / "Greeter.java").write_text(
            'package demo;\npublic class Greeter { public static String text() { return "V3"; } public static int added() { return 1; } }\n'
        )
        struct_err = self.rpc("hotswap", config_id=cfg["id"])
        self.assertFalse(struct_err["ok"])
        self.assertEqual(struct_err["error"]["code"], "HOTSWAP_STRUCTURAL_CHANGE")
        self.assertEqual(self.call("stop", config_id=cfg["id"], run_id=run["id"])["status"], "exited")


if __name__ == "__main__":
    unittest.main()
