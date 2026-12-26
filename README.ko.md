[English](README.md) · [简体中文](README.zh-CN.md) · [繁體中文](README.zh-TW.md) · [日本語](README.ja.md) · **한국어**

<p align="center"><img src="docs/readme/banner.ko.webp" alt="Plinth: 받침대는 준비됐습니다. 이제 모델만 올리세요" width="100%"></p>

**Plinth는 대규모 언어 모델을 내 PC에서 안정적으로 실행해 주는 앱입니다.** 모델을 고르면 실행할 수 있는지 먼저 알려 주고, 다운로드와 실행, 앱 연결까지 맡습니다. 무료 오픈 소스이며 Windows와 Linux를 지원합니다.

<p align="center">
<a href="https://plinth.sc117.org/download/windows/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-windows-dark.ko.svg"><img src="docs/readme/button-windows-light.ko.svg" alt="Windows용 다운로드" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/deb/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-deb-dark.svg"><img src="docs/readme/button-deb-light.svg" alt="Linux .deb 다운로드" height="48"></picture></a>
<a href="https://plinth.sc117.org/download/appimage/"><picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/button-appimage-dark.svg"><img src="docs/readme/button-appimage-light.svg" alt="Linux AppImage 다운로드" height="48"></picture></a>
</p>

<p align="center">
<a href="https://plinth.sc117.org/">공식 사이트</a> · <a href="https://github.com/Scorp1o117/plinth/releases/latest">릴리스 노트와 SHA-256</a> · <a href="https://github.com/Scorp1o117/plinth/issues/new/choose">문제 신고</a>
</p>

<p align="center">
<a href="https://github.com/Scorp1o117/plinth/releases/latest"><img src="https://img.shields.io/github/v/release/Scorp1o117/plinth?filter=v*&label=%EB%A6%B4%EB%A6%AC%EC%8A%A4&color=4b4f52" alt="최신 릴리스"></a>
<a href="https://github.com/Scorp1o117/plinth/releases"><img src="https://img.shields.io/github/downloads/Scorp1o117/plinth/total?label=%EB%8B%A4%EC%9A%B4%EB%A1%9C%EB%93%9C&color=4b4f52" alt="총 다운로드 수"></a>
<a href="LICENSE"><img src="https://img.shields.io/github/license/Scorp1o117/plinth?label=%EB%9D%BC%EC%9D%B4%EC%84%A0%EC%8A%A4&color=4b4f52" alt="라이선스"></a>
</p>

<a href="docs/readme/chat.en.webp"><img src="docs/readme/chat.en.webp" alt="Plinth의 채팅 화면: 이 PC에서 실행 중인 모델과의 대화와 답변별 속도(영어 화면)" width="100%"></a>

## 파일 앞부분만 읽고, 받을지 정하세요

모델을 실행할 수 있는지 결정하는 정보는 파일 맨 앞에 있습니다. Plinth는 그 부분만 읽어 VRAM, 메모리, 디스크와 비교하고, 실행할 수 있는지, 어떤 버전을 받아야 하는지 알려 줍니다. 40 GB를 다 받은 뒤에야 안 된다는 걸 알게 되는 일이 없습니다. 메모리 사용량과 속도는 추정치이며, 앱 화면에도 그렇게 표시됩니다.

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/check-dark.ko.svg"><img src="docs/readme/check-light.ko.svg" alt="파일의 첫 칸인 헤더만 읽혀 불이 켜지고 결과가 나옵니다: Qwen3.8 27B, 15.4 GB, 들어갑니다. VRAM 15.9 GB 중 약 14.3 GB" width="100%"></picture>

## 앱은 한 번만 연결하고, 모델은 자유롭게

앱이 연결되는 곳은 특정 모델이 아니라 plinth입니다. 다른 모델을 불러와도 주소가 그대로라서 앱에서 바꿀 것이 없습니다. Cherry Studio, LobeHub, Open WebUI, Chatbox, Cline은 OpenAI 형식을, Claude Code는 Anthropic 형식을 씁니다. Plinth는 두 형식을 모두 지원합니다.

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/plug-dark.svg"><img src="docs/readme/plug-light.svg" alt="여섯 개의 앱이 plinth의 여섯 글자에 꽂혀 있습니다. 아래에서 p가 한 모델을 놓고 다음 모델을 잡는 동안에도 앱은 계속 연결되어 있습니다" width="100%"></picture>

## 엔진을 바꿔도 모델은 그대로

llama.cpp, Strata, PolyStrata, Basalt를 모두 고를 수 있습니다. Plinth가 그래픽 카드에 맞는 엔진을 추천하지만, 결정은 사용자가 합니다. 받아 둔 모델은 제자리에 그대로 있고, 변환한 사본이 필요한 엔진이라면 먼저 물어봅니다. 엔진 업데이트는 시험 실행을 거친 뒤에 기존 버전을 대체하며, 이전 버전으로 되돌릴 수도 있습니다.

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/engines-dark.svg"><img src="docs/readme/engines-light.svg" alt="엔진 석판이 차례로 모델 아래로 미끄러져 들어와 앞의 석판을 밀어냅니다. 모델은 제자리에 있습니다" width="100%"></picture>

