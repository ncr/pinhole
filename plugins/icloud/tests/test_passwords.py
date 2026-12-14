import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "pinhole-passwords"


def write_executable(directory, name, body):
    path = Path(directory) / name
    path.write_text(f"#!{sys.executable}\n" + body)
    path.chmod(path.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
    return path


class PasswordManagerHelperTests(unittest.TestCase):
    def run_helper(self, args, bin_dir, extra_env=None):
        env = {
            "PATH": f"{bin_dir}:{os.path.dirname(sys.executable)}:/usr/bin:/bin",
            "PINHOLE_1PASSWORD_OPT_PATH": "",
        }
        # Isolate from host binaries by only exposing bin_dir plus python3's dir?
        # Keep PATH strictly to bin_dir so host `op`/`rbw`/`bw`/`1password` never interfere.
        env["PATH"] = str(bin_dir)
        if extra_env:
            env.update(extra_env)
        proc = subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            env=env,
            capture_output=True,
            text=True,
            check=True,
        )
        return json.loads(proc.stdout), proc.stderr

    def test_detect_empty(self):
        with tempfile.TemporaryDirectory() as tmp:
            data, _ = self.run_helper(["detect"], tmp)
            self.assertEqual(data, [])

    def test_detect_1password_modes_and_bitwarden(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(tmp, "1password", "import sys; sys.exit(0)\n")
            data, _ = self.run_helper(["detect"], tmp)
            self.assertEqual(data, [{"id": "1password", "name": "1Password", "mode": "open"}])

            write_executable(tmp, "op", "import sys; sys.exit(0)\n")
            write_executable(tmp, "rbw", "import sys; sys.exit(0)\n")
            data, _ = self.run_helper(["detect"], tmp)
            self.assertEqual(
                data,
                [
                    {"id": "1password", "name": "1Password", "mode": "fill"},
                    {"id": "rbw", "name": "Bitwarden", "mode": "fill"},
                ],
            )

    def test_detect_bw_only_when_session_set(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(tmp, "bw", "import sys; sys.exit(0)\n")
            data, _ = self.run_helper(["detect"], tmp)
            self.assertEqual(data, [])
            data, _ = self.run_helper(["detect"], tmp, {"BW_SESSION": "unlocked-token"})
            self.assertEqual(data, [{"id": "bw", "name": "Bitwarden", "mode": "fill"}])

    def test_1password_single_match_fills_with_localized_labels(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(
                tmp,
                "op",
                """
import json, sys
if sys.argv[1:3] == ["account", "list"]:
    print(json.dumps([{"account_uuid": "ACC1", "email": "jan@example.com"}]))
elif sys.argv[1:3] == ["item", "list"]:
    assert sys.stdin.isatty()
    print(json.dumps([
        {"id": "other", "title": "GitHub", "urls": [{"href": "https://github.com"}], "additional_information": "dev"},
        {"id": "ic1", "title": "Konto Apple", "vault": {"id": "v1", "name": "Personal"},
         "urls": [{"href": "https://www.icloud.com/"}], "additional_information": "jan@example.com"},
    ]))
elif sys.argv[1:3] == ["item", "get"]:
    assert sys.stdin.isatty()
    assert "ic1" in sys.argv and "--reveal" in sys.argv and "--vault" in sys.argv and "v1" in sys.argv
    print(json.dumps({
        "id": "ic1",
        "title": "Konto Apple",
        "fields": [
            {"id": "u", "label": "Nazwa użytkownika", "purpose": "USERNAME", "value": "jan@example.com"},
            {"id": "p", "label": "Hasło", "purpose": "PASSWORD", "type": "CONCEALED", "value": "s3cr3t!"},
        ],
    }))
""",
            )
            data, stderr = self.run_helper(["find", "1password"], tmp)
            self.assertEqual(
                data,
                {"state": "filled", "account": "jan@example.com", "password": "s3cr3t!", "title": "Konto Apple"},
            )
            self.assertNotIn("s3cr3t!", stderr)

    def test_1password_multiple_matches_choose_and_account_preference(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(
                tmp,
                "op",
                """
import json, sys
if sys.argv[1:3] == ["account", "list"]:
    print(json.dumps([{"account_uuid": "ACC1", "email": "one@example.com"}]))
elif sys.argv[1:3] == ["item", "list"]:
    print(json.dumps([
        {"id": "a1", "title": "Apple ID", "vault": {"id": "v1", "name": "Personal"},
         "urls": [{"href": "https://appleid.apple.com"}], "additional_information": "one@example.com"},
        {"id": "a2", "title": "iCloud Work", "vault": {"id": "v2", "name": "Work"},
         "urls": [{"href": "https://icloud.com"}], "additional_information": "two@example.com"},
    ]))
elif sys.argv[1:3] == ["item", "get"]:
    item_id = sys.argv[3]
    print(json.dumps({
        "id": item_id,
        "title": "Apple ID" if item_id == "a1" else "iCloud Work",
        "fields": [
            {"purpose": "USERNAME", "value": "one@example.com" if item_id == "a1" else "two@example.com"},
            {"purpose": "PASSWORD", "value": "pw-" + item_id},
        ],
    }))
""",
            )
            data, _ = self.run_helper(["find", "1password"], tmp)
            self.assertEqual(data["state"], "choose")
            self.assertEqual([item["id"] for item in data["items"]], ["a2", "a1"])

            # With --account matching one of them, fills immediately.
            data, _ = self.run_helper(["find", "1password", "--account", "ONE@example.com"], tmp)
            self.assertEqual(data["state"], "filled")
            self.assertEqual(data["account"], "one@example.com")
            self.assertEqual(data["password"], "pw-a1")

            # Explicit get after choosing.
            data, _ = self.run_helper(["get", "1password", "a2", "--vault", "v2"], tmp)
            self.assertEqual(data["state"], "filled")
            self.assertEqual(data["password"], "pw-a2")

    def test_1password_cancelled_and_quick_access_fallback(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(
                tmp,
                "op",
                """
import json, sys
if sys.argv[1:3] == ["account", "list"]:
    print(json.dumps([{"account_uuid": "ACC1", "email": "me@example.com"}]))
else:
    sys.stderr.write("[ERROR] authorization cancelled\\n")
    sys.exit(1)
""",
            )
            data, _ = self.run_helper(["find", "1password"], tmp)
            self.assertEqual(data, {"state": "cancelled"})

            # No configured accounts in op falls back to 1password --quick-access when GUI exists.
            marker = Path(tmp) / "opened.txt"
            write_executable(tmp, "op", 'import sys; print("[]")\n')
            write_executable(
                tmp,
                "1password",
                f"import pathlib, sys; pathlib.Path({str(marker)!r}).write_text(' '.join(sys.argv[1:]))\n",
            )
            data, _ = self.run_helper(["find", "1password"], tmp)
            self.assertEqual(data, {"state": "opened", "note": "quick_access"})
            # Wait briefly for detached child to write marker.
            for _ in range(50):
                if marker.exists():
                    break
                import time
                time.sleep(0.02)
            self.assertEqual(marker.read_text(), "--show")

    def test_rbw_find_and_get(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(
                tmp,
                "rbw",
                """
import json, sys
if sys.argv[1] == "list":
    print("id1\\tGitHub\\tme")
    print("id2\\tApple ID\\tme@example.com")
elif sys.argv[1] == "get":
    assert sys.argv[2:] == ["--raw", "id2"]
    print(json.dumps({"name": "Apple ID", "data": {"username": "me@example.com", "password": "bw-secret"}}))
""",
            )
            data, stderr = self.run_helper(["find", "rbw"], tmp)
            self.assertEqual(
                data,
                {"state": "filled", "account": "me@example.com", "password": "bw-secret", "title": "Apple ID"},
            )
            self.assertNotIn("bw-secret", stderr)

    def test_bw_find(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(
                tmp,
                "bw",
                """
import json, sys
if sys.argv[1:3] == ["list", "items"]:
    print(json.dumps([
        {"id": "b1", "type": 1, "name": "Cloud", "login": {
            "username": "bw@example.com", "password": "bw-pw",
            "uris": [{"uri": "https://www.icloud.com/photos/"}]
        }}
    ]))
""",
            )
            data, _ = self.run_helper(["find", "bw"], tmp, {"BW_SESSION": "tok"})
            self.assertEqual(
                data,
                {"state": "filled", "account": "bw@example.com", "password": "bw-pw", "title": "Cloud"},
            )

    def test_dead_session_leader_reexecs_in_live_session(self):
        with tempfile.TemporaryDirectory() as tmp:
            write_executable(
                tmp,
                "op",
                """
import json, os, sys
sid = os.getsid(0)
assert sid != os.getpid(), "op must not be its own session leader"
assert os.path.exists(f"/proc/{sid}/exe"), "session leader must be alive"
if sys.argv[1:3] == ["account", "list"]:
    print(json.dumps([{"account_uuid": "A1", "email": "me@example.com"}]))
elif sys.argv[1:3] == ["item", "list"]:
    print(json.dumps([{"id": "i1", "title": "iCloud", "urls": [{"href": "https://icloud.com"}], "additional_information": "me@example.com"}]))
elif sys.argv[1:3] == ["item", "get"]:
    print(json.dumps({"id": "i1", "title": "iCloud", "fields": [{"purpose": "USERNAME", "value": "me@example.com"}, {"purpose": "PASSWORD", "value": "ok-pw"}]}))
""",
            )
            r, w = os.pipe()
            pid = os.fork()
            if pid == 0:
                os.setsid()
                pid2 = os.fork()
                if pid2 == 0:
                    os.close(r)
                    import time
                    time.sleep(0.05)
                    env = {"PATH": str(tmp), "PINHOLE_1PASSWORD_OPT_PATH": ""}
                    p = subprocess.run([sys.executable, str(SCRIPT), "find", "1password"], env=env, capture_output=True, text=True)
                    os.write(w, p.stdout.encode())
                    os.close(w)
                    os._exit(p.returncode)
                os._exit(0)
            os.close(w)
            os.waitpid(pid, 0)
            raw = os.read(r, 8192).decode()
            os.close(r)
            data = json.loads(raw)
            self.assertEqual(data["state"], "filled")
            self.assertEqual(data["password"], "ok-pw")


if __name__ == "__main__":
    unittest.main()
