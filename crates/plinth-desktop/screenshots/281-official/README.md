# Screen evidence: the official-folder check of a Basalt release folder (issue #281 follow-up 2)

Made by `node tools/proof-basalt-official.mjs`: the real UI modules and stylesheets, served from this folder over
127.0.0.1, driven by a stub bridge in a headless Edge window. Fixture data only: no backend, no engine, no download,
no network beyond the loopback address, and no user data.

The wording of the eyebrow and of the two next-step sentences was changed after these screens were made (the dialog now
says that the release and its checksum may be looked up online, that no engine package is downloaded and nothing is
imported before the confirmation, and that a package already on this PC costs no package download). The layout these
screens show is unchanged; the current words are in `ui/i18n/en.json` and `ui/i18n/zh-CN.json`.

| state | language | window | what it shows | commands the page asked for | file |
|---|---|---|---|---|---|
| entry | en | 1280x800 | the Engines page: the folder nothing vouches for, with the entry | (none) | entry-en-1280x800.png |
| entry | zh-CN | 1280x800 | the Engines page: the folder nothing vouches for, with the entry | (none) | entry-zh-CN-1280x800.png |
| form | en | 1280x800 | the dialog: the release to name and the optional package | (none) | form-en-1280x800.png |
| form | zh-CN | 1280x800 | the dialog: the release to name and the optional package | (none) | form-zh-CN-1280x800.png |
| offer | en | 1280x800 | the offer: source, checksum, traffic, what is compared, next step | engine_official_offer | offer-en-1280x800.png |
| offer | zh-CN | 1280x800 | the offer: source, checksum, traffic, what is compared, next step | engine_official_offer | offer-zh-CN-1280x800.png |
| ready | en | 1280x800 | a package already on disk: no traffic | engine_official_offer | ready-en-1280x800.png |
| ready | zh-CN | 1280x800 | a package already on disk: no traffic | engine_official_offer | ready-zh-CN-1280x800.png |
| offline | en | 1280x800 | no source could vouch for the package (offline) | engine_official_offer | offline-en-1280x800.png |
| offline | zh-CN | 1280x800 | no source could vouch for the package (offline) | engine_official_offer | offline-zh-CN-1280x800.png |
| wrong | en | 1280x800 | a package that is not the official one | engine_official_offer | wrong-en-1280x800.png |
| wrong | zh-CN | 1280x800 | a package that is not the official one | engine_official_offer | wrong-zh-CN-1280x800.png |
| running | en | 1280x800 | the run in flight | engine_official_offer,engine_official_verify | running-en-1280x800.png |
| running | zh-CN | 1280x800 | the run in flight | engine_official_offer,engine_official_verify | running-zh-CN-1280x800.png |
| tampered | en | 1280x800 | the folder differs from the package | engine_official_offer,engine_official_verify | tampered-en-1280x800.png |
| tampered | zh-CN | 1280x800 | the folder differs from the package | engine_official_offer,engine_official_verify | tampered-zh-CN-1280x800.png |
| reconfirm | en | 1280x800 | what was confirmed is no longer what the check would do | engine_official_offer,engine_official_verify | reconfirm-en-1280x800.png |
| reconfirm | zh-CN | 1280x800 | what was confirmed is no longer what the check would do | engine_official_offer,engine_official_verify | reconfirm-zh-CN-1280x800.png |
| cancelled | en | 1280x800 | stopped: nothing imported | engine_official_offer,engine_official_verify,engine_official_cancel | cancelled-en-1280x800.png |
| cancelled | zh-CN | 1280x800 | stopped: nothing imported | engine_official_offer,engine_official_verify,engine_official_cancel | cancelled-zh-CN-1280x800.png |
| done | en | 1280x800 | confirmed: the folder is the official release and is imported | engine_official_offer,engine_official_verify,engine_list | done-en-1280x800.png |
| done | zh-CN | 1280x800 | confirmed: the folder is the official release and is imported | engine_official_offer,engine_official_verify,engine_list | done-zh-CN-1280x800.png |
| form | en | 1024x700 | narrow window | (none) | form-en-1024x700.png |
| form | zh-CN | 1024x700 | narrow window | (none) | form-zh-CN-1024x700.png |
| offer | en | 1024x700 | narrow window | engine_official_offer | offer-en-1024x700.png |
| offer | zh-CN | 1024x700 | narrow window | engine_official_offer | offer-zh-CN-1024x700.png |
| tampered | en | 1024x700 | narrow window | engine_official_offer,engine_official_verify | tampered-en-1024x700.png |
| tampered | zh-CN | 1024x700 | narrow window | engine_official_offer,engine_official_verify | tampered-zh-CN-1024x700.png |
| done | en | 1024x700 | narrow window | engine_official_offer,engine_official_verify,engine_list | done-en-1024x700.png |
| done | zh-CN | 1024x700 | narrow window | engine_official_offer,engine_official_verify,engine_list | done-zh-CN-1024x700.png |
