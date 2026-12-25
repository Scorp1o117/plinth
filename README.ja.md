[English](README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · **日本語** · [한국어](README.ko.md)

<p align="center"><img src="docs/readme/banner.ja.webp" alt="Plinth：台はできています。あとはモデルだけ" width="100%"></p>

**Plinth は、大規模言語モデルを自分のパソコンで安定して動かすためのアプリです。** モデルを選ぶと、このパソコンで動くかどうかを先に判定し、ダウンロード、起動、アプリとの接続まで引き受けます。無料のオープンソースで、Windows と Linux に対応しています。

<p align="center">
<a href="https://plinth.sc117.org/download/windows/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-windows-dark.ja.svg"><img src="docs/readme/button-windows-light.ja.svg" alt="Windows 版をダウンロード" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/deb/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-deb-dark.svg"><img src="docs/readme/button-deb-light.svg" alt="Linux .deb をダウンロード" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/appimage/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-appimage-dark.svg"><img src="docs/readme/button-appimage-light.svg" alt="Linux AppImage をダウンロード" height="48"></picture></a>
</p>

<p align="center">
<a href="https://plinth.sc117.org/">公式サイト</a> · <a href="https://github.com/Scorp1o117/plinth/releases/latest">リリースノートと SHA-256</a> · <a href="https://github.com/Scorp1o117/plinth/issues/new/choose">問題を報告</a>
</p>

<p align="center">
<a href="https://github.com/Scorp1o117/plinth/releases/latest"><img src="https://img.shields.io/github/v/release/Scorp1o117/plinth?filter=v*&label=%E3%83%AA%E3%83%AA%E3%83%BC%E3%82%B9&color=4b4f52" alt="最新リリース"></a>
<a href="https://github.com/Scorp1o117/plinth/releases"><img src="https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=%E3%83%80%E3%82%A6%E3%83%B3%E3%83%AD%E3%83%BC%E3%83%89&color=4b4f52" alt="総ダウンロード数"></a>
<a href="LICENSE"><img src="https://img.shields.io/github/license/Scorp1o117/plinth?label=%E3%83%A9%E3%82%A4%E3%82%BB%E3%83%B3%E3%82%B9&color=4b4f52" alt="ライセンス"></a>
</p>

<a href="docs/readme/chat.en.webp"><img src="docs/readme/chat.en.webp" alt="Plinth のチャット画面：このパソコンで動くモデルとの会話と、返答ごとの速度（英語表示）" width="100%"></a>

## 先頭を読んでから、ダウンロードを決める

モデルが動くかどうかを決める情報は、ファイルの先頭に書かれています。Plinth はその部分だけを読み、VRAM、メモリ、ディスクの空きと照らし合わせて、動くかどうか、どのバージョンを選べばよいかを知らせます。40 GB をダウンロードし終えてから、動かないと気づく、ということがありません。メモリ使用量と速度は推定値で、画面にもそう表示されます。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/check-dark.ja.svg"><img src="docs/readme/check-light.ja.svg" alt="ファイルの先頭の 1 マスだけが読まれて光り、結果が出ます：Qwen3.8 27B、15.4 GB、収まります。VRAM 15.9 GB のうち約 14.3 GB" width="100%"></picture>

## 接続は一度だけ、モデルは自由に入れ替え

アプリの接続先は plinth であって、特定のモデルではありません。別のモデルを読み込んでもアドレスは変わらないので、アプリ側の設定はそのままで済みます。Cherry Studio、LobeHub、Open WebUI、Chatbox、Cline は OpenAI 形式、Claude Code は Anthropic 形式を使います。Plinth はどちらにも対応しています。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/plug-dark.svg"><img src="docs/readme/plug-light.svg" alt="6 つのアプリが plinth の 6 文字につながっています。下では p がモデルを離して次のモデルにつながり、アプリの接続は保たれます" width="100%"></picture>

## エンジンを替えても、モデルはそのまま

llama.cpp、Strata、PolyStrata、Basalt のどれでも選べます。Plinth がグラフィックボードに合うものを提案し、どれを使うかは自分で決められます。ダウンロードしたモデルは元の場所に置いたままです。変換したコピーが必要なエンジンでは、作る前に確認します。エンジンの更新は、試しに動かしてから古いものと入れ替わり、元に戻すこともできます。

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/engines-dark.svg"><img src="docs/readme/engines-light.svg" alt="エンジンの石板が順にモデルの下へ滑り込み、前の石板を押し出します。モデルは動きません" width="100%"></picture>

## データはこのパソコンの中に

モデルは手元のハードウェアで動くので、会話の内容も手元に残ります。アカウント登録もテレメトリもありません。ほかの端末との共有は、自分でオンにするまで無効です。メッセージが外に出るのは、自分の API キーで外部サービスを設定したときだけで、送信のたびに確認が入ります。[Plinth の接続先（英語）](docs/network-and-privacy.md)

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/home-dark.svg"><img src="docs/readme/home-light.svg" alt="パソコンの画面の中を点が漂い、縁に当たると跳ね返ります。外に出る点はありません" width="100%"></picture>

## そのほかの機能

- **安心できるダウンロード。** すべてのファイルを SHA-256 で検証し、壊れたものは取り込まずに隔離します。入手元は Hugging Face で、初期設定ではまずミラーの `hf-mirror.com` を使います。順番は変更でき、ModelScope も選べます。
- **手持ちのモデルをそのまま。** 同じドライブにあるフォルダーなら、コピーせずに取り込めます。
- **設定は自分好みに。** コンテキスト長、GPU レイヤー数、キャッシュを調整でき、モデルごとに名前付きのプロファイルを複数保存できます。
- **数字で確認。** リアルタイムモニターと、このパソコンでエンジンを比べるベンチマークがあります。

<details>
<summary><b>ほかの画面：モデルを探す、エンジン、リアルタイムモニター</b></summary>

<br>

**モデルを探す。** 検索結果ごとに、このパソコンで動くかどうかを表示します。

<a href="docs/readme/find.en.webp"><img src="docs/readme/find.en.webp" alt="モデルを探す画面：快適に動くと判定されたモデルと、ファイルサイズ、VRAM の推定値、必要なディスク容量（英語表示）" width="100%"></a>

**エンジン。** インストール済みのものと、このグラフィックボードに合うもの。

<a href="docs/readme/engines.en.webp"><img src="docs/readme/engines.en.webp" alt="エンジン画面：4 つのエンジンとインストール済みのビルド（英語表示）" width="100%"></a>

**リアルタイムモニター。** 速度、最初のトークンまでの時間、コンテキスト、VRAM、GPU 使用率。

<a href="docs/readme/monitor.en.webp"><img src="docs/readme/monitor.en.webp" alt="モデル実行中のモニター画面（英語表示）" width="100%"></a>

</details>

## 最初の返事まで 3 ステップ

1. **インストール。** Windows ではインストーラーを実行します。管理者権限は不要です。まだコード署名がないため、SmartScreen の警告が出ます。リリースページの SHA-256 と照合してから、**詳細情報 → 実行** を選んでください。
2. **モデルを選ぶ。** 検索するか、手持ちのファイルを取り込みます。判定を見てから、ダウンロードを確定します。中断しても続きから再開でき、すべてのファイルを検証します。
3. **チャットを始める。** おすすめの設定でモデルを起動し、最初のメッセージを送ります。

Linux では、`.deb` は `sudo apt install ./<ファイル名>` でインストールし、AppImage は実行権限を付けて起動します。必要な環境、FUSE、更新については[インストール（英語）](docs/install.md#linux)をご覧ください。

## アプリをつなぐ

OpenAI 互換サービスを設定できるアプリなら、次の 2 つを入力します。

```text
Base URL: http://127.0.0.1:17870/v1
API key:  plinth
```

Claude Code では、同じアドレスから `/v1` を除いたものを使います。その設定方法、アプリからのモデル切り替え、複数モデルの同時実行、埋め込み、思考をオフにする方法、エラーコードは[アプリの接続（英語）](docs/connect-apps.md)にまとめています。家庭内ネットワークのほかの端末から使う方法は、[LAN アクセスと管理ページ（英語）](docs/network-and-privacy.md#lan-access)をご覧ください。

## 4 つのエンジン

| エンジン | モデルファイル | グラフィックボード |
| --- | --- | --- |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | GGUF をそのまま | 種類を問わず、なしでも可：CUDA、Vulkan、CPU |
| [Strata](https://github.com/Niko1221/Strata) | 専用の `.strata`、または GGUF を一度だけ変換 | NVIDIA、AMD RX 6000 以降、Intel Arc G31 |
| [PolyStrata](https://github.com/simplexai-labs/PolyStrata) | 2 分割の GGUF をそのまま | NVIDIA、AMD RX 5000 以降 |
| [Basalt](https://github.com/jesdga95/basalt) | 専用の `.basalt`、または先に GGUF を変換 | NVIDIA RTX 50 |

**検証した範囲：** Strata、PolyStrata、Basalt を実際に動かしたのは、1 枚の RTX 5070 Ti 16 GB と Qwen4-35B-A3B の組み合わせだけです。ほかのモデルやグラフィックボードも試せますが、起動前に警告が出ます。[グラフィックボード別のエンジンの選び方（英語）](docs/engines.md)

## 近日公開

音声認識、音声合成、画像生成。現時点ではまだ使えません。

## 動作環境と制限

- **Windows** 10 または 11、x64。
- **Linux** x86_64、glibc 2.39 以降（Ubuntu 24.04、Debian 13 など）。動作を確認したのは WSL2 上の Ubuntu 24.04 だけです。ほかのディストリビューションや、パソコンに直接インストールした Linux では確認していません。
- **NVIDIA のグラフィックボードを推奨します。** AMD や Intel、グラフィックボードなしでも試せます。macOS 版はありません。
- **変換には大きな空き容量が必要です。** GGUF を使う場合、Basalt では約 37 GB、Strata では約 25 GB と 1 時間ほどかかります。どちらも始める前に確認します。
- **ダウンロード速度の上限は、まだ設定できません。**
- **LAN 共有は暗号化されません。** 信頼できるネットワークでだけ使い、インターネットには公開しないでください。
- **アプリの画面は、今のところ簡体字中国語と英語だけです。**

Windows にエンジンをブロックされた場合（エラー 4551）や、そのほかの制限については、[インストール、動作環境、既知の制限（英語）](docs/install.md)をご覧ください。

## ドキュメント

以下のドキュメントはすべて英語です。

- [インストール、動作環境、既知の制限](docs/install.md)
- [アプリの接続](docs/connect-apps.md) · [エンジン](docs/engines.md) · [LAN アクセス、管理ページ、プライバシー](docs/network-and-privacy.md)
- [自分の API キーでチャットする](docs/byok-chat-guide.md)
- エージェントやスクリプト向け：[`plinth` コマンド](docs/cli-for-agents.md)。`--json` 出力と決まった終了コードに対応しています。[すぐに使える skill](skills/plinth-cli/SKILL.md) もあります
- [ソースからのビルドと、リポジトリの構成](docs/build-from-source.md) · [コントリビュート](CONTRIBUTING.md)

## 台座に石をひとつ

Plinth は SC117 が作っています。役に立ったと感じたら、[Ko-fi](https://ko-fi.com/sc117)、[Afdian](https://ifdian.net/a/SC117)、[そのほかの方法](https://sc117.org/support/)で応援していただけるとうれしいです。

## ライセンス

[Apache License 2.0](LICENSE)（[NOTICE](NOTICE) 付き）。Copyright 2026 SC117。セキュリティ上の問題は、公開の issue ではなく[非公開で報告](SECURITY.md)してください。

Plinth は、ほかの開発者が作ったエンジンの上に成り立っています。llama.cpp、Strata、PolyStrata、Basalt に感謝します。各エンジンには、それぞれのライセンスが適用されます。検証に使った Qwen4-35B-A3B のファイルは [SC117 の Hugging Face](https://huggingface.co/SC117) にあります。書体は Resource Han Rounded（[OFL 1.1](crates/plinth-desktop/ui/fonts/OFL.txt)）です。Rust クレートは[サードパーティーの権利表示](crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt)に、画像は[画像の権利表示](docs/readme/NOTICE.md)に記載しています。

この日本語訳は、まだ日本語を母語とする人の確認を受けていません。誤訳や不自然な表現に気づいたら、[issue で知らせてください](https://github.com/Scorp1o117/plinth/issues/new/choose)。
