"""Run python3 tests/integration/self_start.py target/debug/rproxy on Unix."""
import fcntl
import http.client
import json
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import closing, contextmanager, suppress
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from loopback import LoopbackServer

from background_control import owner_lock
from hosted_rig import Fixture, KEYS
from meridian_lifecycle import MODEL, alive, install_fixture, pids, routed, running, unused_ports, wait_for
from meridian_loopback import fixture_env


@contextmanager
def profile(binary):
    """A disposable profile with one Meridian route. Stops whatever it started."""
    with tempfile.TemporaryDirectory() as temp:
        state = Path(temp)
        install_fixture(state)
        proxy_port, upstream_port = unused_ports()
        env = {
            **fixture_env(temp),
            "TEST_STATE": temp, "PROXY_ADDR": f"127.0.0.1:{proxy_port}",
            "MERIDIAN_ADDR": f"127.0.0.1:{upstream_port}",
        }
        config = state / "rproxy" / "settings.json"
        config.parent.mkdir()
        config.write_text(json.dumps({"aliases": {"genius": {"primary": {"provider": "meridian", "model": MODEL}}}}))

        def cmd(*args, **overrides):
            return subprocess.run([binary, *args], env={**env, **overrides}, text=True,
                                  capture_output=True, timeout=90)

        try:
            yield state, env, cmd, proxy_port
        finally:
            cmd("stop")
            for pid in pids(state):
                if alive(pid):
                    os.kill(pid, signal.SIGTERM)


def ok(result):
    assert result.returncode == 0, (result.args, result.stdout, result.stderr)
    return result


def ensure_starts_a_stopped_server(binary):
    with profile(binary) as (state, env, cmd, port):
        result = ok(cmd("ensure"))
        assert result.stdout == "" and result.stderr == "", result
        assert routed(port) == pids(state)[0]
        ok(cmd("ensure"))
        assert len(pids(state)) == 1


def concurrent_ensure_gives_one_server(binary):
    with profile(binary) as (state, env, cmd, port):
        callers = [subprocess.Popen([binary, "ensure"], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                   for _ in range(20)]
        for caller in callers:
            _, err = caller.communicate(timeout=90)
            assert caller.returncode == 0, err
        assert len(pids(state)) == 1


def ensure_respects_stop_until_start(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("stop"))
        refused = cmd("ensure")
        assert refused.returncode != 0 and "rproxy start" in refused.stderr, refused
        assert not pids(state)
        ok(cmd("start"))
        ok(cmd("restart"))
        ok(cmd("ensure"))


def stop_from_another_boot_is_ignored(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("stop"))
        [marker] = (state / "rproxy").glob("stopped-*")
        marker.write_text("00000000-0000-0000-0000-000000000000")
        ok(cmd("ensure"))
        assert routed(port)


def started_with(state):
    eventually((state / "started_with.json").exists, "Meridian")
    return json.loads((state / "started_with.json").read_text())


def meridian_does_not_inherit_claude_settings(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure", ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}", ANTHROPIC_AUTH_TOKEN="local-placeholder",
               ANTHROPIC_DEFAULT_SONNET_MODEL="genius", ANTHROPIC_DEFAULT_OPUS_MODEL="genius", CLAUDECODE="1",
               CLAUDE_CONFIG_DIR=str(state / "claude")))
        assert routed(port)
        seen = started_with(state)["env"]
        assert not [name for name in seen if name.startswith("ANTHROPIC_") or name == "CLAUDECODE"], seen
        assert seen["CLAUDE_CONFIG_DIR"] == str(state / "claude")


