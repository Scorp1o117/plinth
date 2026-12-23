"""Run the required private catalog tests with the standard library only."""

import os
from pathlib import Path
import unittest


REQUIRED = (
    "PrivateCatalogTest.test_confirm_update_withdraw_and_explicit_rollback",
    "PrivateCatalogTest.test_update_rollback_preview_scope_and_two_profile_isolation",
    "PrivateCatalogTest.test_same_name_from_another_catalog_cannot_replace_a_binding",
    "PrivateCatalogTest.test_init_retries_after_transient_storage_failure",
    "PrivateCatalogTest.test_init_cannot_replace_empty_competing_directory",
    "PrivateCatalogTest.test_failed_init_preserves_replaced_stage_entry_and_old_debris",
    "PrivateCreationTest.test_denied_private_acl_leaves_no_directory",
    "PrivateCatalogTest.test_compare_update_and_rollback_preserves_both_profiles",
    "PrivateCatalogTest.test_compare_does_not_infer_origin_from_name_or_digest",
    "PrivateCatalogTest.test_submit_preview_and_confirmation_keep_explicit_source_and_version",
    "PrivateCatalogTest.test_restart_withdraw_and_reject_both_old_confirmations",
)
if os.name == "posix":
    REQUIRED += (
        "PrivateCatalogTest.test_posix_private_catalog_rejects_owner_and_mode_mismatches",
    )

BROWSE_REQUIRED = (
    "BrowseTest.test_browse_select_shows_metadata_permissions_and_preview_without_writing",
    "BrowseTest.test_browse_lists_and_selects_versions_by_number_and_share_without_swap",
    "BrowseTest.test_browse_query_filters_snapshot_numbering_and_rechecks_changes",
    "BrowseTest.test_browse_versions_search_distinguish_authors_versions_withdrawal_and_unverified",
    "BrowseTest.test_browse_compare_old_selected_version_is_read_only",
    "BrowseTest.test_browse_compare_old_withdrawn_cross_package_and_unknown_policy",
    "BrowseTest.test_browse_compare_old_rejects_changed_old_and_option_conflicts",
    "BrowseTest.test_browse_releases_lock_while_waiting_and_rejects_stale_withdrawal",
    "BrowseTest.test_browse_other_entry_change_preserves_selected_entry",
    "BrowseTest.test_browse_rejects_same_share_changed_entry_after_revalidation",
    "BrowseTest.test_browse_rejects_raw_catalog_tamper_before_revalidation",
    "BrowseTest.test_browse_revalidate_rejects_changed_key_fields",
    "BrowseTest.test_browse_pec_outputs_only_validated_public_description",
    "BrowseTest.test_browse_pec_cancel_and_withdrawn_have_no_output",
    "BrowseTest.test_browse_pec_changed_same_entry_has_no_output",
    "BrowseTest.test_browse_pec_invalid_description_has_no_output",
    "BrowseTest.test_browse_cancel_leaves_inputs_untouched",
    "BrowseTest.test_browse_unavailable_branches_leave_no_writes",
)

WORKFLOW_REQUIRED = (
    "TwoProfileWorkflowTest.test_author_share_browse_pec_import_update_rollback",
    "TwoProfileWorkflowTest.test_cross_publisher_same_id_version_source_boundary",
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
    patterns = []
    suite = unittest.TestSuite()
    for module, names in (("test_private_catalog", REQUIRED), ("test_browse", BROWSE_REQUIRED),
                          ("test_workflow", WORKFLOW_REQUIRED)):
        module_patterns = [f"{module}.{name}" for name in names]
        loader.testNamePatterns = module_patterns
        patterns.extend(module_patterns)
        suite.addTests(loader.discover(str(Path(__file__).resolve().parent),
                                       pattern=f"{module}.py"))
    result = unittest.TextTestRunner(verbosity=2, resultclass=CatalogResult).run(suite)
    if not result.wasSuccessful():
        raise SystemExit(1)
    if not result.testsRun:
        raise SystemExit("No private catalog tests ran")
    for name in patterns:
        if result.passed.count(name) != 1:
            raise SystemExit(f"Required test must pass exactly once: {name}")
