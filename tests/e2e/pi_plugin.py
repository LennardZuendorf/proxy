"""Verify Pi installation and native named-route requests in temporary homes."""

import argparse
import itertools
import json
import os
import queue
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
from pathlib import Path

from plugin_gateway import ANSWER, GO_MESSAGES, MARKER, PROMPT, Upstream, assert_wire, wait_for_gateway
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

ROOT = Path(__file__).resolve().parents[2]


def fixture_env(home):
    return {
        "HOME": str(home), "PATH": os.environ["PATH"], "TERM": "dumb", "NO_COLOR": "1",
        "TMPDIR": str(home), "PI_OFFLINE": "1", "PI_CODING_AGENT_DIR": str(home / "pi state"),
        "XDG_DATA_HOME": str(home / "data"), "XDG_CONFIG_HOME": str(home / "config"),
        "XDG_CACHE_HOME": str(home / "cache"), "XDG_STATE_HOME": str(home / "state"),
        "HTTP_PROXY": "http://127.0.0.1:1", "HTTPS_PROXY": "http://127.0.0.1:1",
        "ALL_PROXY": "http://127.0.0.1:1", "NO_PROXY": "127.0.0.1,localhost",
    }


def invoke(command, cwd, env, success=True):
    result = subprocess.run(command, cwd=cwd, env=env, text=True, capture_output=True, timeout=60)
    assert (result.returncode == 0) == success, (command, result.stdout, result.stderr)
    return result


def installer(binary):
    with tempfile.TemporaryDirectory(prefix="rproxy Pi installer ") as directory:
        home = Path(directory)
        env = fixture_env(home)
        pi_dir = Path(env["PI_CODING_AGENT_DIR"])
        config = pi_dir / "settings.json"
        models = pi_dir / "models.json"
        plugins = home / "data/rproxy/plugins"
        managed = plugins / "pi"
        native = ROOT / "plugins/pi"

        def install(*args, success=True):
            return invoke([binary, "install", "pi", *args], home, env, success)

        preview = install("--dry-run")
        assert "Pi" in preview.stdout and str(config) in preview.stdout
        assert not list(home.iterdir())

        pi_dir.mkdir()
        original_models = '{ // Pi accepts comments in models.json\n"providers":{"rproxy":{"baseUrl":"http://127.0.0.1:1234"}}}\n'
        models.write_text(original_models)
        result = install(success=False)
        assert str(models) in result.stderr and models.read_text() == original_models
        assert not plugins.exists() and not config.exists()
        models.write_text('{ /* custom provider */ "providers":{"unrelated":{"baseUrl":"https://example.test"}}}\n')
        unrelated_models = models.read_bytes()

        alt = json.dumps({"packages": [{"source": str(native), "extensions": ["./index.ts"]}]})
        config.write_text(alt)
        result = install("--dry-run", success=False)
        assert str(config) in result.stderr
        assert config.read_text() == alt and not plugins.exists()
        project = home / ".pi/settings.json"
        project.parent.mkdir()
        config.write_text("{}\n")
        project.write_text(alt)
        result = install(success=False)
        assert str(project) in result.stderr
        assert project.read_text() == alt and config.read_text() == "{}\n" and not plugins.exists()
        project.unlink()

        extension = native / "index.ts"
        for location, declarations in (
            (config, {"packages": [str(extension)]}),
            (config, {"extensions": [str(extension)]}),
            (project, {"extensions": [os.path.relpath(extension, project.parent.resolve())]}),
        ):
            contents = json.dumps(declarations)
            location.write_text(contents)
            result = install(success=False)
            assert str(location) in result.stderr
            assert location.read_text() == contents and not plugins.exists()
            location.unlink()

        for directory in (pi_dir / "extensions", project.parent / "extensions"):
            directory.mkdir()
            discovered = directory / "rproxy"
            discovered.symlink_to(native, target_is_directory=True)
            result = install(success=False)
            assert str(discovered) in result.stderr and not plugins.exists()
            discovered.unlink()
            directory.rmdir()

        stale = "./missing/index.ts"
        original_settings = json.dumps({
            "existing": {"preference": True}, "packages": ["./unrelated"], "extensions": [stale],
        })
        config.write_text(original_settings, encoding="utf-8-sig")
        # 0.2.0 used the same ownership marker and had no Pi assets.
        (plugins / "omp").mkdir(parents=True)
        (plugins / ".rproxy-managed").write_text("rproxy managed client packages v1\n")
        (plugins / "omp/index.ts").write_text("// fixture for the prior managed generation\n")
        install()
        assert (managed / "package.json").is_file() and (managed / "index.ts").is_file()
        assert (plugins / "omp/feed.ts").is_file()
        handoff = json.loads((managed / "rproxy-install.json").read_text())
        assert handoff["rproxyExecutable"] == str(binary)
        expected = {
            "existing": {"preference": True}, "packages": ["./unrelated", str(managed)], "extensions": [stale],
        }
        assert json.loads(config.read_text(encoding="utf-8-sig")) == expected
        assert config.read_bytes().startswith(b"\xef\xbb\xbf")
        assert models.read_bytes() == unrelated_models
        registered = config.read_bytes()
        install()
        assert config.read_bytes() == registered
        config.write_text(json.dumps({**expected, "packages": [
            "./unrelated", {"source": os.path.relpath(managed, pi_dir), "skills": []},
        ]}))
        registered = config.read_bytes()
        install()
        assert config.read_bytes() == registered
        assert not (home / ".pi/agent/settings.json").exists()

        config.unlink()
        linked_settings = home / "linked settings.json"
        linked_settings.write_text(original_settings)
        config.symlink_to(linked_settings)
        lock = config.with_name("settings.json.lock")
        lock.mkdir()
        marker = plugins / "omp/index.ts"
        marker.write_text("// must survive lock conflict\n")
        before_marker = marker.read_bytes()
        result = install(success=False)
        assert marker.read_bytes() == before_marker
        assert str(lock) in result.stderr and "stale lock directory" in result.stderr
        assert lock.is_dir() and linked_settings.read_text() == original_settings
        lock.rmdir()
        install()
        assert not lock.exists() and config.is_symlink()
        assert json.loads(linked_settings.read_text()) == expected