## 데이터는 이 PC에 남습니다

모델이 내 하드웨어에서 돌아가므로 대화 내용도 내 PC에 남습니다. 계정을 만들 필요도, 사용 정보 수집(텔레메트리)도 없습니다. 다른 기기와의 공유는 직접 켜기 전까지 꺼져 있습니다. 메시지가 PC 밖으로 나가는 경우는 내 API 키로 외부 서비스를 설정했을 때뿐이며, 보낼 때마다 확인을 받습니다. [Plinth가 연결하는 곳(영어)](docs/network-and-privacy.md)

<picture><source media="(prefers-color-scheme: dark)" srcset="docs/readme/home-dark.svg"><img src="docs/readme/home-light.svg" alt="점들이 컴퓨터 화면 안을 떠다니다 가장자리에 닿으면 튕겨 나옵니다. 밖으로 나가는 점은 없습니다" width="100%"></picture>

## 그 밖의 기능

- **믿을 수 있는 다운로드.** 모든 파일을 SHA-256으로 검사하고, 손상된 파일은 설치하지 않고 격리합니다. 파일은 Hugging Face에서 받으며, 기본적으로는 미러인 `hf-mirror.com`을 먼저 사용합니다. 순서는 바꿀 수 있고 ModelScope도 선택할 수 있습니다.
- **가지고 있는 모델 그대로.** 같은 드라이브에 있는 폴더는 복사하지 않고 가져옵니다.
- **설정은 원하는 대로.** 컨텍스트 길이, GPU 레이어 수, 캐시를 조정할 수 있고, 모델마다 이름을 붙인 프로필을 여러 개 저장할 수 있습니다.
- **숫자로 확인.** 실시간 모니터와, 이 PC에서 엔진을 비교하는 벤치마크가 있습니다.

<details>
<summary><b>스크린샷 더 보기: 모델 찾기, 엔진, 실시간 모니터</b></summary>

<br>

**모델 찾기.** 검색 결과마다 이 PC에서 실행할 수 있는지 알려 줍니다.

<a href="docs/readme/find.en.webp"><img src="docs/readme/find.en.webp" alt="모델 찾기 화면: 원활하게 실행된다고 표시된 모델과 파일 크기, VRAM 추정치, 디스크 공간(영어 화면)" width="100%"></a>

**엔진.** 설치된 엔진과, 이 그래픽 카드에 맞는 엔진.

<a href="docs/readme/engines.en.webp"><img src="docs/readme/engines.en.webp" alt="엔진 화면: 네 가지 엔진과 설치된 빌드(영어 화면)" width="100%"></a>

**실시간 모니터.** 속도, 첫 토큰까지 걸린 시간, 컨텍스트, VRAM, GPU 사용률.

<a href="docs/readme/monitor.en.webp"><img src="docs/readme/monitor.en.webp" alt="모델 실행 중의 모니터 화면(영어 화면)" width="100%"></a>

</details>

## 첫 답변까지 세 단계

1. **설치.** Windows에서는 설치 프로그램을 실행하면 됩니다. 관리자 권한은 필요 없습니다. 아직 코드 서명이 없어서 SmartScreen 경고가 나타납니다. 릴리스 페이지의 SHA-256과 비교한 다음 **추가 정보 → 실행**을 선택하세요.
2. **모델 고르기.** 검색하거나 이미 가지고 있는 파일을 가져옵니다. 판정 결과를 보고 나서 다운로드를 확인하세요. 중단된 다운로드는 이어받을 수 있고, 모든 파일을 검사합니다.
3. **대화 시작.** 추천 설정으로 모델을 시작하고 첫 메시지를 보내세요.

