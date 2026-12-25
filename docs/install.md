# Install, requirements and known limits

[简体中文](install.zh-CN.md) · [README](../README.md)

## Windows

Download [the Windows installer](https://plinth.sc117.org/download/windows/) and run it. It installs for the current user in `%LOCALAPPDATA%\Plinth`, so there is no administrator prompt. The installer has no Windows code signature yet, so SmartScreen will warn: compare the SHA-256 in the release, then choose **More info → Run anyway**.

If you placed a split GGUF by hand inside your library (`models/local/<model>/`), the desktop model list may not show it, and the import dialog refuses a folder already inside the library. [Hand-placed split GGUF: a read-only preview with an explicit path](hand-placed-model-preview.md) explains how to check it with `plinth run <first-shard> --dry-run` without moving, copying or registering the files, or changing the list (quoted paths with spaces and standard split names included).

## Linux

Plinth ships Linux packages built on the pinned `ubuntu-24.04` runner: the **deb** for Debian/Ubuntu and derivatives, and the **AppImage** for everything else. Direct download: [.deb](https://plinth.sc117.org/download/deb/) · [AppImage](https://plinth.sc117.org/download/appimage/).

In the download directory, replace `VERSION` with the version in the downloaded filename and run the command for your package.

```bash
sudo apt install ./Plinth_VERSION_amd64.deb   # pulls in the runtime dependencies, WebKitGTK among them
```

```bash
chmod +x Plinth_VERSION_amd64.AppImage && ./Plinth_VERSION_amd64.AppImage
```

Both packages need glibc 2.39 or newer — Ubuntu 24.04+ or Debian 13+; Debian 12 and older will not run this build. The deb declares the WebKitGTK 4.1 runtime (`libwebkit2gtk-4.1-0`, with GTK 3 and libsoup 3) and names GTK 3 as `libgtk-3-0t64 | libgtk-3-0`, so `apt` resolves it on Ubuntu 24.04 (where the package is `libgtk-3-0t64`) and on the older name; the AppImage bundles what it needs, including the vendor-neutral GL/EGL dispatch libraries `libEGL.so.1`, `libGL.so.1`, `libGLX.so.0` and `libGLdispatch.so.0`, so a host without `libegl1` still starts it, but it may still not start on a distribution whose system libraries are much older or newer. The AppImage also carries the command line at `usr/bin/plinth`, first on the PATH the app and the processes it starts see, so `plinth --version` works from its environment; the deb installs the same command at `/usr/bin/plinth`. On a system without FUSE the AppImage cannot mount directly: run `./Plinth_VERSION_amd64.AppImage --appimage-extract-and-run`, or `--appimage-extract` and then `squashfs-root/AppRun`. The engine catalogs carry Linux packages (llama.cpp, Strata CUDA and AMD HIP builds, PolyStrata and Basalt CUDA builds), and GPU detection reads `/sys/class/drm`.

Earlier Linux tests ran on Ubuntu 24.04 under WSL2 with an RTX 4080 SUPER — the release build, `plinth hw` hardware detection, a llama.cpp CUDA smoke run (6/6), the deb install plus the GUI's first screen, and the AppImage extracted plus GUI. Other distributions and bare-metal Linux have not been exercised yet, and starting Strata and Basalt on Linux is still best-effort. The packages are unsigned. From 0.1.7 the app updates them itself: an AppImage downloads the next release, checks the SHA-256 and the size from `latest.json`, and replaces itself without root; a `.deb` install downloads the new package and shows the `sudo apt install ./Plinth_<version>_amd64.deb` command for you to run (Plinth never runs `sudo`). From 0.1.8 the manifest can also arrive through a mirror, with its detached `latest.json.minisig` beside it and the sources tried in order. Plinth 0.1.9 requires a valid signature ([update-channel.md](update-channel.md)). On Windows the installer remains the supported path. Details and limits: [linux-updates.md](linux-updates.md).

## Requirements and known limits

- **Windows 10/11 x64 and Ubuntu 24.04 x86_64 are tested; other distributions, and bare-metal Linux, have not been exercised yet**, and there is no macOS build. Linux needs glibc 2.39 or newer (Ubuntu 24.04+, Debian 13+; Debian 12 and older will not run this build). An NVIDIA CUDA card is recommended; AMD, Intel and the processor alone run through llama.cpp and the engines' own packages.
- **The Windows installer has no Authenticode signature.** SmartScreen may warn on first run. Check the SHA-256 on the release page. The Windows in-app updater verifies the installer signature. The app and engine manifests use separate signing keys.
- **Engines are downloaded on demand, never bundled.** The specialist engines were verified on one model family, on one PC; another model is offered with a warning and the engine decides. A GGUF on Basalt is converted first (about 37 GB, only after you agree, and slower than a native pack), and a Strata conversion today is about 25 GB and about 60 minutes.
- **PolyStrata maps about 11.5 GB of per-layer table into RAM.** With less free memory than the verified run had it pages from disk, so loading is slower; Plinth warns rather than refusing.
- **A two-card Strata start can size a context past the model's trained window.** The verified Qwen4-35B-A3B GGUF declares 1,048,576 tokens and Plinth caps there, while Strata treats 262144 as the trained window unless rope scaling is passed, so the pair-sized `--max-context 563456` makes the engine warn; keeping the context inside the trained window, or passing `--rope-scaling yarn --rope-scale 2.15`, is a Strata follow-up that Plinth did not do as of 0.1.8.
- **`nvfp4` conversation memory works on PolyStrata and Basalt, and there is no MXFP8 cache option.** The cache list offers `f16`, `q8_0`, `q4_0` and `nvfp4`; a plan refuses `nvfp4` for Strata and llama.cpp by name, and the engine that has the format decides whether the model and card can take it. `nvfp4` (#216) was tested in code and has not been measured on real hardware.
- **Windows and Linux limit the desktop app to one instance per data directory.** That app can manage multiple engine instances.
- **Estimates are estimates.** Video memory, loading progress and non-live speed are worked out from this PC and the file headers, and the interface marks them as such. Downloads cannot be speed-limited yet.

## If the engine will not start

**The engine will not start: Windows says "应用程序控制策略已阻止此文件" / "this file has been blocked by your application control policy", with `os error 4551`.**

Plinth's engines are unsigned builds, and Windows' security policy refuses to start a program it cannot vouch for: **Smart App Control** on or in its evaluation mode, a **WDAC** or **AppLocker** policy a machine or an administrator turned on, or an antivirus that quarantined the download. The failure is about the engine binary, not about the model, the download or Plinth: the file is on disk and was verified, and `CreateProcess` refused to run it. Plinth now names that in the error (`Windows blocked the engine`, with the blocked path) and says it on the engine card and the prepare page before you start. Any one of these fixes it: turn Smart App Control off under **Windows Security → App & browser control → Smart App Control** (Windows cannot turn it back on without reinstalling; evaluation mode is the middle setting); if you administer a **WDAC** (App Control for Business) or **AppLocker** policy, add an allow rule for the `engines` folder in that policy — Smart App Control itself has no allowlist, only on, evaluation and off, and family editions of Windows have no policy editor, so there is nowhere to add such a rule for it; or move the model library to another drive (Settings → Storage) so the engine is installed somewhere the policy does not cover. To check the state yourself: `Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' VerifiedAndReputablePolicyState` — `0` is off, `1` is on, `2` is evaluation mode.
