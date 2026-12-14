import importlib.machinery
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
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


if __name__ == "__main__":
    unittest.main()
