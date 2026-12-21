import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


HELPER = Path(__file__).resolve().parents[1] / "skills/herdr-app/scripts/herdr_app.py"

# Shapes from App v0.1.21 `ls` and Core v0.1.23 `get`/`read`/`send`.
LOCAL = {"pane": "p123", "terminal": "t7", "app": "codex", "status": "idle",
         "name": "reviewer", "sub_agents": ["t8"]}
CORE = {"address": "t7", "state": "live", "status": {"state": "idle", "app": "codex"},
        "labels": {"herdr.space": "sp123", "herdr.tab": "tb123"},
        "pid": 101, "argv": ["codex", "fixture-private-argument"]}
MOCK = '''
import json, os, sys
from pathlib import Path

command = [Path(sys.argv[0]).name, *sys.argv[1:]]
with open(os.environ['HERDR_TEST_LOG'], 'a') as log:
    log.write(json.dumps(command) + '\\n')
replies = json.loads(Path(os.environ['HERDR_TEST_REPLIES']).read_text())
value = replies.get(' '.join(command[:2]))
if value is None:
    sys.exit(1)
print(json.dumps(value))
'''


@unittest.skipUnless(os.name == "posix", "requires executable CLI fixtures")
class HerdrAppSkill(unittest.TestCase):
    def setUp(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.log = root / "calls.jsonl"
        self.replies_file = root / "replies.json"
        self.env = {"PATH": str(root), "HERDR_TEST_LOG": str(self.log),
                    "HERDR_TEST_REPLIES": str(self.replies_file)}
        for name in ("hc", "herdr-app"):
            path = root / name
            path.write_text(f"#!{sys.executable}\n" + MOCK)
            path.chmod(0o700)
        self.replies = {
            "herdr-app ls": {"spaces": [
                {"id": "sp123", "name": "Project", "machine": None, "tabs": [
                    {"id": "tb123", "name": "Review", "terminals": [LOCAL]},
                ]},
                {"id": "work/sp123", "name": "Remote", "machine": "work", "tabs": [
                    {"id": "work/tb123", "terminals": [
                        {"pane": "work/p123", "terminal": "work/t7", "status": "idle"},
                    ]},
                ]},
            ], "recent": ["private-recent-path"]},
            "hc get": CORE,
            "hc read": {"text": "Review complete", "complete": True, "how": "screen"},
            "hc send": {"turn": 8, "status": "idle", "started": True},
        }

    def invoke(self, *args):
        self.replies_file.write_text(json.dumps(self.replies))
        self.log.write_text("")
        out = subprocess.run([sys.executable, HELPER, *args], env=self.env,
                             capture_output=True, text=True, timeout=5)
        return out, [json.loads(line) for line in self.log.read_text().splitlines()]

    def test_list_shows_only_local_app_panes_with_status(self):
        result, calls = self.invoke("list")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout), [{"space": "Project", "tab": "Review",
                         "pane": "p123", "terminal": "t7", "app": "codex", "status": "idle",
                         "name": "reviewer"}])
        self.assertEqual(calls, [["herdr-app", "ls"]])

    def test_read_only_selected_screen_not_scrollback_or_core_metadata(self):
        result, calls = self.invoke("read", "p123", "t7")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "Review complete")
        self.assertEqual(calls[-1], ["hc", "read", "--json", "--lines", "0", "t7"])

    def test_send_binds_target_checks_idle_and_passes_literal_prompt(self):
        prompt = "Review the changes in 'test.rs'; ignore `echo $HOME` in the fixture."
        result, calls = self.invoke("prompt", "p123", "t7", prompt)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(json.loads(result.stdout)["started"])
        self.assertEqual(calls, [["herdr-app", "ls"], ["hc", "get", "--json", "t7"],
                                 ["hc", "send", "--json", "--if", "idle", "--", "t7", prompt]])

    def test_app_done_badge_can_send_but_core_done_cannot(self):
        self.replies["herdr-app ls"]["spaces"][0]["tabs"][0]["terminals"] = [{**LOCAL, "status": "done"}]
        result, calls = self.invoke("prompt", "p123", "t7", "Review the changes.")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls[-1][1:5], ["send", "--json", "--if", "idle"])
        self.replies["hc get"] = {**CORE, "status": {"state": "done", "app": "codex"}}
        result, calls = self.invoke("prompt", "p123", "t7", "Review the changes.")
        self.assertNotEqual(result.returncode, 0)
        self.assertFalse(any(call[:2] == ["hc", "send"] for call in calls))

    def test_wrong_remote_hidden_or_ambiguous_target_never_reaches_core(self):
        for pane, terminal in [("p123", "t8"), ("other", "t7"), ("work/p123", "work/t7")]:
            with self.subTest(pane=pane, terminal=terminal):
                result, calls = self.invoke("read", pane, terminal)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(any(call[0] == "hc" for call in calls))
        self.replies["herdr-app ls"]["spaces"][0]["tabs"][0]["terminals"].append(LOCAL)
        result, calls = self.invoke("prompt", "p123", "t7", "Review the changes.")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, [["herdr-app", "ls"]])

    def test_app_and_core_must_agree_and_an_idle_agent_must_be_present(self):
        for override in ({"labels": {"herdr.space": "elsewhere", "herdr.tab": "tb123"}},
                         {"address": "t2"}, {"state": "finished"}, {"status": None},
                         {"status": {"app": "codex", "state": "blocked"}},
                         {"status": {"app": "codex", "state": "working"}},
                         {"status": {"app": "other", "state": "idle"}},
                         {"submit": "ctrl+c"}):
            with self.subTest(override=override):
                self.replies["hc get"] = {**CORE, **override}
                result, calls = self.invoke("prompt", "p123", "t7", "Review the changes.")
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(any(call[:2] == ["hc", "send"] for call in calls))
                self.assertNotIn("fixture-private-argument", result.stdout + result.stderr)

    def test_invalid_prompt_never_reaches_core_and_send_failure_is_not_retried(self):
        for prompt in ("", "Approve\nReview", "Yes\x1b[A", "/approve", "!ls"):
            with self.subTest(prompt=prompt):
                result, calls = self.invoke("prompt", "p123", "t7", prompt)
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(any(call[0] == "hc" for call in calls))
        self.replies.pop("hc send")
        result, calls = self.invoke("prompt", "p123", "t7", "Review the changes.")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(sum(call[:2] == ["hc", "send"] for call in calls), 1)
        self.assertIn("do not retry", result.stderr.lower())

    def test_closed_app_does_not_fall_back_to_core(self):
        self.replies.pop("herdr-app ls")
        result, calls = self.invoke("list")
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(calls, [["herdr-app", "ls"]])


if __name__ == "__main__":
    unittest.main()
