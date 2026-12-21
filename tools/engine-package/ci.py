"""Run the offline package tests and require the verified-stream regression."""

from pathlib import Path
import unittest


class PackageResult(unittest.TextTestResult):
    handoffs = 0

    def addSuccess(self, test):
        super().addSuccess(test)
        if test.id() == ("test_first_launch.FirstLaunchTests."
                         "test_failed_handoff_keeps_the_verified_stream_and_binding"):
            self.handoffs += 1


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.discover(str(Path(__file__).resolve().parent))
    result = unittest.TextTestRunner(verbosity=2, resultclass=PackageResult).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)
    if not result.testsRun:
        raise SystemExit("No engine package tests ran")
    if result.handoffs != 1:
        raise SystemExit("The verified-stream regression must pass exactly once")
