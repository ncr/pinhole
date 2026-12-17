import importlib.machinery
import importlib.util
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import types
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "auth" / "pyicloud" / "pinhole-auth"


def load_pinhole_auth(fake_service_cls):
    """Import pinhole-auth with stubbed pyicloud_ipd modules (no network)."""
    pkg = types.ModuleType("pyicloud_ipd")
    base = types.ModuleType("pyicloud_ipd.base")
    exc = types.ModuleType("pyicloud_ipd.exceptions")

    class PyiCloudException(Exception):
        pass

    class PyiCloudFailedLoginException(PyiCloudException):
        pass

    class PyiCloudServiceUnavailableException(PyiCloudException):
        pass

    class PyiCloudConnectionErrorException(PyiCloudException):
        pass

    class PyiCloudAPIResponseException(PyiCloudException):
        def __init__(self, reason, code=None):
            super().__init__(reason)
            self.code = code

    exc.PyiCloudAPIResponseException = PyiCloudAPIResponseException
    base.PyiCloudService = fake_service_cls
    exc.PyiCloudException = PyiCloudException
    exc.PyiCloudFailedLoginException = PyiCloudFailedLoginException
    exc.PyiCloudServiceUnavailableException = PyiCloudServiceUnavailableException
    exc.PyiCloudConnectionErrorException = PyiCloudConnectionErrorException

    saved = {
        name: sys.modules.get(name)
        for name in ("pyicloud_ipd", "pyicloud_ipd.base", "pyicloud_ipd.exceptions")
    }
    sys.modules["pyicloud_ipd"] = pkg
    sys.modules["pyicloud_ipd.base"] = base
    sys.modules["pyicloud_ipd.exceptions"] = exc
    try:
        loader = importlib.machinery.SourceFileLoader("pinhole_auth_mod", str(SCRIPT))
        spec = importlib.util.spec_from_loader("pinhole_auth_mod", loader)
        mod = importlib.util.module_from_spec(spec)
        loader.exec_module(mod)
        return mod
    finally:
        for name, old in saved.items():
            if old is None:
                sys.modules.pop(name, None)
            else:
                sys.modules[name] = old


