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

## Editing the site

There is no build step: `site/` is served as it is, apart from the fields in `index.html` and `app.js`.

- Chinese text is in `site/index.html`. English for the same elements is the `EN` table in `site/app.js`, matched by `data-t` and `data-ta`. Text that changes while the page runs is in both languages inside the module that shows it, in `site/js/`.
- Never write a version, size, checksum or download link by hand. Use the fields; an unknown field stops the deployment.
- `site/app.js` loads its modules with `import()` and has no top-level `import`, because the deployment checks it with `node --check`.
- The fonts hold only the characters the site uses. After changing text, run `node scripts/site-fonts.mjs --check`. If it lists characters, rebuild with `node scripts/site-fonts.mjs <folder with the ttf files>`.
- The app screenshot is the chat page, `site/assets/img/chat-zh` (dark) and `chat-en` (light), 2880 x 1800, each as AVIF and WebP and under 120 KB so small text stays sharp on high-density screens. When it changes, update its caption and alternative text in both languages (`show.body` and `show.alt`) so they only mention what the picture shows. Keep addresses and ports out of it. On phones the right side is cropped, so check that the replies and their timing are still visible. The PNG files in `site/assets/screenshots/` and the marks in `site/assets/brand/` are used by the READMEs, so keep their paths.
- Old links still work: `#workflow`, `#benefits`, `#cli`, `#interface`, `#download`, `#details`, `#community`, `?lang=` and the `plinth-lang` key in local storage.
