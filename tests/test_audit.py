import unittest

from audit import commands, features, invocations


class AuditTests(unittest.TestCase):
    def test_python_entry_points(self):
        self.assertEqual(
            list(invocations("python -c 'print(1)'\npython3 script.py\npython -m json.tool\npython < script.py")),
            [("inline", "print(1)"), ("script", None), ("module", None), ("stdin", None)],
        )

    def test_tab_stripping_heredoc(self):
        source = "python - <<-'PY'\n\timport json\n\tprint(json.dumps(42))\n\tPY\n"
        self.assertEqual(
            list(invocations(source)),
            [("stdin", "import json\nprint(json.dumps(42))\n")],
        )

    def test_multiple_heredocs_are_not_attributed_to_the_wrong_command(self):
        source = "cat <<A | python - <<B\nignored\nA\nprint(42)\nB\n"
        self.assertEqual(list(invocations(source)), [("stdin", None)])

    def test_nested_codex_command_is_inert_data(self):
        command = 'await tools.exec_command({cmd: "python -c \'print(42)\'"})'
        self.assertEqual(list(commands("exec", command)), ["python -c 'print(42)'"])

    def test_features_count_imports_and_calls_without_running(self):
        code = "from pathlib import Path\nraise RuntimeError('never run')\nprint(Path('x').read_text())"
        found = features(code)
        self.assertTrue({"import:pathlib", "call:print", "method:read_text"} <= found)


if __name__ == "__main__":
    unittest.main()
