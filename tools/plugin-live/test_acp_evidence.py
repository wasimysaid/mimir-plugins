"""Tests for evidence assertions, not renderer/agent substitutes."""
import runpy
import unittest
import subprocess
import tempfile
from pathlib import Path

EVIDENCE = runpy.run_path(str(Path(__file__).with_name("acp-evidence.py")))


def update(kind, status, call_id="one"):
    return {"params": {"update": {"sessionUpdate": kind,
            "status": status, "toolCallId": call_id}}}


class EvidenceAssertions(unittest.TestCase):
    def test_public_message_identity_is_required_and_groups_only_matching_ids(self):
        def message(identity, text, kind="agent_message_chunk"):
            return {"method": "session/update", "params": {"update": {
                "sessionUpdate": kind, "messageId": identity,
                "content": {"type": "text", "text": text}}}}
        live = [message("one", "same"), message("two", "same"), message("one", " tail"),
                message("notice:live", "Checkpoint notice")]
        replay = [message("one", "same tail"), message("two", "same"),
                  message("notice:replay", "Checkpoint notice")]
        self.assertEqual(EVIDENCE["durable_public_messages"](live), {"one": "same tail", "two": "same"})
        self.assertEqual(EVIDENCE["durable_public_messages"](live), EVIDENCE["durable_public_messages"](replay))
        self.assertEqual(EVIDENCE["durable_public_messages"]([message("user", "prompt", "user_message_chunk")]), {})
        for kind in ("agent_message_chunk", "user_message_chunk"):
            for identity in (None, ""):
                with self.subTest(kind=kind, identity=identity), self.assertRaises(AssertionError):
                    EVIDENCE["durable_public_messages"]([
                        message("notice:valid", "notice"), message(identity, "missing", kind)])

    def test_pushed_metadata_matches_listing_without_treating_omitted_as_null(self):
        def frame(**fields):
            return {"params": {"sessionId": "session", "update": {
                "sessionUpdate": "session_info_update", **fields}}}
        frames = [frame(title="Example", updatedAt="time-a"), frame(updatedAt="time-b")]
        listing = {"sessions": [{"sessionId": "session", "title": "Example", "updatedAt": "time-b"}]}
        self.assertEqual(EVIDENCE["assert_metadata_matches_listing"](frames, listing, "session"),
                         {"title": "Example", "updatedAt": "time-b"})
        with self.assertRaises(AssertionError):
            EVIDENCE["assert_metadata_matches_listing"](frames + [frame(title=None)], listing, "session")


    def test_one_card_with_progress_and_terminal_state(self):
        frames = [update("tool_call", "in_progress"),
                  update("tool_call_update", "in_progress"),
                  update("tool_call_update", "completed")]
        self.assertEqual(EVIDENCE["cards"](frames)["cards"], 1)

    def test_unsettled_duplicate_and_out_of_order_calls_fail(self):
        start = update("tool_call", "in_progress")
        end = update("tool_call_update", "completed")
        for frames in ([start], [end, start], [start, end, end],
                       [start, end, start, end]):
            with self.subTest(frames=frames), self.assertRaises(AssertionError):
                EVIDENCE["cards"](frames)

    def test_orphan_and_late_progress_fail(self):
        start = update("tool_call", "in_progress")
        progress = update("tool_call_update", None)
        end = update("tool_call_update", "completed")
        for frames in ([progress, start, end], [start, end, progress]):
            with self.subTest(frames=frames), self.assertRaises(AssertionError):
                EVIDENCE["cards"](frames)


    def test_source_inventory_includes_untracked_and_deleted_but_not_ignored(self):
        with tempfile.TemporaryDirectory(dir=EVIDENCE["REPO"] / "target") as tmp:
            root = Path(tmp)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            (root / "tracked.rs").write_text("old")
            (root / ".gitignore").write_text("ignored/\n")
            subprocess.run(["git", "-C", str(root), "add", "."], check=True)
            (root / "new.rs").write_text("new")
            (root / "ignored").mkdir()
            (root / "ignored/secret").write_text("not source")
            before = EVIDENCE["source_manifest"](root)
            self.assertIn("new.rs", before)
            self.assertNotIn("ignored/secret", before)
            (root / "new.rs").write_text("changed")
            (root / "tracked.rs").unlink()
            after = EVIDENCE["source_manifest"](root)
            self.assertNotEqual(before["new.rs"], after["new.rs"])
            self.assertEqual(after["tracked.rs"], {"deleted": True})


    def test_redaction_retains_public_content(self):
        root = Path("/isolated/evidence")
        actual = EVIDENCE["sanitize"]({"api_key": "never-record-this",
            "content": [{"text": "/isolated/evidence/file.txt Bearer test-token"}],
            "status": "completed"}, root)
        self.assertEqual(actual, {"api_key": "[REDACTED]",
            "content": [{"text": "$RUN/file.txt [REDACTED]"}], "status": "completed"})


if __name__ == "__main__":
    unittest.main()
