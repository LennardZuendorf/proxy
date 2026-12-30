"""Verify first-use Meridian setup, login, and reuse without external services."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from meridian_lifecycle import MODEL, unused_ports
from meridian_loopback import fixture_env


def executable(path, lines):
    path.write_text(f"#!{sys.executable}\n" + lines)
    path.chmod(0o755)


def exercise(binary, home):
    data = home / "proxy data"
    proxy_port, upstream_port = unused_ports()
    env = {
        **fixture_env(str(home)),
        "TEST_STATE": str(home),
        "XDG_DATA_HOME": str(data),
        "PROXY_ADDR": f"127.0.0.1:{proxy_port}",
        "MERIDIAN_ADDR": f"127.0.0.1:{upstream_port}",
    }

    def run(*args, ok=True, **extra_env):
        result = subprocess.run([binary, *args], env={**env, **extra_env}, capture_output=True,
                                text=True, timeout=45)
        assert (result.returncode == 0) == ok, (args, result.stdout, result.stderr)
        return result

    executable(home / "npm", r"""
import json, os, sys
from pathlib import Path
from shutil import copy2
assert sys.argv[1] == "ci" and "--ignore-scripts" in sys.argv
locked = json.loads(Path("package-lock.json").read_text())["packages"]
assert locked["node_modules/@rynfar/meridian"]["integrity"].startswith("sha512-")
home = Path(os.environ["HOME"])
with (home / "installs").open("a") as log:
    log.write("ci\n")
bin_dir = Path("node_modules/.bin")
bin_dir.mkdir(parents=True)
copy2(home / "fixture-meridian", bin_dir / "meridian")
if os.environ.get("TEST_FAIL_INSTALL"):
    sys.exit(1)
""")
    executable(home / "node", """
import sys
from pathlib import Path
from shutil import copy2
import os
assert sys.argv[1] == "node_modules/@anthropic-ai/claude-code/install.cjs"
copy2(Path(os.environ["HOME"]) / "fixture-claude", "node_modules/.bin/claude")
""")
    lifecycle = Path(__file__).with_name("meridian_lifecycle.py").resolve()
    executable(home / "fixture-meridian", f"""
import os, sys
if not sys.argv[1:]:
    os.execv(sys.executable, [sys.executable, {str(lifecycle)!r}, "--fixture"])
print("fixture Meridian " + " ".join(sys.argv[1:]))
""")
    executable(home / "fixture-claude", """
import os, sys
from pathlib import Path
if sys.argv[1:] != ["--version"]:
    assert sys.argv[1:] == ["auth", "login"]
    Path(os.environ["HOME"], "login").touch()
""")

    assert not json.loads(run("models", "--json").stdout)["providers"][0]["detected"]
    assert not data.exists()
    external = home / ".linuxbrew/bin/meridian"
    external.parent.mkdir(parents=True)
    executable(external, 'print("external Meridian")')
    assert run("meridian", "--version").stdout.strip() == "external Meridian"
    assert not data.exists()
    external.unlink()

    run("login", "meridian", ok=False, TEST_FAIL_INSTALL="1")
    assert not list((data / "rproxy" / "meridian").iterdir())
    assert not (home / "login").exists()
    run("login", "meridian")
    assert (home / "login").exists()
    assert run("login", "meridian", "--chatgpt").stdout.strip() == (
        "fixture Meridian profile add rproxy-chatgpt --chatgpt --headless"
    )
    assert run("login", "meridian", "--chatgpt", "work").stdout.strip() == (
        "fixture Meridian profile add work --chatgpt --headless"
    )
    for invalid in ("--browser", "../work", "sk-fake"):
        assert not run("login", "meridian", "--chatgpt", invalid, ok=False).stdout
    assert run("meridian", "profile", "list").stdout.strip() == "fixture Meridian profile list"
    assert (home / "installs").read_text().splitlines() == ["ci", "ci"]

    try:
        catalog = json.loads(run("models", "--json").stdout)
        assert catalog["providers"][0]["models"] == [MODEL], catalog
    finally:
        run("stop")


with tempfile.TemporaryDirectory() as temp:
    exercise(os.path.abspath(sys.argv[1]), Path(temp))

print("Meridian installer: fresh setup, retry, login, reuse and discovery passed")
