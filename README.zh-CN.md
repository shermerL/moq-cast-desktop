# MoQCast

[English](README.md) | 简体中文

[![Windows CI](https://github.com/shermerL/moq-cast-desktop/actions/workflows/windows.yml/badge.svg?branch=main)](https://github.com/shermerL/moq-cast-desktop/actions/workflows/windows.yml?query=branch%3Amain)
[![macOS CI](https://github.com/shermerL/moq-cast-desktop/actions/workflows/macos.yml/badge.svg?branch=main)](https://github.com/shermerL/moq-cast-desktop/actions/workflows/macos.yml?query=branch%3Amain)
[![Linux CI](https://github.com/shermerL/moq-cast-desktop/actions/workflows/linux-appimage.yml/badge.svg?branch=main)](https://github.com/shermerL/moq-cast-desktop/actions/workflows/linux-appimage.yml?query=branch%3Amain)

**发现附近设备，共享屏幕与窗口，实时观看画面与声音。**

MoQCast 是基于 [Media over QUIC](https://moq.dev) 的开源投屏应用，提供 Windows、macOS 和 Linux 原生桌面端。使用「附近设备」可在同一局域网自动发现并直连；也可手动连接兼容的 Relay，通过该服务器共享或观看。多个接收端可以观看同一场共享。

[官网](https://moqtcast.com) · [下载最新版本](https://github.com/shermerL/moq-cast-desktop/releases/latest) · [更新日志](CHANGELOG.md) · [反馈问题](https://github.com/shermerL/moq-cast-desktop/issues)

## 核心特点

- **附近设备发现**：通过 mDNS 查找同一局域网中的设备，无需手动输入地址。
- **屏幕与窗口共享**：使用系统原生采集能力，选择需要共享的内容。
- **一发多看**：多个接收端可以同时观看同一路共享。
- **系统声音共享**：在支持的平台和来源上，将系统声音与画面一起发送。
- **原生播放器**：支持音量调节、静音、全屏，以及视频和音频信息查看。
- **两种连接方式。** 「附近设备」在局域网内直连。选择 Relay 时，发布端和观看端连接同一台可达的服务器，媒体经该服务器转发。
- **诊断日志**：可导出日志，便于反馈连接、采集和播放问题。

## 平台支持

| 平台 | 主要能力 | 安装包 |
| --- | --- | --- |
| Windows | 显示器与窗口共享、鼠标捕获、系统声音、远端播放 | x64 ZIP |
| macOS | 系统选择器中的屏幕与窗口共享、支持来源的系统声音、远端播放 | Universal 2，支持 Apple Silicon 与 Intel |
| Linux | X11 显示器选择、Wayland 屏幕与窗口共享、系统声音、远端播放 | x86-64 AppImage |

声音与选源能力因平台而异：

- Windows 通过「附近设备」或 Relay 开播前，均可选择是否「共享系统声音」。开启后采集整机默认输出设备的声音，包括其他窗口的声音。
- macOS 当前只为应用允许的主显示器来源开启系统声音共享。
- Linux 系统声音通过 PipeWire 采集；X11 当前提供显示器选择，Wayland 的屏幕与窗口由系统 Portal 选择器授权。

## 下载与安装

当前正式版本为 [v0.9.8](https://github.com/shermerL/moq-cast-desktop/releases/tag/v0.9.8)。每个运行包都附有同名的 SHA-256 校验文件。

### Windows

下载并解压 [Windows x64 ZIP](https://github.com/shermerL/moq-cast-desktop/releases/download/v0.9.8/moqcast-windows-v0.9.8.zip)，保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。

屏幕与窗口采集要求 Windows 10 2004 或更新版本，以及支持采集的图形环境。首次运行时，请允许应用通过防火墙访问所在局域网。

### macOS

下载 [macOS Universal 2 ZIP](https://github.com/shermerL/moq-cast-desktop/releases/download/v0.9.8/MoQCast-macOS-0.9.8.zip)，解压后打开 MoQCast。

要求 macOS 14.2 或更新版本；同一安装包支持 Apple Silicon 与 Intel。按系统提示授予屏幕录制和相关音频权限。

当前应用使用 ad hoc 签名，未经过 Apple 公证，首次打开可能需要在系统设置中手动允许。更新应用后，系统也可能要求重新授予采集权限。

### Linux

在[发行页面](https://github.com/shermerL/moq-cast-desktop/releases/tag/v0.9.8)选择与系统匹配的 x86-64 AppImage。可选 Ubuntu 22.04、Ubuntu 24.04、Debian 12 或 Debian 13。

赋予执行权限后运行：

```bash
chmod +x "文件名.AppImage"
./文件名.AppImage
```

Wayland 共享需要桌面环境提供可用的 ScreenCast Portal 与 PipeWire；系统声音共享需要 PipeWire 音频服务。更多系统依赖见 [Linux 说明](linux/README.md)。

Linux X11 使用多台显示器时，请在插拔显示器或调整排列前停止共享，变更后重新选择要共享的显示器再开始。 [问题记录](https://github.com/shermerL/moq-cast-desktop/issues/52)

## 快速开始

新安装默认以 H.264 共享。可在设置中保存其他默认格式，或在开播前只更改本场格式。macOS 单轨共享默认使用屏幕或窗口的原始像素尺寸。每次共享可选 1080p 或 720p 作为发送上限，超出时等比缩小。Windows 的原生横屏 QHD 模式仍仅使用硬件编码。观看端自动选择解码器。共享和观看会优先尝试硬件路径，需要时尝试该格式已接入的软件后端。首次安装即可直接开播或观看。

### 附近设备

1. 在发布端和接收端打开 MoQCast，并连接到同一局域网。
2. 开启附近设备功能，确认设备能够被发现并建立连接。
3. 在发布端进入屏幕共享，选择屏幕或窗口，并按需开启系统声音。
4. 开始共享后，在接收端选择发布设备并点击观看。
5. 其他接收端可以按相同步骤加入，观看同一路共享。

每个接收端独立控制观看音量和静音。切换共享来源前，请先停止当前共享。

**H.264 动态码率试用。** 启动发布端时设置环境变量 `MOQCAST_NEARBY_ADAPTIVE_BITRATE=1`，仅在「附近设备」共享 H.264 时，编码器会跟随当前正在观看的对端中最低的带宽估计调整视频目标码率，并为有人订阅的声音预留带宽；已连接但未观看的对端不会拉低码率。该功能默认关闭，不改变延迟策略、分辨率、帧率或按需采集行为，也不影响 Relay。去掉该变量后重启即可恢复默认行为。

### 通过 Relay 共享

1. 在两端打开「Relay」，输入服务器提供的 `moqt://` 或 `https://` 地址并连接。如服务器使用自签名证书，请填写由管理员提供并核对过的 SHA-256 证书指纹。
2. 发布端选择要共享的屏幕或窗口，按需开启系统声音，再开始共享。Linux X11 只可选择显示器。
3. 在观看端的 Relay 列表选择共享并开始观看。返回列表时播放继续；停止观看后仍可在同一连接上选择下一场。

**H.264 动态码率试用。** 启动发布端时设置环境变量 `MOQCAST_RELAY_ADAPTIVE_BITRATE=1`，编码器会跟随本机到 Relay 的上行带宽估计调整视频目标码率，并为有人订阅的声音预留带宽。分辨率和帧率设置保持不变。此功能不按单个观看端的网络调节，也不影响「附近设备」。去掉该变量后重启即可恢复默认行为。

在可信测试网络中，也可输入 `http://192.168.1.10:4443/demo`。不填指纹时，每次连接都通过明文 HTTP 请求 `/certificate.sha256`，不携带房间路径和查询参数。指纹来源未验证，可能被替换。填写已核实的指纹会跳过该请求。媒体走加密 WebTransport，不回退到明文 WebSocket。建议写明 Relay 端口，必要时让 HTTP 代理绕过该服务器。

如需下次使用同一台服务器，点地址框旁的「保存」即可。保存会立即把协议、主机和端口写入本机记录，无须先连接。已保存的服务器会一直保留，只有再次点「保存」才会替换；改填或连不上另一台地址都不会覆盖它。清空地址后再点「保存」可清除记录。填入的有效 SHA-256 证书指纹会随地址一起保存，并跟随该服务器。路径和查询参数不会落盘，含路径或查询时表单会明示；下次使用时重新填入后点「连接」。重启后仅回填表单，连接仍需手动进行。

**自建 Relay（可选）**。在服务器上运行 `docker pull moqdev/moq-relay:0.17.2` 拉取已联测的官方镜像。部署时按配置设置 TLS 证书、发布与订阅权限，并开放配置中监听的 UDP 端口。[0.17.2 配置示例](https://github.com/moq-dev/moq/blob/moq-relay-v0.17.2/packaging/moq-relay/relay.toml)

## 工作原理

MoQCast 使用 mDNS 发现附近设备，通过 QUIC 与 MoQ 建立媒体发布和订阅连接，并使用原生媒体能力完成采集、编码、解码与播放。

```text
发布端
屏幕／窗口 → 采集与编码 → MoQ
                          ├──→ 接收端 A：解码与播放
                          └──→ 接收端 B：解码与播放
```

底层协议与媒体能力基于 [moq-dev/moq](https://github.com/moq-dev/moq)。协议和库的说明见 [MoQ 文档](https://moq.dev)。

## 常见问题

### 可以通过互联网远程投屏吗？

可以。发布端和观看端都需要能访问同一台兼容的 Relay。分别连接后，在发布端开始共享，再从观看端的 Relay 目录选择该场。两端也可以继续使用附近设备在同一局域网直连。

### 系统声音包含麦克风吗？

系统声音共享采集系统输出，不等同于麦克风输入；可用范围取决于平台与所选来源。

### 不同版本可以互相连接吗？

建议所有设备使用同一版本。底层协议与媒体接口仍在演进，不保证任意历史版本之间互通。

## 开发

桌面应用使用 Rust `1.98.1`。各平台的系统依赖与构建步骤见对应说明：

| 目录 | 内容 |
| --- | --- |
| [windows/](windows/README.md) | Windows 原生应用 |
| [mac/](mac/README.md) | macOS 原生应用 |
| [linux/](linux/README.md) | Linux 原生应用 |
| [shared/](shared/) | 三端共享的界面和基础模块 |

```bash
git clone https://github.com/shermerL/moq-cast-desktop.git
cd moq-cast-desktop
```

从仓库根目录进入对应平台目录，选择一组命令运行。

Windows（PowerShell）：

```powershell
cd windows
cargo run --locked --release
```

macOS：

```bash
cd mac
cargo run --locked
```

Linux：

```bash
cd linux
cargo run --locked --release
```

如需诊断，可在对应平台目录使用相同的原生构建依赖，单独启动下列工具。它用合成画面分别检查这个构建的硬件与软件编解码路径，结果只存放在工具自己的配置目录。要单测一条路径并输出 JSON，在命令末尾追加 `-- --local-codec-check H.265 decode hardware`。

```bash
cargo run --locked --release --features codec-check --bin moqcast-codec-check
```

`main` 是稳定与发布线，使用固定的上游 MoQ `main` 基线；`dev` 用于基于上游 MoQ `dev` 的开发。

## 贡献与反馈

参与开发前请阅读 [贡献指南](CONTRIBUTING.md)。

反馈问题时，请提供应用版本、操作系统和设备信息、发布端与接收端的平台、复现步骤、预期与实际结果，以及导出的诊断日志。界面问题可以附上截图；上传前请检查日志与截图中是否包含个人信息。

## 许可证

本项目可按 [Apache License 2.0](LICENSE-APACHE) 或 [MIT License](LICENSE-MIT) 任选其一使用。

## 致谢

感谢 Luke Curley、[moq-dev/moq](https://github.com/moq-dev/moq) 社区以及所有贡献者。
