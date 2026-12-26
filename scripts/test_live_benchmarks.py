"""Offline tests of the live runner; no real provider calls or agent answers."""
import os
import tempfile
import unittest
import urllib.error
from pathlib import Path
from unittest.mock import Mock, patch

import run_live_benchmarks as live


class LiveRunnerTests(unittest.TestCase):
    def test_catalog_rejects_fixtures_and_untrusted_ids(self):
        catalog = {"data": [
            {"id": "gpt-test", "owned_by": "openai-siwc"},
            {"id": "liberty/mock-v1", "owned_by": "liberty-local-fixture"},
            {"id": "liberty/manual-handoff-v1", "owned_by": "liberty-human-handoff"},
            {"id": "../bad", "owned_by": "openai-siwc"},
            {"id": "gpt-test", "owned_by": "openai-siwc"},
        ]}
        self.assertEqual(live.authorized_models(catalog), ["gpt-test"])

    def test_native_config_is_loopback_and_has_unique_session(self):
        config = live.config(8787, "gpt-test", "bench-test", "B")
        provider = config["providers"]["liberty"]
        self.assertEqual(provider["settings"]["baseURL"], "http://127.0.0.1:8787/v1")
        self.assertEqual(provider["settings"]["apiKey"], "{env:LIBERTY_LOCAL_TOKEN}")
        self.assertEqual(provider["headers"]["x-liberty-session-id"], "bench-test")
        self.assertIn({"action": "provider.use", "resource": "*", "effect": "deny"}, config["policies"])
        self.assertIn({"action": "tool.use", "resource": "shell:*", "effect": "deny"}, config["policies"])
        self.assertIn({"action": "edit", "resource": "ts/strings.ts", "effect": "allow"}, config["permissions"])

    def test_environment_does_not_leak_other_provider_keys(self):
        with tempfile.TemporaryDirectory() as temp, patch.dict(os.environ, {
            "OPENAI_API_KEY": "synthetic-key", "AWS_SECRET_ACCESS_KEY": "synthetic-aws",
            "GITHUB_TOKEN": "synthetic-github", "OPENCODE_CONFIG": "untrusted",
            "HTTPS_PROXY": "http://example.invalid",
        }):
            env = live.client_environment(Path(temp), "synthetic-local")
            for key in ("OPENAI_API_KEY", "AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "OPENCODE_CONFIG", "HTTPS_PROXY"):
                self.assertNotIn(key, env)
            self.assertEqual(env["LIBERTY_LOCAL_TOKEN"], "synthetic-local")

    def test_edit_gate_rejects_test_or_config_changes_and_no_op(self):
        prior = {"ts/strings.ts": "old", "ts/strings.test.mjs": "test", "opencode.json": "config"}
        self.assertFalse(live.changes_allowed(prior, prior.copy(), "B"))
        self.assertTrue(live.changes_allowed(prior, {**prior, "ts/strings.ts": "new"}, "B"))
        self.assertFalse(live.changes_allowed(prior, {**prior, "ts/strings.ts": "new",
                                                     "ts/strings.test.mjs": "tampered"}, "B"))
        self.assertFalse(live.changes_allowed(prior, {**prior, "new-file": "new"}, "B"))

    def test_evidence_requires_session_provenance_completion_and_digest(self):
        model, sid = "gpt-test", "bench-test"
        turn = {"session_id": sid, "provider_id": model, "state": "COMPLETED",
                "turn_id": "turn-1", "response_sha256": "a" * 64}
        session = {"session_id": sid, "provider_id": model, "turns": [turn, turn]}
        record = {"id": "turn-1", "model": model, "access_mode": "openai_siwc_plan", "state": "completed"}
        history = {"turns": [record]}
        self.assertEqual(live.completed_siwc_turns(session, history, sid, model), 1)
        self.assertEqual(live.completed_siwc_turns(session, {"turns": [{**record, "access_mode": "deterministic_fixture"}]}, sid, model), 0)
        self.assertEqual(live.completed_siwc_turns(session, history, "wrong-session", model), 0)
        self.assertEqual(live.completed_siwc_turns({**session, "turns": [{**turn, "response_sha256": "fake"}]}, history, sid, model), 0)
        self.assertEqual(live.completed_siwc_turns(session, {"turns": [{**record, "state": "failed"}]}, sid, model), 0)

    def test_credential_from_launcher_is_consumed_and_validated(self):
        synthetic = "a" * 64
        with patch.dict(os.environ, {"LIBERTY_LOCAL_TOKEN": synthetic}):
            self.assertEqual(live.read_credential(use_env=True), synthetic)
            self.assertNotIn("LIBERTY_LOCAL_TOKEN", os.environ)
        with patch.dict(os.environ, {"LIBERTY_LOCAL_TOKEN": "wrong-format"}):
            with self.assertRaises(live.GatewayAuthError):
                live.read_credential(use_env=True)
            self.assertNotIn("LIBERTY_LOCAL_TOKEN", os.environ)

    def test_gateway_401_has_safe_actionable_error(self):
        gateway = live.Gateway(8787, "b" * 64)
        gateway.opener = Mock()
        gateway.opener.open.side_effect = urllib.error.HTTPError(
            "http://127.0.0.1:8787/v1/liberty/status", 401, "unauthorized", {}, None)
        with self.assertRaises(live.GatewayAuthError) as error:
            gateway.get("/v1/liberty/status")
        self.assertIn("Coding Agent Hub", str(error.exception))
        self.assertNotIn(gateway.token, str(error.exception))
        request = gateway.opener.open.call_args.args[0]
        self.assertEqual(request.get_header("Authorization"), "Bearer " + gateway.token)

    def test_invalid_model_rejected(self):
        with self.assertRaises(ValueError):
            live.config(8787, "invalid/model", "bench-test", "B")


if __name__ == "__main__":
    unittest.main()
