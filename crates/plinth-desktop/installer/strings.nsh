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