Linux에서는 `.deb`를 `sudo apt install ./<파일 이름>`으로 설치하고, AppImage는 실행 권한을 준 뒤 실행합니다. 요구 사항, FUSE, 업데이트 방법은 [설치 안내(영어)](docs/install.md#linux)에 있습니다.

## 앱 연결하기

OpenAI 호환 서비스를 설정할 수 있는 앱이라면 다음 두 가지를 입력하세요.

```text
Base URL: http://127.0.0.1:17870/v1
API key:  plinth
```

Claude Code에는 같은 주소에서 `/v1`을 뺀 값을 넣습니다. 자세한 설정과 앱에서 모델 전환하기, 여러 모델 동시 실행, 임베딩, 사고 과정 끄기, 오류 코드는 [앱 연결(영어)](docs/connect-apps.md)에 정리되어 있습니다. 집 안의 다른 기기에서도 쓰려면 [LAN 접속과 관리 페이지(영어)](docs/network-and-privacy.md#lan-access)를 참고하세요.

## 네 가지 엔진

| 엔진 | 모델 파일 | 그래픽 카드 |
| --- | --- | --- |
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | GGUF 그대로 | 종류 무관, 없어도 가능: CUDA, Vulkan, CPU |
| [Strata](https://github.com/Niko1221/Strata) | 전용 `.strata`, 또는 GGUF를 한 번 변환 | NVIDIA, AMD RX 6000 이상, Intel Arc G31 |
| [PolyStrata](https://github.com/simplexai-labs/PolyStrata) | 둘로 나뉜 GGUF 그대로 | NVIDIA, AMD RX 5000 이상 |
| [Basalt](https://github.com/jesdga95/basalt) | 전용 `.basalt`, 또는 GGUF를 먼저 변환 | NVIDIA RTX 50 |

**테스트한 범위:** Strata, PolyStrata, Basalt는 RTX 5070 Ti 16 GB 한 장에서 Qwen4-35B-A3B로만 실제로 실행해 봤습니다. 다른 모델과 그래픽 카드도 시도할 수 있으며, 시작하기 전에 Plinth가 경고합니다. [그래픽 카드별 엔진 선택(영어)](docs/engines.md)

## 출시 예정

음성 인식, 음성 합성, 이미지 생성. 아직은 사용할 수 없습니다.

## 시스템 요구 사항과 제한

- **Windows** 10 또는 11, x64.
- **Linux** x86_64, glibc 2.39 이상(예: Ubuntu 24.04, Debian 13). WSL2의 Ubuntu 24.04에서만 테스트했으며, 다른 배포판과 PC에 직접 설치한 Linux에서는 아직 테스트하지 않았습니다.
- **NVIDIA 그래픽 카드를 권장합니다.** AMD, Intel 그래픽 카드나 그래픽 카드 없는 PC에서도 시도할 수 있습니다. macOS 버전은 없습니다.
- **변환에는 공간이 많이 필요합니다.** GGUF를 Basalt에서 쓰려면 약 37 GB, Strata에서 쓰려면 약 25 GB와 한 시간 정도가 필요합니다. 둘 다 시작하기 전에 물어봅니다.
- **다운로드 속도 제한은 아직 설정할 수 없습니다.**
- **LAN 공유는 암호화되지 않습니다.** 신뢰할 수 있는 네트워크에서만 쓰고, 인터넷에는 공개하지 마세요.
- **앱 화면은 현재 중국어(간체)와 영어만 지원합니다.**

Windows가 엔진을 차단하거나(오류 4551) 다른 제한이 궁금하다면 [설치, 요구 사항, 알려진 제한(영어)](docs/install.md)을 참고하세요.

## 문서

아래 문서는 모두 영어로 되어 있습니다.

- [설치, 요구 사항, 알려진 제한](docs/install.md)
- [앱 연결](docs/connect-apps.md) · [엔진](docs/engines.md) · [LAN 접속, 관리 페이지, 개인정보 보호](docs/network-and-privacy.md)
- [내 API 키로 대화하기](docs/byok-chat-guide.md)
- 에이전트와 스크립트용: [`plinth` 명령](docs/cli-for-agents.md). `--json` 출력과 고정된 종료 코드를 지원하며, [바로 쓸 수 있는 skill](skills/plinth-cli/SKILL.md)도 있습니다
- [소스에서 빌드하기, 저장소 구성](docs/build-from-source.md) · [기여하기](CONTRIBUTING.md)

## 받침대에 돌 하나 얹기

Plinth는 SC117이 만듭니다. 도움이 되었다면 [Ko-fi](https://ko-fi.com/sc117), [Afdian](https://ifdian.net/a/SC117) 또는 [다른 방법](https://sc117.org/support/)으로 후원할 수 있습니다.

## 라이선스

[Apache License 2.0](LICENSE), [NOTICE](NOTICE) 포함. Copyright 2026 SC117. 보안 문제는 공개 issue가 아니라 [비공개로 신고](SECURITY.md)해 주세요.

Plinth는 다른 개발자들이 만든 엔진 위에 서 있습니다. llama.cpp, Strata, PolyStrata, Basalt에 감사드립니다. 각 엔진에는 해당 엔진의 라이선스가 적용됩니다. 테스트에 쓴 Qwen4-35B-A3B 파일은 [SC117의 Hugging Face](https://huggingface.co/SC117)에 있습니다. 글꼴은 Resource Han Rounded([OFL 1.1](crates/plinth-desktop/ui/fonts/OFL.txt))입니다. Rust 크레이트는 [서드파티 고지](crates/plinth-desktop/licenses/THIRD-PARTY-NOTICES.txt)에, 이미지는 [이미지 고지](docs/readme/NOTICE.md)에 정리되어 있습니다.

이 한국어 번역은 아직 한국어 원어민의 검토를 받지 않았습니다. 잘못되거나 어색한 부분이 있으면 [issue로 알려 주세요](https://github.com/Scorp1o117/plinth/issues/new/choose).