def meridian_keeps_your_own_model_pins(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure", ANTHROPIC_DEFAULT_SONNET_MODEL="claude-pinned"))
        assert routed(port)
        assert started_with(state)["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"] == "claude-pinned"


def server_does_not_hold_the_caller_folder(binary):
    with profile(binary) as (state, env, cmd, port):
        project = state / "project"
        project.mkdir()
        ok(subprocess.run([binary, "ensure"], env=env, cwd=project, text=True, capture_output=True, timeout=90))
        assert routed(port)
        assert Path(started_with(state)["cwd"]).resolve() == state.resolve()


def replaced_binary_still_recovers(binary):
    with tempfile.TemporaryDirectory() as folder:
        installed = Path(folder) / "rproxy"
        shutil.copy2(binary, installed)
        with profile(str(installed)) as (state, env, cmd, port):
            ok(cmd("ensure"))
            meridian, worker = worker_of(port)
            installed.unlink()
            shutil.copy2(binary, installed)
            os.kill(worker, signal.SIGKILL)
            eventually(lambda: routed(port) not in (None, meridian), "the server to return")


def busy_server_is_waited_for(binary):
    """A supervisor that is stopping its server answers late."""
    with profile(binary) as (state, env, cmd, port):
        with older_server(env, busy=True, delay=3):
            ok(cmd("ensure"))


def server_that_hangs_up_is_waited_for(binary):
    """A supervisor that leaves while a caller waits resets the connection."""
    with profile(binary) as (state, env, cmd, port):
        with older_server(env, busy=True, hang_up=True):
            ok(cmd("ensure"))


def old_server_is_named_when_it_cannot_start_meridian(binary):
    with profile(binary) as (state, env, cmd, port):
        with older_server(env, busy=True):
            result = ok(cmd("models", "--json"))
            assert "earlier release" in result.stderr and "rproxy stop" in result.stderr, result.stderr


def quota_verify_starts_meridian(binary):
    with profile(binary) as (state, env, cmd, port):
        (state / "rproxy" / "settings.json").write_text(json.dumps(
            {"version": 1, "connections": {"claude": {"provider": "meridian"}}, "routes": {}}))
        result = cmd("quota", "verify", "claude", "--json")
        assert pids(state), (result.stdout, result.stderr)


def paid_use_is_remembered_across_a_crash(binary):
    with profile(binary) as (state, env, cmd, port), LoopbackServer(("127.0.0.1", 0), Paid) as upstream:
        threading.Thread(target=upstream.serve_forever, daemon=True).start()
        base = f"http://127.0.0.1:{upstream.server_port}"
        (state / "rproxy" / "settings.json").write_text(json.dumps({
            "version": 1, "connections": {"go": {"provider": "opencode-go", "included_only_confirmed": True}},
            "routes": {"go": {"allow_paid": True, "targets": [{"connection": "go", "model": "go"}]}}}))
        env.update({**KEYS, "RPROXY_QUOTA_TEST_BASE_URL": base})

        def reason():
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
                conn.request("GET", "/internal/routes/explain?alias=go&protocol=responses")
                return json.loads(conn.getresponse().read())["candidates"][0]["reason"]

        try:
            ok(cmd("ensure"))
            assert reason() != "billing_ineligible"
            with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
                conn.request("POST", "/v1/responses", json.dumps({"model": "go", "input": "hi", "stream": True}),
                             {"Content-Type": "application/json", "x-opencode-session": "s"})
                assert b"balance" in conn.getresponse().read()
            assert reason() == "billing_ineligible"
            ok(cmd("start"))  # Already running, so nothing is checked again.
            holder = lambda: subprocess.run(["pgrep", "-P", str(supervisor_of(env)), "-f", "__worker"],
                                            text=True, capture_output=True).stdout.split()
            [worker] = holder()
            os.kill(int(worker), signal.SIGKILL)
            eventually(lambda: holder() not in ([], [worker]) and ask(env, b"?") == b"R", "the server to return")
            assert reason() == "billing_ineligible", "an automatic restart forgot that the account was charged"
            ok(cmd("restart"))
            assert reason() != "billing_ineligible", "your own restart checks the account again"
        finally:
            upstream.shutdown()


class Paid(Fixture):
    """OpenCode Go reporting that a reply was charged to the balance."""

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        event = {"type": "response.completed", "response": {"usage": {"opencode": {"billing_source": "balance"}}}}
        data = f"event: response.completed\ndata: {json.dumps(event)}\n\n".encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def ensure_leaves_a_foreign_listener(binary):
    with profile(binary) as (state, env, cmd, port):
        with socket.socket() as claimed:
            claimed.bind(("127.0.0.1", port))
            claimed.listen()
            result = cmd("ensure")
            assert result.returncode != 0 and result.stderr.startswith("Error:"), result
            assert len(result.stderr.strip().splitlines()) == 1, result.stderr
            assert f"Another program is using 127.0.0.1:{port}" in result.stderr, result.stderr
            with socket.create_connection(claimed.getsockname(), timeout=1):
                pass


def ensure_keeps_profiles_apart(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        other, _ = unused_ports()
        ok(cmd("ensure", PROXY_ADDR=f"127.0.0.1:{other}"))
        with socket.create_connection(("127.0.0.1", other), timeout=1):
            pass
        ok(cmd("stop", PROXY_ADDR=f"127.0.0.1:{other}"))
        assert routed(port)


def connect(cmd_env, binary):
    result = subprocess.run([binary, "settings"], env=cmd_env, input="c\n3\ny\nq\n", text=True,
                            capture_output=True, timeout=30)
    assert result.returncode == 0, (result.stdout, result.stderr)
    # With nothing to change there is no question, so the menu reads the "y" as a choice.
    expected = "Error: Choose one of the displayed actions\n" if "Already connected." in result.stdout else ""
    assert result.stderr == expected, result.stderr
    return result.stdout


def claude_connect_adds_one_startup_hook(binary):
    with profile(binary) as (state, env, cmd, port):
        env = {**env, "CLAUDE_CONFIG_DIR": str(state / "claude")}
        settings = state / "claude" / "settings.json"
        settings.parent.mkdir()
        mine = {"hooks": [{"type": "command", "command": "echo mine"}]}
        settings.write_text(json.dumps({"hooks": {"SessionStart": [mine]}}))
        assert "SessionStart hook" in connect(env, binary)
        first = settings.read_text()
        groups = json.loads(first)["hooks"]["SessionStart"]
        assert groups[0] == mine and len(groups) == 2, groups
        assert "Already connected." in connect(env, binary)
        assert settings.read_text() == first

        # A connect for another listener replaces the hook rather than adding a second.
        connect({**env, "PROXY_ADDR": "127.0.0.1:9"}, binary)
        assert len(json.loads(settings.read_text())["hooks"]["SessionStart"]) == 2
        connect(env, binary)

        [command] = [hook["command"] for hook in json.loads(settings.read_text())["hooks"]["SessionStart"][1]["hooks"]]

        def session_start():
            # The hook must supply the listener address itself.
            hook_env = {key: value for key, value in env.items() if key != "PROXY_ADDR"}
            return subprocess.run(["/bin/sh", "-c", command], env=hook_env,
                                  capture_output=True, text=True, timeout=90)

        def quiet():
            result = session_start()
            assert (result.returncode, result.stdout, result.stderr) == (0, "", ""), result

        assert f"XDG_CONFIG_HOME='{env['XDG_CONFIG_HOME']}'" in command, command
        quiet()
        assert routed(port)
        # A server you stopped stays stopped and says so. Exit 2 does not block a session.
        ok(cmd("stop"))
        refused = session_start()
        assert refused.returncode == 2 and "rproxy start" in refused.stderr and not refused.stdout, refused
        assert "stopped" in ok(cmd("status")).stdout


def route_commands_start_the_server(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("route", "explain", "genius"))
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            pass
        ok(cmd("stop"))
        refused = cmd("route", "explain", "genius")
        assert refused.returncode != 0 and "rproxy was stopped" in refused.stderr, refused
    with profile(binary) as (state, env, cmd, port):
        config = state / "rproxy" / "settings.json"
        config.write_text(json.dumps({
            "version": 2,
            "mode": "intelligent",
            "connections": {"claude": {"provider": "meridian", "profile": "work"}},
            "routes": {"genius": {"preset": "pace_allowance", "targets": [
                {"connection": "claude", "model": MODEL},
            ]}},
        }))
        refused = cmd("route", "explain", "genius")
        assert refused.returncode != 0 and "daemon is not reachable" in refused.stderr, refused
        assert service(cmd)["state"] == "stopped"
        assert not pids(state)


def setup_starts_meridian(binary):
    with profile(binary) as (state, env, cmd, port):
        (state / "rproxy" / "settings.json").write_text(json.dumps({"version": 1, "connections": {}, "routes": {}}))
        rows = json.loads(ok(cmd("models", "--json")).stdout)
        assert "available" in json.dumps(rows) and MODEL in json.dumps(rows), rows
        [owned] = pids(state)
        ok(cmd("stop"))
        assert not alive(owned), "the daemon did not own the Meridian it started"
        # A server stopped on purpose stays stopped.
        stopped = ok(cmd("models", "--json"))
        assert "unreachable" in stopped.stdout and "rproxy was stopped" in stopped.stderr, stopped
        assert len(pids(state)) == 1


def external_meridian_death_costs_no_request(binary):
    with profile(binary) as (state, env, cmd, port):
        upstream = env["MERIDIAN_ADDR"].split(":")[1]
        with running([str(state / "meridian")], {**env, "MERIDIAN_PORT": upstream}) as external:
            wait_for((state / "ready").exists, external, "external Meridian")
            ok(cmd("ensure"))
            assert routed(port) == external.pid
            external.terminate()
            external.wait(5)
            replacement = routed(port)
            assert replacement not in (None, external.pid), "the first request after the loss failed"


def meridian_found_without_path(binary):
    with profile(binary) as (state, env, cmd, port):
        folder = state / ".npm-global" / "bin"
        folder.mkdir(parents=True)
        (state / "meridian").rename(folder / "meridian")
        ok(cmd("ensure"))
        assert routed(port) == pids(state)[0]


def meridian_finds_node_in_another_folder(binary):
    """An npm prefix holds meridian, while node is where a package manager put it."""
    with profile(binary) as (state, env, cmd, port):
        for folder in (state / ".npm-global" / "bin", state / ".local" / "bin"):
            folder.mkdir(parents=True)
        fixture = (state / "meridian").read_text().replace("#!/bin/sh", "#!/usr/bin/env node-stand-in")
        (state / "meridian").unlink()
        for path, text in ((state / ".npm-global" / "bin" / "meridian", fixture),
                           (state / ".local" / "bin" / "node-stand-in", '#!/bin/sh\nexec /bin/sh "$@"\n')):
            path.write_text(text)
            path.chmod(0o755)
        ok(cmd("ensure"))
        [fixture_pid] = pids(state)
        assert routed(port) == fixture_pid, "the fixture Meridian did not answer the first request"
        path = started_with(state)["env"]["PATH"]
        assert all(Path(folder).is_relative_to(state) for folder in path.split(os.pathsep)), path


def stop_stops_even_when_it_cannot_be_remembered(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        blocked = state / "rproxy" / f"stopped-{owner_lock(env).stem}"
        blocked.mkdir()
        result = cmd("stop")
        assert result.returncode != 0 and "stopped" in result.stdout, result
        assert "stopped" in ok(cmd("status")).stdout
        blocked.rmdir()


def missing_meridian_keeps_other_routes(binary):
    with profile(binary) as (state, env, cmd, port):
        (state / "meridian").unlink()
        ok(cmd("ensure"))
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=5)) as conn:
            conn.request("GET", "/v1/models")
            assert conn.getresponse().status == 200


def parent(pid):
    return int(subprocess.run(["ps", "-o", "ppid=", "-p", str(pid)], text=True, capture_output=True, check=True).stdout)


def eventually(predicate, description, seconds=30):
    deadline = time.monotonic() + seconds
    while not (value := predicate()):
        assert time.monotonic() < deadline, f"timed out waiting for {description}"
        time.sleep(.05)
    return value


def worker_of(port):
    """The server process, found as the parent of the Meridian that answers."""
    meridian = eventually(lambda: routed(port), "a routed request")
    return meridian, parent(meridian)


def service(cmd):
    return json.loads(ok(cmd("status", "--json")).stdout)["service"]


def supervisor_of(env):
    listing = subprocess.run(["pgrep", "-f", "__supervise"], text=True, capture_output=True).stdout.split()
    lock = str(owner_lock(env))
    [mine] = [int(pid) for pid in listing
              if lock in subprocess.run(["lsof", "-p", pid], text=True, capture_output=True).stdout]
    return mine


def ask(env, op):
    """One request on the control socket, by the rule in src/service.rs."""
    path = str(owner_lock(env)).removesuffix(".owner") + ".sock"
    with socket.socket(socket.AF_UNIX) as client:
        client.settimeout(10)
        client.connect(path)
        client.sendall(op)
        return client.recv(1)


def killed_server_returns(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        meridian, worker = worker_of(port)
        os.kill(worker, signal.SIGKILL)
        eventually(lambda: routed(port) not in (None, meridian), "the server to return")
        eventually(lambda: not alive(meridian), "the orphaned Meridian to end")
        assert service(cmd)["last_failure"]["code"] == "unexpected_exit", service(cmd)


def repeated_crashes_stop_at_the_cap(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        for _ in range(6):
            meridian, worker = worker_of(port)
            os.kill(worker, signal.SIGKILL)
            eventually(lambda: not alive(meridian), "the crash")
        failed = eventually(lambda: service(cmd)["state"] == "failed" and service(cmd), "the cap", 10)
        assert failed["last_failure"]["code"] == "restart_limit" and failed["can_start"] is True, failed
        refused = cmd("ensure")
        assert refused.returncode != 0 and "rproxy start" in refused.stderr, refused
        # A server that gave up serves nothing, so a newer release may replace it.
        assert ask(env, b"U") == b"Y"
        eventually(lambda: "stopped" in cmd("status").stdout, "the failed server to leave")
        ok(cmd("start"))
        assert routed(port)


def killed_supervisor_leaves_nothing_behind(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        meridian, worker = worker_of(port)
        os.kill(parent(worker), signal.SIGKILL)
        eventually(lambda: not alive(meridian), "Meridian to end with its server")
        ok(cmd("ensure"))
        assert routed(port) not in (None, meridian)


def upgrade_waits_for_an_active_stream(binary):
    with profile(binary) as (state, env, cmd, port):
        ok(cmd("ensure"))
        assert routed(port)
        (state / "hold").touch()
        with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=20)) as conn:
            conn.request("POST", "/v1/messages", json.dumps({"model": "genius", "max_tokens": 16,
                         "messages": [{"role": "user", "content": "ping"}]}), {"Content-Type": "application/json"})
            time.sleep(.5)
            assert ask(env, b"U") == b"N", "a busy server agreed to be replaced"
            (state / "hold").unlink()
            assert conn.getresponse().read()
        eventually(lambda: ask(env, b"U") == b"Y", "an idle server to step aside", 5)
        eventually(lambda: "stopped" in cmd("status").stdout, "the old server to leave")


@contextmanager
def older_server(env, busy, delay=0, hang_up=False):
    """Stands in for a server of an earlier release."""
    lock = owner_lock(env)
    lock.parent.mkdir(mode=0o700, exist_ok=True)
    path = Path(str(lock).removesuffix(".owner") + ".sock")
    with lock.open("w") as held, socket.socket(socket.AF_UNIX) as server:
        os.chmod(lock, 0o600)
        fcntl.flock(held, fcntl.LOCK_EX)
        server.bind(str(path))
        server.listen()
        # macOS cannot shut a listening socket down to wake `accept`, so the thread looks for itself.
        server.settimeout(.1)
        done = threading.Event()
        seen = []

        def serve():
            report = json.dumps({"state": "running", "protocol": 1, "generation": 1, "version": [0, 0, 1],
                                 "supervised": True}).encode()
            while not done.is_set():
                try:
                    client = server.accept()[0]
                except TimeoutError:
                    continue
                client.settimeout(None)
                if hang_up and not seen:
                    # Closing with the request unread resets the caller's connection.
                    seen.append(b"")
                    time.sleep(.2)
                    client.close()
                    continue
                with client, suppress(OSError):  # A caller that gave up is not an error.
                    op = client.recv(1)
                    time.sleep(delay if not seen else 0)
                    seen.append(op)
                    client.sendall({b"?": b"R", b"S": report, b"U": b"N" if busy else b"Y"}.get(op, b""))
                if seen[-1:] == [b"U"] and not busy:
                    path.unlink()
                    fcntl.flock(held, fcntl.LOCK_UN)
                    return

        thread = threading.Thread(target=serve)
        thread.start()
        try:
            yield seen
        finally:
            done.set()
            thread.join()


def newer_binary_replaces_an_idle_server(binary):
    with profile(binary) as (state, env, cmd, port):
        with older_server(env, busy=False) as seen:
            ok(cmd("ensure"))
            assert b"U" in seen, seen
            assert routed(port)


def newer_binary_leaves_a_busy_server(binary):
    with profile(binary) as (state, env, cmd, port):
        with older_server(env, busy=True) as seen:
            ok(cmd("ensure"))
            assert b"U" in seen and not pids(state), seen


CASES = [
    meridian_finds_node_in_another_folder,
    stop_stops_even_when_it_cannot_be_remembered,
    old_server_is_named_when_it_cannot_start_meridian,
    server_that_hangs_up_is_waited_for,
    quota_verify_starts_meridian,
    meridian_does_not_inherit_claude_settings,
    meridian_keeps_your_own_model_pins,
    server_does_not_hold_the_caller_folder,
    replaced_binary_still_recovers,
    busy_server_is_waited_for,
    paid_use_is_remembered_across_a_crash,
    killed_server_returns,
    repeated_crashes_stop_at_the_cap,
    killed_supervisor_leaves_nothing_behind,
    upgrade_waits_for_an_active_stream,
    newer_binary_replaces_an_idle_server,
    newer_binary_leaves_a_busy_server,
    setup_starts_meridian,
    external_meridian_death_costs_no_request,
    meridian_found_without_path,
    missing_meridian_keeps_other_routes,
    claude_connect_adds_one_startup_hook,
    route_commands_start_the_server,
    ensure_starts_a_stopped_server,
    concurrent_ensure_gives_one_server,
    ensure_respects_stop_until_start,
    stop_from_another_boot_is_ignored,
    ensure_leaves_a_foreign_listener,
    ensure_keeps_profiles_apart,
]


def main(binary):
    binary = str(Path(binary).resolve())
    wanted = sys.argv[2:]
    for case in CASES:
        if wanted and case.__name__ not in wanted:
            continue
        case(binary)
        print(f"ok {case.__name__}")


if __name__ == "__main__":
    main(sys.argv[1])
