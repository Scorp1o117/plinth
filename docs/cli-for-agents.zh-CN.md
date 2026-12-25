# 给 Agent 和脚本用的 plinth 命令

[English（完整契约）](cli-for-agents.md) · [README](../README.zh-CN.md)

这是中文摘要。每条命令打印什么、会写什么、守着哪条线，以[英文完整契约](cli-for-agents.md)为准。

Windows 上 `plinth.exe` 装在应用旁边（默认 `%LOCALAPPDATA%\Plinth`；设置里有「把 plinth 加入我的 PATH」，默认关闭，只改当前用户的 PATH）；Linux 的 deb 把它装到 `/usr/bin/plinth`，AppImage 把它放在包内的 `usr/bin/plinth`。它是给脚本和编程 Agent 准备的：没有命令读 stdin，输出为英文，`--json` 是全局参数（`PLINTH_JSON=1` 对整个会话生效）。

- 加 `--json` 时，stdout 是**一个 JSON 对象**，带 `"schema": 1`；会一直运行下去的命令（`run`、`serve`、`gateway`、`quickstart`、`metrics live`）则是一行一个对象，每行有 `"event"` 名字。
- 失败时 stderr 是一个对象，stdout 什么都不输出，例如 `{"schema":1,"error":{"code":"model_not_found","params":{"id":"x"},"message":"no model \"x\" in the library"}}`。
- 退出码就是结论：

| 退出码 | 含义 |
| ---: | --- |
| 0 | 完成 |
| 1 | 出错；加 `--json` 时原因在 stderr |
| 2 | 检查没过：指纹过期、文件损坏或哈希不符、模型放不下、某个守护条件拒绝 |
| 3 | 找不到：没有这个模型、文件、对象或仓库；那个地址上没有服务在答 |
| 4 | 因为引擎或模型正在运行或加载而拒绝 |
| 5 | 工作完成前被取消 |
| 6 | 引擎更新失败；旧版本还在用 |
| 64 | 用法错误 |

```powershell
$plinth = Join-Path (Get-ItemProperty 'HKCU:\Software\SC117\Plinth').'(default)' 'plinth.exe'
& $plinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json    # 只看文件头判断能不能跑，退出 0
& $plinth models fit <模型> --json                          # 退出 0 放得下，2 放不下
& $plinth download <仓库> <文件> --dry-run --json            # 问一次会写多少，什么都不写
& $plinth download <仓库> <文件> --modelscope-endpoint https://modelscope.cn  # 按设置的来源顺序下载
& $plinth cache scan --json                                 # 列出清理时可以删的残留，什么都不写
& $plinth run <模型.gguf> --json                            # ready 那一行带 api_base 和 model
```

现成的 Agent skill 在 [skills/plinth-cli](../skills/plinth-cli/SKILL.md)。

## 多个实例

同时运行多个模型、两个客户端、聊天加嵌入、停止和重启的做法，中文说明在[接入你的软件](connect-apps.zh-CN.md#同时运行多个模型)。
