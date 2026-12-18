# Stable release downloads

Publish the complete application release as GitHub Latest, with versioned Windows and Linux assets, the Windows updater signature and the signed update manifest. Use the same version for the tag, manifest and packages. Keep data releases and previews out of Latest. Prepare the source version and release notes with the product change or on the build ref. No follow-up site or README commit is needed.

Release windows, risk-based review and the release coordinator's controls are in [maintenance-cadence.md](maintenance-cadence.md).

Before rotating the manifest signer, [merge both public keys on main and verify both signatures](update-channel.md#key-rotation). A release-branch change alone leaves Pages unable to publish the new downloads.

The tag workflow has no permissions and signals Pages via workflow_run. Pages runs on the default branch to respect the deployment environment. It reads the stable release directly, never downloads artifacts from the signal job, and checks package URLs, sizes and digests against the manifest. Before rendering, it verifies the original detached signature and its signed file name and version using the desktop manifest public keys. Pages publishes the exact verified bytes and signature without a private key. A missing package or mismatch stops deployment. The existing site remains live.

The README badge follows stable releases. Its three download links open small static redirect pages generated alongside the site. Each includes a manual link. Template fields in site/index.html and site/app.js are filled at deployment time. To preview locally, copy site/ to a staging directory, then run from the repository root with fresh release metadata and the corresponding manifest:

    gh api repos/Scorp1o117/plinth/releases/latest > release.json
    gh release download --repo Scorp1o117/plinth --pattern latest.json --pattern latest.json.minisig
    node --test scripts/render-release-site.test.mjs
    node scripts/render-release-site.mjs release.json latest.json STAGING_DIRECTORY

Verify the public homepage, all three download destinations and /updates/latest.json after publishing. If the release event was suppressed, for example by GITHUB_TOKEN, or an asset was corrected, dispatch pages.yml on main. Never relax the Pages environment rules to allow tag deployments.