def verify_replaced_sessions(pi, sandbox, work, env, server):
    with subprocess.Popen([*sandbox, pi, "--mode", "rpc", "--model", "rproxy/named-go",
                           "--tools", "read", "--session-dir", work / "sessions"],
                          text=True, cwd=work, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as host:
        records = queue.Queue()
        def drain():
            try:
                for line in host.stdout:
                    records.put(json.loads(line))
            finally:
                records.put(None)
        pump = threading.Thread(target=drain, daemon=True)
        pump.start()
        serial = itertools.count()
        def until(predicate):
            while True:
                event = records.get(timeout=15)
                assert event is not None, "Pi RPC exited early"
                if predicate(event):
                    return event
        def call(command, **fields):
            serial_id = str(next(serial))
            host.stdin.write(json.dumps({"id": serial_id, "type": command, **fields}) + "\n")
            host.stdin.flush()
            result = until(lambda event: event.get("type") == "response" and event.get("id") == serial_id)
            assert result["success"], result
            return result.get("data", {})
        def check_turn(state):
            server.calls.clear()
            assert call("prompt", message=PROMPT)["disposition"] == "started"
            until(lambda event: event.get("type") == "agent_settled")
            assert server.calls, "Pi sent no Go request after changing sessions"
            assert all(headers.get("x-opencode-session") == state["sessionId"]
                       for _, _, headers in server.calls), (state["sessionId"], len(server.calls))
        try:
            original = call("get_state")
            check_turn(original)
            assert not call("new_session")["cancelled"]
            replacement = call("get_state")
            assert replacement["sessionId"] != original["sessionId"]
            check_turn(replacement)
            assert not call("switch_session", sessionPath=original["sessionFile"])["cancelled"]
            resumed = call("get_state")
            assert resumed["sessionId"] == original["sessionId"]
            check_turn(resumed)
        finally:
            host.terminate()
            host.wait(timeout=10)
        print("Pi RPC Go identity survived new session and resume in the same process")

def live(binary, pi):
    with tempfile.TemporaryDirectory(prefix="rproxy Pi wire ") as directory, \
            LoopbackServer(("127.0.0.1", 0), Upstream) as server:
        home = Path(directory)
        env = fixture_env(home)
        tools = home / "bin"
        tools.mkdir()
        node = shutil.which("node")
        assert node, "Pi needs Node.js"
        (tools / "node").symlink_to(node)
        env["PATH"] = os.pathsep.join((str(tools), os.defpath))
        assert not shutil.which("rproxy", path=env["PATH"])
        work = home / "work"
        work.mkdir()
        server.marker = work / "marker.txt"
        server.marker.write_text(MARKER)
        server.calls = []
        shutil.copy2(binary, work / "rproxy")
        installed_binary = work / "rproxy"
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            port = reservation.getsockname()[1]
        env.update({
            "PROXY_ADDR": f"127.0.0.1:{port}",
            "RPROXY_QUOTA_TEST_BASE_URL": f"http://127.0.0.1:{server.server_port}",
            "OLLAMA_API_KEY": "fixture-cloud-key", "OPENCODE_API_KEY": "fixture-go-key",
        })
        settings = home / "config/rproxy/settings.json"
        settings.parent.mkdir(parents=True)
        cloud = {"connection": "cloud", "model": "cloud-fixture"}
        go = {"connection": "go", "model": "go-fixture"}
        settings.write_text(json.dumps({
            "aliases": {},
            "connections": {
                "cloud": {"provider": "ollama-cloud", "included_only_confirmed": True},
                "go": {"provider": "opencode-go", "included_only_confirmed": True},
            },
            "routes": {
                "named-messages": {"preferred": [cloud]},
                "named-responses": {"preferred": [cloud], "saving": [go]},
                "named-go": {"preferred": [go]},
            },
        }))
        invoke([installed_binary, "install", "pi"], work, env)
        sandbox = []
        if sys.platform == "darwin" and Path("/usr/bin/sandbox-exec").is_file():
            sandbox = ["/usr/bin/sandbox-exec", "-p",
                       '(version 1)(allow default)(deny network-outbound)'
                       '(allow network-outbound (remote ip "localhost:*"))']
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            with subprocess.Popen([*sandbox, installed_binary], cwd=work, env=env,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True) as gateway:
                try:
                    models = wait_for_gateway(gateway, port)
                    assert models == {"named-messages", "named-responses", "named-go"}, models
                    listing = invoke([*sandbox, pi, "--list-models", "rproxy"], work, env).stdout
                    assert all(model in listing for model in models), listing
                    native_env = dict(env, PI_CODING_AGENT_DIR=str(home / "native Pi"),
                                      PATH=f"{work}{os.pathsep}{env['PATH']}")
                    invoke([*sandbox, pi, "install", ROOT / "plugins/pi"], work, native_env)
                    native = invoke([*sandbox, pi, "--list-models", "rproxy"], work, native_env)
                    assert all(model in native.stdout for model in models), native.stdout
                    for alias, path, model, key in (
                        ("named-messages", "/v1/messages", "cloud-fixture", "fixture-cloud-key"),
                        ("named-responses", "/v1/responses", "cloud-fixture", "fixture-cloud-key"),
                        ("named-go", GO_MESSAGES, "go-fixture", "fixture-go-key"),
                    ):
                        server.calls.clear()
                        result = invoke([*sandbox, pi, "--model", f"rproxy/{alias}",
                                         "--tools", "read", "--no-session", "-p", PROMPT], work, env)
                        assert ANSWER in result.stdout, (result.stdout, result.stderr)
                        session = None
                        if alias == "named-go":
                            session = server.calls[0][2]["x-opencode-session"]
                            assert session
                        assert_wire(server.calls, path, model, key, session)
                        assert "skills/rproxy/SKILL.md" in json.dumps(server.calls[0][1])
                        if alias != "named-go":
                            assert all("x-opencode-session" not in headers for _, _, headers in server.calls)
                    verify_replaced_sessions(pi, sandbox, work, env, server)
                finally:
                    gateway.terminate()
                    gateway.wait(timeout=10)
        finally:
            server.shutdown()
            worker.join()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda p: Path(p).resolve())
    parser.add_argument("--pi", help="Path to a Pi executable for the real host round trip")
    args = parser.parse_args()
    installer(args.binary)
    print("Pi installer fixtures passed")
    if args.pi:
        live(args.binary, Path(args.pi).absolute())
        print("Pi Messages, Responses and Go identity fixtures passed")
