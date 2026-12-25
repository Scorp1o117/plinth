# 接入你的软件

[English](connect-apps.md) · [README](../README.zh-CN.md)

不管当前跑的是哪个模型，所有软件都填同一个地址。同时运行多个模型的完整命令见[命令行说明](cli-for-agents.zh-CN.md)。

## 填什么

**OpenAI 兼容**（Cherry Studio、Chatbox、VS Code、Open WebUI、OpenAI 的 SDK）：

```text
API 地址：http://127.0.0.1:17870/v1
API Key：plinth        # 只在本机用时填任意值都可以，应用的连接指南里用的是这个
```

**Claude Code** 走 Anthropic 接口，那里的地址不带 `/v1`：

```powershell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:17870"
$env:ANTHROPIC_AUTH_TOKEN = "plinth"
claude --model plinth-local
```

`--model` 填 Plinth 里显示的实例名，`plinth-local` 是应用自己放在那里的兜底值。Plinth 会把 Anthropic 格式的请求转给当前模型（本次发布为实验功能）。

**curl**，模型名取 `plinth status --json` 里的 `ready.model`：

```bash
curl http://127.0.0.1:17870/v1/chat/completions -H "Content-Type: application/json" \
     -d '{"model":"<模型名>","messages":[{"role":"user","content":"Say hi"}]}'
```

