"""Run the required private catalog tests with the standard library only."""

import os
from pathlib import Path
import unittest


REQUIRED = (
    "PrivateCatalogTest.test_confirm_update_withdraw_and_explicit_rollback",
    "PrivateCatalogTest.test_same_name_from_another_catalog_cannot_replace_a_binding",
    "PrivateCatalogTest.test_init_retries_after_transient_storage_failure",
    "PrivateCatalogTest.test_init_cannot_replace_empty_competing_directory",
    "PrivateCatalogTest.test_failed_init_preserves_replaced_stage_entry_and_old_debris",
    "PrivateCreationTest.test_denied_private_acl_leaves_no_directory",
    "PrivateCatalogTest.test_compare_update_and_rollback_preserves_both_profiles",
    "PrivateCatalogTest.test_compare_does_not_infer_origin_from_name_or_digest",
)
if os.name == "posix":
    REQUIRED += (
        "PrivateCatalogTest.test_posix_private_catalog_rejects_owner_and_mode_mismatches",
    )


class CatalogResult(unittest.TextTestResult):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, **kwargs)
        self.passed = []

    def addSuccess(self, test):
        super().addSuccess(test)
        self.passed.append(test.id())


if __name__ == "__main__":
    loader = unittest.TestLoader()
    loader.testNamePatterns = ["test_private_catalog." + name for name in REQUIRED]
    suite = loader.discover(str(Path(__file__).resolve().parent), pattern="test_private_catalog.py")
    result = unittest.TextTestRunner(verbosity=2, resultclass=CatalogResult).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)
    if not result.testsRun:
        raise SystemExit("No private catalog tests ran")
    for name in loader.testNamePatterns:
        if result.passed.count(name) != 1:
            raise SystemExit(f"Required test must pass exactly once: {name}")
