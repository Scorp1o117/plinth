; Plinth: installer and uninstaller strings of our own. Included after the language files.
; Chinese and English; any other system language gets English (the first language in tauri.conf.json).

LangString keepUserData ${LANG_ENGLISH} "Uninstalling removes the Plinth program only.$\r$\n$\r$\nYour settings and usage history (in %APPDATA%\Plinth) and the models in your model library stay on this PC. Delete them yourself if you no longer need them."
LangString keepUserData ${LANG_SIMPCHINESE} "卸载只会移除 Plinth 程序本身。$\r$\n$\r$\n你的设置和使用记录（位于 %APPDATA%\Plinth）以及模型库里的模型会保留在这台电脑上，不再需要时可以自己删除。"

LangString keepUserDataDone ${LANG_ENGLISH} "Your settings, usage history and model library were kept."
LangString keepUserDataDone ${LANG_SIMPCHINESE} "已保留你的设置、使用记录和模型库。"

; The entry Plinth added to the user's PATH could not be taken back (the helper failed, or is missing). The uninstaller keeps the
; record in HKCU\Software\SC117\Plinth\CliPathEntry and names the entry here, so nothing is left untraceable. It never touches
; an entry that the user added.
LangString cliPathKept ${LANG_ENGLISH} "Plinth could not remove the entry it added to your user PATH:$\r$\n$\r$\n$CliPathEntry$\r$\n$\r$\nRemove that one entry yourself (Windows Settings > System > About > Advanced system settings > Environment Variables). Other PATH entries were not touched."
LangString cliPathKept ${LANG_SIMPCHINESE} "Plinth 没能移除它加进用户 PATH 的这一项：$\r$\n$\r$\n$CliPathEntry$\r$\n$\r$\n请自己删除这一项（Windows 设置 > 系统 > 关于 > 高级系统设置 > 环境变量）。PATH 里的其他项没有改动。"

; The four messages of `CheckIfAppIsRunning` (installer\process.nsh). Tauri's language files write them with a
; `{{product_name}}` placeholder that the macro replaces at run time; the text below is the same message with the
; name already in it, in both languages, so that no placeholder survives into the compiled language table (which is
; what tools\check-installer-strings.mjs checks, on every string, in every language the setup ships). The macro's
; `StrReplace` then finds nothing to replace and hands the string over unchanged.
; (makensis warns 6030 for a LangString set twice; the override is intended, so the warning is turned off for
; these lines only.)
!pragma warning disable 6030

LangString appRunning ${LANG_ENGLISH} "Plinth is running! Please close it, then try again."
LangString appRunning ${LANG_SIMPCHINESE} "Plinth 正在运行！请先关闭它，然后再试。"

LangString appRunningOkKill ${LANG_ENGLISH} "Plinth is running!$\r$\nClick OK to close it."
LangString appRunningOkKill ${LANG_SIMPCHINESE} "Plinth 正在运行！$\r$\n点击确定以关闭它。"

LangString noPermissionToCloseApp ${LANG_ENGLISH} "Plinth is running, and this setup has no permission to close it. Please close Plinth yourself, then try again."
LangString noPermissionToCloseApp ${LANG_SIMPCHINESE} "Plinth 正在运行，而这个安装程序没有权限关闭它。请自己关闭 Plinth，然后再试。"

LangString failedToKillApp ${LANG_ENGLISH} "Could not close Plinth. Please close it yourself, then try again."
LangString failedToKillApp ${LANG_SIMPCHINESE} "无法关闭 Plinth。请自己关闭它，然后再试。"

!pragma warning default 6030