class PinholeAuthTests(unittest.TestCase):
    def test_expired_session_token_is_cleared_so_retries_never_hit_apple(self):
        calls = []

        class ExpiredService:
            def __init__(self, domain, apple_id, password_provider, cookie_directory):
                calls.append((apple_id, password_provider()))
                # Simulate pyicloud_ipd returning with no webservices after 421.
                self.data = {}

        mod = load_pinhole_auth(ExpiredService)
        with tempfile.TemporaryDirectory() as tmp:
            provider = mod.Provider(Path(tmp))
            session_file = provider.session_path("alice@example.com")
            session_file.write_text(
                json.dumps(
                    {
                        "client_id": "CID-1",
                        "trust_token": "TRUST-1",
                        "session_token": "DEAD-TOKEN",
                        "scnt": "DEAD-SCNT",
                        "session_id": "DEAD-SID",
                    }
                )
            )

            # First check hits Apple once, sees invalid session, and clears the
            # dead session fields while preserving client_id and trust_token.
            with self.assertRaises(mod.ProviderError) as ctx:
                provider.connect("alice@example.com")
            self.assertEqual(ctx.exception.code, "needs_sign_in")
            self.assertEqual(len(calls), 1)
            stored = json.loads(session_file.read_text())
            self.assertEqual(stored, {"client_id": "CID-1", "trust_token": "TRUST-1"})

            # Every subsequent check sees no session_token locally and makes
            # zero network calls to Apple.
            with self.assertRaises(mod.ProviderError) as ctx2:
                provider.connect("alice@example.com")
            self.assertEqual(ctx2.exception.code, "needs_sign_in")
            self.assertEqual(len(calls), 1)

    def test_password_sign_in_clears_stale_session_before_srp(self):
        seen_before_init = []

        class SigningInService:
            def __init__(self, domain, apple_id, password_provider, cookie_directory):
                session_file = Path(cookie_directory) / "aliceexamplecom.session"
                seen_before_init.append(json.loads(session_file.read_text()))
                self.data = {"webservices": {"ckdatabasews": {"url": "https://example.invalid"}}}
                self.requires_2fa = False

        mod = load_pinhole_auth(SigningInService)
        with tempfile.TemporaryDirectory() as tmp:
            provider = mod.Provider(Path(tmp))
            session_file = provider.session_path("alice@example.com")
            session_file.write_text(
                json.dumps(
                    {
                        "client_id": "CID-1",
                        "trust_token": "TRUST-1",
                        "session_token": "DEAD-TOKEN",
                        "scnt": "DEAD-SCNT",
                        "session_id": "DEAD-SID",
                    }
                )
            )

            api = provider.connect("alice@example.com", "secret-pass")
            self.assertIsNotNone(api)
            # Stale session_token/scnt/session_id were cleared BEFORE PyiCloudService ran.
            self.assertEqual(seen_before_init, [{"client_id": "CID-1", "trust_token": "TRUST-1"}])

    def check_stored_session(self, code):
        """Connect with a stored session whose check Apple answers with
        `code`, as pyicloud 1.36 goes about it: (error code, session token)."""

        class CheckingService:
            def __init__(self, domain, apple_id, password_provider, cookie_directory):
                try:
                    self._validate_token()
                except mod.PyiCloudAPIResponseException:
                    raise mod.PyiCloudFailedLoginException("Cannot log in: no password was provided")

            def _validate_token(self):
                raise mod.PyiCloudAPIResponseException("Authentication required for Account.", code)

        mod = load_pinhole_auth(CheckingService)
        with tempfile.TemporaryDirectory() as tmp:
            provider = mod.Provider(Path(tmp))
            provider.session_path("alice@example.com").write_text(json.dumps({"session_token": "TOKEN"}))
            with self.assertRaises(mod.ProviderError) as ctx:
                provider.connect("alice@example.com")
            return ctx.exception.code, provider.session_token("alice@example.com")

    def test_apple_failing_itself_keeps_the_session(self):
        for code in ("500", "502", "504"):
            with self.subTest(code=code):
                self.assertEqual(self.check_stored_session(code), ("unavailable", "TOKEN"))

    def test_session_apple_rejects_is_dropped(self):
        self.assertEqual(self.check_stored_session("421"), ("needs_sign_in", None))


class PinnedIcloudpdTests(unittest.TestCase):
    """The icloudpd pinned in pinhole-auth, the real one, with Apple played
    by a stub: no network but uv's, the first time it fetches it."""

    def test_sign_in_sends_the_frame_id_apple_requires(self):
        # Without X-Apple-Frame-Id Apple answers signin/init 503 for good
        # (since 2026-12-11), which looks like a rate limit and is not.
        uv = shutil.which("uv")
        if not uv:
            self.skipTest("uv is not installed")
        header = re.search(r"^# /// script\n.*?^# ///\n", SCRIPT.read_text(), re.M | re.S).group(0)
        check = header + textwrap.dedent("""
            import json, sys
            from unittest import mock
            from requests import Response, Session
            from pyicloud_ipd.base import PyiCloudService

            sent = []
            def answer(self, method, url, **kwargs):
                sent.append({"url": url, "headers": dict(kwargs.get("headers") or {})})
                response = Response()
                response.status_code = 401
                response.headers["Content-Type"] = "application/json"
                response._content = b"{}"
                return response

            with mock.patch.object(Session, "request", answer):
                try:
                    PyiCloudService("com", "alice@example.com", lambda: "x", cookie_directory=sys.argv[1])
                except Exception:
                    pass
            print(json.dumps(sent))
        """)
        with tempfile.TemporaryDirectory() as tmp:
            script = Path(tmp) / "check.py"
            script.write_text(check)
            run = subprocess.run([uv, "run", "--quiet", "--script", str(script), str(Path(tmp) / "cookies")],
                                 capture_output=True, text=True, timeout=300)
            self.assertEqual(run.returncode, 0, run.stderr)
            first = json.loads(run.stdout.splitlines()[-1])[0]
        self.assertTrue(first["url"].endswith("/signin/init"), first["url"])
        self.assertTrue(first["headers"].get("X-Apple-Frame-Id"))
        self.assertEqual(first["headers"]["X-Apple-Frame-Id"], first["headers"]["X-Apple-OAuth-State"])


if __name__ == "__main__":
    unittest.main()
