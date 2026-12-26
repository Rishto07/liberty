"""Regression tests for benchmark preparation and verification."""
import shutil
import tempfile
import unittest
from pathlib import Path

import benchmark


class BenchmarkRunnerTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="liberty-bench-test-")
        self.addCleanup(self.temp.cleanup)
        self.workspace = benchmark.prepare(Path(self.temp.name) / "workspace")

    def test_prepare_never_overwrites_existing_workspace(self):
        with self.assertRaises(FileExistsError):
            benchmark.prepare(self.workspace)

    def test_task_a_copy_restores_baseline(self):
        self.assertTrue(benchmark.check(self.workspace, "A", baseline=True))

    def test_verify_rejects_tampered_acceptance_test(self):
        (self.workspace / "py/test_calc.py").write_text("print('fake pass')", encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "acceptance test changed"):
            benchmark.check(self.workspace, "A")

    def test_verify_accepts_preserved_verified_repair(self):
        shutil.copyfile(benchmark.SOURCE / "py/calc.py", self.workspace / "py/calc.py")
        self.assertTrue(benchmark.check(self.workspace, "A"))


if __name__ == "__main__":
    unittest.main()