; ---- The "already installed" page (installer\reinstall.nsh), shown when an older Plinth is installed (issue #36).
; Every message carries both version numbers: `$PlinthInstalledVersion` (the installed one, already worded by
; the page when the registry has none) and `${VERSION}` (this setup's, filled in when the script is compiled).
; The page's first, selected choice is always the one that keeps the user's models, settings and engines; for a
; newer installation it is Cancel. Removing Plinth is not offered here any more: the page says where it lives.

LangString plinthReinstallTitle ${LANG_ENGLISH} "Plinth is already installed"
LangString plinthReinstallTitle ${LANG_SIMPCHINESE} "已安装 Plinth"

LangString plinthReinstallHeader ${LANG_ENGLISH} "Installed $PlinthInstalledVersion → this setup ${VERSION}"
LangString plinthReinstallHeader ${LANG_SIMPCHINESE} "已安装 $PlinthInstalledVersion → 本安装程序 ${VERSION}"

LangString plinthUnknownVersion ${LANG_ENGLISH} "an unknown version"
LangString plinthUnknownVersion ${LANG_SIMPCHINESE} "未知版本"

LangString plinthUpdateMessage ${LANG_ENGLISH} "Plinth $PlinthInstalledVersion is installed. This setup is ${VERSION} and updates it in place: your models, settings and engines stay on this PC, and nothing is deleted.$\r$\n$\r$\nTo remove Plinth, use Windows Settings > Apps, or its uninstaller."
LangString plinthUpdateMessage ${LANG_SIMPCHINESE} "已安装 Plinth $PlinthInstalledVersion，本安装程序是 ${VERSION}，会就地更新：模型、设置和引擎都会保留在这台电脑上，不会删除任何东西。$\r$\n$\r$\n如果要卸载 Plinth，请使用 Windows 设置 > 应用，或它的卸载程序。"

LangString plinthUpdateOption ${LANG_ENGLISH} "Update to ${VERSION} (keeps models and settings)"
LangString plinthUpdateOption ${LANG_SIMPCHINESE} "更新到 ${VERSION}（保留模型和设置）"

LangString plinthRepairMessage ${LANG_ENGLISH} "Plinth ${VERSION} is already installed: the same version as this setup. Repair reinstalls it in place: your models, settings and engines stay on this PC, and nothing is deleted.$\r$\n$\r$\nTo remove Plinth, use Windows Settings > Apps, or its uninstaller."
LangString plinthRepairMessage ${LANG_SIMPCHINESE} "已经安装了 Plinth ${VERSION}，与本安装程序版本相同。修复会就地重新安装：模型、设置和引擎都会保留在这台电脑上，不会删除任何东西。$\r$\n$\r$\n如果要卸载 Plinth，请使用 Windows 设置 > 应用，或它的卸载程序。"

LangString plinthRepairOption ${LANG_ENGLISH} "Repair ${VERSION} (reinstall, keeps models and settings)"
LangString plinthRepairOption ${LANG_SIMPCHINESE} "修复 ${VERSION}（重新安装，保留模型和设置）"

LangString plinthDowngradeMessage ${LANG_ENGLISH} "Plinth $PlinthInstalledVersion is installed, which is newer than this setup (${VERSION}). The default choice cancels: nothing on this PC changes.$\r$\n$\r$\nTo go back to an older version, uninstall Plinth first (Windows Settings > Apps), then run this setup again."
LangString plinthDowngradeMessage ${LANG_SIMPCHINESE} "已安装的 Plinth 是 $PlinthInstalledVersion，比本安装程序（${VERSION}）更新。默认选项是取消：这台电脑上不会有任何改动。$\r$\n$\r$\n如果确实要退回旧版本，请先在 Windows 设置 > 应用 中卸载 Plinth，然后再运行本安装程序。"

LangString plinthDowngradeCancelOption ${LANG_ENGLISH} "Cancel and keep Plinth $PlinthInstalledVersion (recommended)"
LangString plinthDowngradeCancelOption ${LANG_SIMPCHINESE} "取消，保留 Plinth $PlinthInstalledVersion（推荐）"

LangString plinthDowngradeInstallOption ${LANG_ENGLISH} "Install the older version ${VERSION} anyway (keeps models and settings)"
LangString plinthDowngradeInstallOption ${LANG_SIMPCHINESE} "仍然安装较旧的版本 ${VERSION}（保留模型和设置）"

LangString plinthCancelOption ${LANG_ENGLISH} "Cancel and change nothing"
LangString plinthCancelOption ${LANG_SIMPCHINESE} "取消，不做任何改动"

LangString plinthDowngradeCancelled ${LANG_ENGLISH} "Plinth $PlinthInstalledVersion is newer than this setup (${VERSION}); nothing was changed."
LangString plinthDowngradeCancelled ${LANG_SIMPCHINESE} "已安装的 Plinth $PlinthInstalledVersion 比本安装程序（${VERSION}）更新；没有做任何改动。"

LangString plinthWixMessage ${LANG_ENGLISH} "Plinth $PlinthInstalledVersion was installed by a different installer (WiX). This setup removes that installation first and then installs ${VERSION}; your models, settings and engines are not part of it and are kept."
LangString plinthWixMessage ${LANG_SIMPCHINESE} "已安装的 Plinth $PlinthInstalledVersion 是由另一种安装程序（WiX）安装的。本安装程序会先移除那个安装，再安装 ${VERSION}；你的模型、设置和引擎不在其中，会被保留。"

LangString plinthWixOption ${LANG_ENGLISH} "Remove the old installation and install ${VERSION} (keeps models and settings)"
LangString plinthWixOption ${LANG_SIMPCHINESE} "移除旧安装并安装 ${VERSION}（保留模型和设置）"