常用软件的设置说明：[Cherry Studio](https://cherryai.com.cn/docs/zh-cn/pre-basic/providers/) · [LobeHub](https://lobehub.com/docs/usage/providers) · [Open WebUI](https://docs.openwebui.com/getting-started/quick-start/connect-a-provider/starting-with-openai-compatible) · [Chatbox](https://docs.chatboxai.app/en/guides/providers) · [Cline](https://docs.cline.bot/provider-config/openai-compatible)。网页托管版通常连不到你电脑上的地址，请用桌面版。

## 关掉思考

会思考的模型（Qwen3 以及同类模板）回答前先写思考。想直接回答，加上 `"reasoning_effort": "none"`，或
`"chat_template_kwargs": {"enable_thinking": false}`；Anthropic 的 `/v1/messages` 用 `"thinking": {"type": "disabled"}`。
网关会把它们转成当前引擎读的字段（llama.cpp 的聊天模板）；Strata 和 PolyStrata 同样按请求读这些字段。
Basalt 可以按请求关掉思考；要打开，得写明强度，例如 `"reasoning_effort": "medium"`，只写 `enable_thinking: true` 不起作用。
`GET /health` 会说明当前引擎支持哪种。详见 [`cli-for-agents.md`](cli-for-agents.md)。

## 在软件里换模型

Plinth 默认一次运行一个模型，所以在软件里选另一个模型就是切换。请求里点名的模型如果打开了「允许自动加载」，Plinth 会停下正在运行的模型，加载被点名的那个，再用它回答这次请求；`GET /v1/models` 列出可以点名的模型。还有请求没答完时，Plinth 不会停模型：这时新请求得到 `409 switch_busy` 和 `Retry-After`；切换过程中，点名其他模型的请求得到 `409 another_model_loading`，同样带 `Retry-After`。不想要这个行为，可以在设置里关掉「请求要别的模型时切换模型」。

## 同时运行多个模型

要让两个或多个已登记的本地实例常驻在同一个网关后面，用 `plinth instance create` 写实例定义
（模型和对应引擎的构建必须已经装在那个库里），用 `plinth serve --instances` 启动服务这些定义的网关，再用
`plinth instance start <别名>` 分别启动它们；启动其中一个不会停掉另一个。所有命令都用同一个库（设置了
`--library <目录>` 或 `PLINTH_LIBRARY` 就用它，否则用应用当前的库）。`GET /v1/models` 会列出 `/v1` 实际接受的全部
模型名（每个实例的 `alias` 和可选的 `model_alias`），把其中的名字填进请求的 `model` 就能按名选择实例，请求地址用
`plinth serve --instances` 打印的基地址；也可以用 `/i/<别名>/v1/...` 按路径固定实例。桌面端仍只运行工作区里的一个
模型；完整步骤见 [`cli-for-agents.md`](cli-for-agents.md) 的 Instances 一节。

## 两个客户端同时请求

从 `GET /v1/models` 读取每个实例实际可路由的 id（实例的 `alias`，以及可选的 `model_alias`），
把它填进各自客户端的 `model` 字段——例如 [`cli-for-agents.md`](cli-for-agents.md) 的配方里，一个客户端填
`agent`，另一个填 `translate`。请求带 `"stream":true` 时两条流可以同时进行。中途中断或关闭其中一个客户端只会取消那一个
请求：另一条流仍会以 `data: [DONE]` 正常结束，两个实例在 `/v1/models` 中仍是 `loaded:true`、在
`plinth instance list --json` 中仍是 `running`，被中断的别名也能再次应答。停止整个实例是另一件事：
`plinth instance stop <别名>` 会把它的 id 置为 `loaded:false`，正在从它接收的 SSE 流可能中途结束而没有
`data: [DONE]`——不要把这种结果当作完整回复；503 `instance_not_running` 只用于停机后新发起的指名请求。
另一条流可以继续、另一个实例保持运行；需要时用 `plinth instance start <别名>` 单独启动它。不要用 `plinth stop` 取消单个
请求——它会停掉整个网关。
流式命令与恢复检查见 [`cli-for-agents.md`](cli-for-agents.md)；这些步骤针对上面的本地 llama.cpp 实例，不代表所有引擎。

## 聊天和嵌入同时使用

同一个网关里已经加载的独立 embedding 实例（llama.cpp 示例中其定义启用了
`launch.embedding: true`）可以在两条聊天流运行时处理 `/v1/embeddings`。从 `GET /v1/models` 取出它的实际 `id`
（它的 `alias`，或可选的 `model_alias`）填进 `model`。记录的检查在两条聊天流仍活跃时向同一个网关发送了这个请求：

    curl -s "$GATEWAY_URL/v1/embeddings" -H 'Content-Type: application/json' \
      -d '{"model":"embed","input":"Plinth three-way overlap check"}'

`GATEWAY_URL` 用 `plinth serve --instances` 打印的基地址。200 JSON 响应的向量在 `data[0].embedding`，响应的 `model`
标明路由到的实例；向量长度由模型自己决定——记录的检查中 EmbeddingGemma Q3_K 是 768 维，不是其他模型的固定值。两路
聊天流仍在输出时，`/v1/models` 中三个实例的 id 都保持 `loaded:true`，两路聊天继续收到 `[DONE]`。同时加载只是共驻；
真正的并发是在这两条聊天流活跃期间发出这条嵌入请求。是否支持以及向量维度都取决于引擎和模型：这些步骤只覆盖上面的
本地 llama.cpp CPU 实例，不代表所有引擎或 GPU，也不承诺速度或自主编排。

哪些嵌入客户端能用、重排序怎么接，见 [embeddings-gateway.md](embeddings-gateway.md)（英文）。

## 模型 ID 或端点用错

`GET /v1/models` 里的 `loaded:true` 只说明实例已加载，不保证该模型支持你调用的端点。按用途选择
实际 `id`——聊天实例用于 `/v1/chat/completions`，embedding 实例用于 `/v1/embeddings`——并填进 `model`。如果网关返回明确
错误，先对照 `/v1/models` 和实例配置的用途核对 `model` id 与端点，然后在同一网关用修正后的组合重试。在这两次明确
指定 ID 的实测中，请求没有被自动转给另一个实例；不承诺内部别名或下游响应里的 ID 保持不变。在记录的官方 v0.2.0 本地
llama.cpp CPU 检查中，把 embedding ID 用在 chat 得到 HTTP 500
`server_error`，把聊天 ID 用在 `/v1/embeddings` 得到 HTTP 501 `not_supported_error`——这些只是已验证实例上的示例，
不是通用状态码；错误文本、重试行为和恢复方式取决于引擎/模型，也不承诺自动修复。

## 同一模型文件，两个实例 ID

两份定义可以指向同一模型文件但使用不同的别名/model_alias。在记录的官方 v0.2.0
本地 llama.cpp CPU 检查中，`alpha`/`alpha-chat` 和 `beta`/`beta-chat` 从同一个文件同时启动；`/v1/models` 列出全部四个
ID 且都 `loaded:true`——请求时从那里选择对应实例 ID——显式请求分别返回 `alpha-chat` 或 `beta-chat` 响应模型，指标也分别
归属 `alpha` 或 `beta`。执行 `plinth instance stop alpha` 后，点名 `alpha`/`alpha-chat` 的请求返回 503
`instance_not_running`、alias `alpha`，不会
自动改投 `beta`；`beta`/`beta-chat` 继续应答。读取同一个文件并不表示它们共用内存或零额外资源：它们是两个独立引擎
进程/端口，各有自己的内存与上下文开销。这仅覆盖官方 v0.2.0 本地 llama.cpp CPU，不保证 GPU 或其他引擎。

## 正常重启网关

用非默认库时，每条 `plinth instance` 命令都要带同一个 `--library <目录>`（或设置
`PLINTH_LIBRARY`）；`plinth stop` 不读库，而是用 `--url` 指向同一个网关。先正常停止每个实例，再停止网关：
`plinth instance stop alpha --library <目录>`、`plinth instance stop beta --library <目录>`、
`plinth stop --url http://127.0.0.1:<网关端口>`。然后在终端前台运行
`plinth serve --instances --library <目录> --listen 127.0.0.1:<网关端口>`，后续命令另开终端执行。手动启动任何
实例之前先看 `/v1/models`：同库重启后定义和别名仍然列出，`alpha`、`alpha-chat`、`beta`、`beta-chat` 全部
`loaded:false`；点名这些 ID 的请求返回 503 `instance_not_running`，alias 分别对应 `alpha` 或 `beta`，不会被
路由到另一个实例。然后只启动一个实例：`plinth instance start alpha --library <目录>`。在记录的官方 v0.2.0
本地 llama.cpp CPU 检查中，`alpha`/`alpha-chat` 变为 `loaded:true` 并能应答，而 `beta`/`beta-chat` 仍为
`loaded:false`、`beta` 仍停止（请求返回 503、alias `beta`）。这仅覆盖上面的“先停全部实例、再停网关、同库重启”
正常情况，不代表运行中重启网关、崩溃恢复或其他引擎的自动行为。
