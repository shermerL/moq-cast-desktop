# 更新日志 / Changelog

本文件记录 MoQCast Desktop 的重要版本变更。

This file documents notable changes to MoQCast Desktop.

## 0.9.8 - 2027-01-02

### 中文

MoQCast Desktop v0.9.8 更新了 Windows、macOS 和 Linux 的音视频传输组件，并改进了 Mac 播放 H.264 和 H.265 视频时的内存管理。

#### 更新

- **恢复播放。** 重新读取视频时，传输层会根据请求允许的延迟选择起点。如果读取中的缓存失效，会重新请求所需数据。
- **Mac 视频解码。** VideoToolbox 解码器保存解码参数后，可以释放提供这些参数的原始视频帧。
- **组件版本。** `moq-net` 和 `moq-tokio` 升至 0.22.6，`hang` 升至 0.22.7，`moq-video`、`moq-audio` 和 `moq-mux` 升至 0.22.11。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

MoQCast Desktop v0.9.8 updates media transport on Windows, macOS and Linux and improves memory management during H.264 and H.265 playback on Mac.

#### Changes

- **Resuming playback.** The transport selects a starting point based on the requested latency budget. If cached data expires during a read, the transport requests the data again.
- **Video decoding on Mac.** The VideoToolbox decoder can release the source frame once it has copied the parameters needed for decoding.
- **Component versions.** Updated `moq-net` and `moq-tokio` to 0.22.6, `hang` to 0.22.7, and `moq-video`, `moq-audio` and `moq-mux` to 0.22.11.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.9.7 - 2026-12-31

### 中文

MoQCast Desktop v0.9.7 新增附近设备扫码邀请、视频格式兼容提示和音视频码率统计。Mac 支持原始分辨率共享，同时优化了附近设备发现和界面操作体验。

#### 更新

- **扫码邀请。** 在「附近」生成一次性二维码，同一局域网内的设备扫码并确认后即可加入。二维码有效期为 60 秒，每个二维码仅可使用一次。
- **原始分辨率共享。** Mac 共享屏幕和窗口时默认使用原始分辨率，保留更多画面细节，也可选择 1080p 或 720p 上限。编码器无法启动时，将保留已选共享来源，方便调整视频格式或分辨率后重试。
- **视频格式兼容提示。** 开始共享前，可以查看附近设备对所选视频格式的支持情况，帮助选择合适的编码格式。
- **音视频码率统计。** 在『播放统计』中点击『开始采样』，即可分别查看视频和音频的实际接收码率。
- **媒体健康诊断。** 开启开发者模式后，可以查看发送码率，以及编码、传输、解码和画面显示等环节的运行状态。
- **附近设备优化。** 改善设备发现与连接体验，修复 Mac 和 Windows 上附近设备数量与实际列表不一致的问题。
- **界面优化。** 修复切换选项时按钮和文字跳动、设置内容变化时弹窗位置偏移的问题。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

MoQCast Desktop v0.9.7 introduces QR code invitations for nearby devices, video format compatibility hints, and separate audio and video bitrate statistics. Mac users can now share at the original resolution. This release also improves device discovery and interface stability.

#### Changes

- **QR code invitations.** Generate a single-use QR code in Nearby. Devices on the same local network can scan it and confirm to join. Each code expires after 60 seconds.
- **Original resolution on Mac.** Screen and window sharing now uses the original resolution by default to preserve more detail. You can also choose a 1080p or 720p limit. If the encoder cannot start, MoQCast keeps your source selected so you can adjust the video format or resolution and try again.
- **Video format compatibility.** Check whether nearby devices support your selected video format before sharing.
- **Audio and video bitrates.** Select Start sampling in Playback statistics to see incoming video and audio bitrates separately.
- **Media diagnostics.** Developer mode provides outgoing bitrate statistics and diagnostics for encoding, transport, decoding, and display.
- **Nearby improvements.** Improved device discovery and connection handling. Fixed a mismatch between the Nearby device count and the device list on Mac and Windows.
- **Interface improvements.** Fixed buttons and text shifting when switching options, and prevented the settings dialog from moving when its contents change.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.9.6 - 2026-12-24

### 中文

MoQCast Desktop v0.9.6 新增共享分辨率选择，优化附近设备发现，并将 [moq-dev/moq](https://github.com/moq-dev/moq) 的传输组件升级到 0.22.4，音视频组件升级到 0.22.5。

#### 更新

- **共享分辨率。** 开播前可选择 720p 或 1080p 上限。超出上限的画面会等比缩小，保留完整内容。Windows 的原生横屏 QHD 模式仍仅使用硬件编码。
- **附近设备。** 在设备详情中查看对方声明的音视频收发格式。设备信息不完整或过期时，应用会重新查询，帮助恢复设备列表。
- **硬件编解码。** 在支持的硬件和驱动上，Windows 恢复 AV1 硬件编码及 VP9、AV1 硬件解码，Linux 恢复 NVIDIA NVENC 的 AV1 编码。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

MoQCast Desktop v0.9.6 adds per-share resolution limits, improves Nearby discovery and updates the [moq-dev/moq](https://github.com/moq-dev/moq) transport components to 0.22.4 and media components to 0.22.5.

#### Changes

- **Sharing resolution.** Choose a 720p or 1080p limit before sharing. Larger images scale down without cropping or changing the aspect ratio. Native landscape QHD on Windows still requires hardware encoding.
- **Nearby.** Device details show the audio and video formats a peer reports it can send and receive. MoQCast queries incomplete or expired records again to help rediscover devices.
- **Hardware codecs.** On supported hardware and drivers, Windows regains AV1 encoding and VP9 and AV1 decoding. Linux regains AV1 encoding through NVIDIA NVENC.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.9.5 - 2026-12-17

### 中文

在 macOS、Windows 和 Linux 上统一采用 [moq-dev/moq](https://github.com/moq-dev/moq) 0.22.0 的传输和音视频组件。「附近设备」和 Relay 都使用这些内置组件来发送和接收共享画面与声音，无需另行安装 SDK。

#### 更新

- **纯视频播放。** 调整没有音轨时的播放时序，减少视频组切换时的停顿。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

The macOS, Windows and Linux apps now use the same transport and media components from [moq-dev/moq](https://github.com/moq-dev/moq) 0.22.0. Nearby and Relay use these built-in components to send and receive video and audio. No separate SDK installation is required.

#### Changes

- **Video-only playback.** Adjusted playback timing for streams without audio to reduce stalls at video group boundaries.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.9.0 - 2026-12-10

### 中文

通过「附近设备」或 Relay 共享和观看时，MoQCast 优先使用所选视频格式的硬件编码器或解码器。如果硬件无法处理当前格式，且应用有可用的同格式软件实现，就自动回退。新安装仍默认使用 **H.264**。

#### 更新

- **默认格式与本场选择。** 在设置中保存常用共享格式，也可以在开播前只为本场选择 H.264、H.265、AV1、VP8 或 VP9。本场选择不会覆盖已保存的默认值。
- **观看与诊断。** 观看端自动选择解码器，播放信息显示实际收到的视频格式。开发者模式可查看本场使用的编解码后端。编解码检测已拆为可单独从源码构建的诊断工具，直接开播或观看无需先做检测。
- **设备与地址。** 可用设备短标识区分同名的附近设备。连接 Relay 后，点击状态栏地址即可复制服务器的协议、主机和端口，并看到复制成功提示。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

When sharing or watching through Nearby or a relay, MoQCast tries a hardware encoder or decoder for the selected video format first. If the hardware cannot handle it, the app falls back to a software implementation for the same format when one is available. **H.264** remains the default on a new installation.

#### Changes

- **Default and per-session formats.** Save a preferred sharing format in Settings, or choose H.264, H.265, AV1, VP8, or VP9 for a single session before sharing. A per-session choice leaves your saved default intact.
- **Playback and diagnostics.** The player selects the decoder automatically and shows the received video format in playback information. Developer mode shows the codec backend used for the session. The codec checker is a separate tool you can build from source. You can share or watch without running it.
- **Devices and addresses.** Short device IDs help distinguish nearby devices with the same name. When connected to a relay, click its address in the status bar to copy the scheme, host, and port. A confirmation appears when the address is copied.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.8.3 - 2026-12-09

### 中文

通过「附近设备」或 Relay 共享时，现在可以在开播前将「视频格式」选为 **VP8** 或 **VP9**。默认仍为 **H.264**。观看端会自动选择可解码的视频轨。

#### 更新

- **VP8 和 VP9 共享与观看。** Windows、macOS 和 Linux 均随包提供 libvpx，支持这两种格式的软件编解码，无需另外安装编解码器。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

When sharing through Nearby or a relay, you can now choose **VP8** or **VP9** under **Video format** before you start. **H.264** remains the default. The player automatically selects a video track it can decode.

#### Changes

- **VP8 and VP9 sharing and playback.** Windows, macOS, and Linux include libvpx for software encoding and decoding of both formats. No separate codec installation is required.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.8.2 - 2026-12-09

### 中文

通过「附近设备」或 Relay 共享时，现在可以在开播前将「视频格式」选为 **AV1**。默认仍为 **H.264**。观看端会自动选择可解码的视频轨。

#### 更新

- **AV1 共享与观看。** Windows、macOS 和 Linux 均内置 libaom，可使用软件编码和解码 AV1，无需单独安装编解码器。

#### 下载与安装

- **Windows** 提供 x64 ZIP。解压后保留同目录的 `licenses` 文件夹，运行 `moqcast-windows.exe`。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple 芯片和 Intel Mac。解压后打开 MoQCast。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个下载包均附同名的 SHA-256 校验文件。Windows 的校验值对应下载的 ZIP。

### English

When sharing through Nearby or a relay, you can now choose **AV1** under **Video format** before you start. **H.264** remains the default. The player automatically selects a video track it can decode.

#### Changes

- **AV1 sharing and playback.** Windows, macOS, and Linux include libaom for software AV1 encoding and decoding. No separate codec installation is required.

#### Downloads and installation

- **Windows** ships as an x64 ZIP. Extract it, keep the `licenses` folder next to `moqcast-windows.exe`, and run the executable. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware.
- **macOS** ships as a Universal 2 app for Apple silicon and Intel Macs running macOS 14.2 or later. Extract the ZIP and open MoQCast. The app is ad hoc signed and has not been notarized by Apple. You may need to allow the first launch or grant screen recording permission again after an update.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each download has a matching SHA-256 checksum file. On Windows, verify the downloaded ZIP.

## 0.8.1 - 2026-12-08

### 中文

通过「附近设备」或 Relay 共享时，现在可以在开播前将「视频格式」选为 **H.265（HEVC）**。默认仍为 **H.264**。观看端会自动选择可解码的视频轨，无需手动设置。

#### 更新

- **H.265 支持。** 共享端需要可用的 H.265 编码器，观看端需要相应的解码器。Linux 版本使用 NVIDIA NVENC 编码、NVDEC 解码。
- **Windows 附近设备系统声音。** 「共享系统声音」默认开启，开播前可手动关闭，只共享画面。开启时会共享整机默认输出的声音，包括其他应用的声音。
- **保存 Relay 服务器。** 点击地址框旁的「保存」，即可记住一台服务器及已填写的 SHA-256 证书指纹。下次打开会自动填入服务器地址。如果地址含路径或查询参数，请补全后再点「连接」。编辑地址后，只有再次点击「保存」才会替换原记录。

#### 下载与安装

- **Windows** 提供 x64 EXE。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。Relay 共享默认关闭系统声音。开启后会采集默认输出设备上的声音，可能包含其他应用。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple Silicon 和 Intel Mac。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。通过 Relay 共享主显示器时可选择系统声音。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个安装包均附 SHA-256 校验文件。

### English

When sharing through Nearby or a relay, you can now choose **H.265 (HEVC)** under **Video format** before you start. **H.264** remains the default. The player automatically selects a video track the device can decode.

#### Changes

- **H.265 support.** The sharing device needs an H.265 encoder, and the viewing device needs an H.265 decoder. On Linux, MoQCast uses NVIDIA NVENC for encoding and NVDEC for decoding.
- **System audio in Nearby on Windows.** **Share system audio** is on by default. Turn it off before sharing to send video only. When enabled, it shares the default output device, including sounds from other apps.
- **Save a relay server.** Click **Save** next to the address to remember one server and any SHA-256 certificate fingerprint you entered. The server address is filled in the next time you open the app. If it includes a path or query parameters, re-enter them before clicking **Connect**. Edits replace the saved entry only when you click **Save** again.

#### Downloads and installation

- **Windows** ships as an x64 EXE. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware. System audio is off by default for relay sharing. Enabling it captures the default output device and may include sound from other apps.
- **macOS** ships as a Universal 2 app for Apple Silicon and Intel Macs running macOS 14.2 or later. The app is ad hoc signed and has not been notarized by Apple. You may need to approve the first launch or grant screen recording permission again after an update. Relay sharing supports system audio when sharing the main display.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each package includes a SHA-256 checksum file.

## 0.8.0 - 2026-12-04

### 中文

Windows、macOS 和 Linux 现在都支持通过 **Relay 共享和观看**。同一局域网内仍可使用「附近设备」直连。

#### 更新

- **Relay 共享与观看。** 支持手动输入 `moqt://` 或 `https://` 地址，使用系统信任的证书，或填写 SHA-256 证书指纹。 自建 Relay 可使用已联测的官方 Docker 镜像 [`moqdev/moq-relay:0.17.2`](https://hub.docker.com/r/moqdev/moq-relay/tags?name=0.17.2)。
- **附近设备发现。** 修复了稍晚开启「附近设备」的一端可能找不到先上线设备的问题。对端只有 IPv6 链路本地地址时，只要能识别对应网卡，也可以建立连接。
- **播放与操作。** macOS 改用 GPU 呈现视频。Windows 改善了音频状态变化或时间戳出现空档时的播放连续性。
- **播放统计与诊断。** 可手动开始采样，对照最近 60 秒的解码输出帧率和界面接收新帧的速率；音视频负载码率暂未提供。设置中可为下次观看选择自动或仅软解。

#### 下载与安装

- **Windows** 提供 x64 EXE。屏幕和窗口采集需要 Windows 10 2004 或更新版本及受支持的图形设备。Relay 共享默认关闭系统声音。开启后会采集默认输出设备上的声音，可能包含其他应用。
- **macOS** 提供 Universal 2 应用，支持 macOS 14.2 及以上的 Apple Silicon 和 Intel Mac。应用采用 ad hoc 签名，未经 Apple 公证。首次打开可能需要手动允许，更新后可能需要重新授予屏幕录制权限。通过 Relay 共享主显示器时可选择系统声音。
- **Linux** 提供 Ubuntu 22.04、Ubuntu 24.04、Debian 12 和 Debian 13 的 x86-64 AppImage。选择对应发行版，执行 `chmod +x "文件名.AppImage"` 后运行。共享系统声音需要 PipeWire。

每个安装包均附 SHA-256 校验文件。

### English

Windows, macOS, and Linux now support **sharing and watching through a relay**. Devices on the same local network can still connect directly using Nearby.

#### Changes

- **Relay sharing and playback.** Enter a `moqt://` or `https://` address. You can use a system-trusted certificate or enter the certificate’s SHA-256 fingerprint. To host your own relay, use the official Docker image tested with Desktop, [`moqdev/moq-relay:0.17.2`](https://hub.docker.com/r/moqdev/moq-relay/tags?name=0.17.2).
- **Nearby discovery.** Fixed an issue that could prevent devices from finding peers that were already online when Nearby was enabled. A peer with only an IPv6 link-local address can now be reached when the corresponding network interface is known.
- **Playback and controls.** macOS now renders video on the GPU. On Windows, playback is smoother when the audio state changes or there is a gap in audio timestamps.
- **Playback statistics and diagnostics.** Start sampling to compare the decoder’s output frame rate with the rate at which the UI receives new frames over the last 60 seconds. Audio and video payload bitrates are currently unavailable. In Settings, you can choose automatic or software-only decoding for the next viewing session.

#### Downloads and installation

- **Windows** ships as an x64 EXE. Screen and window capture require Windows 10 version 2004 or later and supported graphics hardware. System audio is off by default for relay sharing. Enabling it captures the default output device and may include sound from other apps.
- **macOS** ships as a Universal 2 app for Apple Silicon and Intel Macs running macOS 14.2 or later. The app is ad hoc signed and has not been notarized by Apple. You may need to approve the first launch or grant screen recording permission again after an update. Relay sharing supports system audio when sharing the main display.
- **Linux** ships as x86-64 AppImages for Ubuntu 22.04, Ubuntu 24.04, Debian 12, and Debian 13. Choose the build for your distribution and run `chmod +x "filename.AppImage"` before launching it. System audio sharing requires PipeWire.

Each package includes a SHA-256 checksum file.

## 0.7.0 - 2026-10-24

### 中文

- 全新三端桌面界面，统一本机共享、附近设备、播放器、设置与设备详情，并内嵌字体。
- 改善按钮悬停与点击反馈、音量控制和来源列表滚动，统一设备状态及观看、共享操作权限。
- 统一关闭附近设备时的媒体停止与连接清理，修复连接建立期间地址更新及 macOS 连接替换的取消处理。
- Linux 启动时自动开启附近设备；macOS 挂起与恢复期间保留用户的关闭意图。
- 修复 Windows 和 macOS 播放时丢失颜色矩阵与范围信息的问题。
- 补齐详细模式下的 mDNS、QUIC 连接诊断，保护日志导出源文件，并修复 Linux 安装包校验文件的可搬移性。

### 已知问题

- 部分 Linux 环境下，其他设备连接至 Linux 可能失败。
- Windows 观看时可能出现声音继续、视频画面卡住的情况。

### English

- Introduce a redesigned desktop interface across all three platforms, with consistent sharing, nearby devices, playback, settings, and device details, plus bundled fonts.
- Improve button feedback, volume controls, and source-list scrolling; align device states and the availability of watch and share actions.
- Align media shutdown and connection cleanup when Nearby is turned off; fix address updates during connection setup and cancellation of pending connection replacements on macOS.
- Enable Nearby on Linux startup and preserve the user's Nearby-off intent across macOS suspend and resume.
- Preserve color matrix and range information during Windows and macOS playback.
- Extend detailed mDNS and QUIC diagnostics, protect source logs during export, and make Linux package checksum files portable.

### Known issues

- Connections from other devices to Linux may fail in some environments.
- Windows playback may freeze the video while audio continues.

## 0.6.1 - 2026-10-11

### 中文

- 修复 Linux 重复发现附近设备时可能中断正在建立的连接的问题。
- 更新三端 mDNS 发现组件，改善设备服务改名后的离线通知处理。
- 改善附近设备的多地址连接，减少单个不可达地址对连接建立的影响。

### English

- Fix pending connections being interrupted when nearby devices are rediscovered on Linux.
- Update mDNS discovery across desktop platforms to improve goodbye handling after service renaming.
- Improve connection establishment for nearby devices with multiple addresses, reducing the impact of an unreachable candidate.

## 0.6.0 - 2026-10-09

### 中文

- Windows 支持选择屏幕或窗口共享，并捕获鼠标指针。
- Linux 支持 X11 显示器选择和 Wayland 系统选择器中的窗口共享，优化 X11 采集效率。
- 三端播放器新增音量、静音和播放信息面板，简化工具栏。
- 改善播放连续性、音画同步及共享停止时的资源清理。
- 更新媒体与传输依赖，统一构建和诊断日志中的版本来源。

### English

- Select a screen or window to share on Windows, with mouse cursor capture.
- Select displays on X11 and share windows through the Wayland system picker, with more efficient X11 capture.
- Add volume, mute, and playback information controls across desktop platforms, and simplify the player toolbar.
- Improve playback continuity, audio/video synchronization, and cleanup when sharing stops.
- Update media and transport dependencies and unify build provenance in diagnostics.

## 0.5.0-dev.1 - 2026-09-02

### 中文

- 更新桌面界面与应用图标，统一附近设备、屏幕共享、观看和设置页面。
- 改善设备列表点击、列表高度和播放器控制栏布局。
- 改进附近设备发现暂时中断时的屏幕路由状态处理。
- 首次提供 macOS Universal 2 预发布包，支持屏幕共享、主显示器系统音频共享和远端播放。
- 修复 macOS 无音轨视频播放时可能累积延迟的问题。

### English

- Refresh the desktop interface and application icons across Nearby, Screen share, Watch, and Settings.
- Improve device-row interaction, list sizing, and player control layout.
- Improve screen-route handling during transient nearby discovery loss.
- Introduce the macOS Universal 2 preview with screen sharing, main-display system audio sharing, and remote playback.
- Fix accumulating playback delay for video-only streams on macOS.

## 0.4.1-dev.4 - 2026-08-30

### 中文

- 改进 Linux 和 Windows 的附近设备扫描、离线设备清理和本机身份显示

### English

- Improve Nearby scanning, offline device cleanup, and local device identity on Linux and Windows

## 0.4.1-dev.3 - 2026-08-26

### 中文

- 改善 Linux 远端音频播放的音画同步、短时抖动容忍与播放器布局
- 改善 Windows 远端音频在短时网络抖动下的连续性
- Linux 和 Windows 增加本地诊断日志
- Linux 和 Windows 观看端不再转发远端媒体，避免多个播放端相互影响

### English

- Improve Linux remote audio/video synchronization, brief jitter tolerance, and player layout
- Improve Windows remote audio continuity during brief network jitter
- Add local diagnostic logs on Linux and Windows
- Prevent Linux and Windows viewers from forwarding remote media to avoid interference between viewers

## 0.4.1-dev.2 - 2026-08-24

### 中文

- Linux 和 Windows 已迁移至当前 moq-dev dev 基线，统一使用 `moq-tokio`、`moq-audio` 和 `moq-video`
- Linux 兼容较旧的 PipeWire 0.3 头文件

### English

- Migrate Linux and Windows to the current moq-dev dev baseline with `moq-tokio`, `moq-audio`, and `moq-video`
- Support older PipeWire 0.3 headers on Linux

## 0.4.1-dev.1 - 2026-08-23

### 中文

- Linux 和 Windows 支持发现并连接同一局域网内的 MoQCast 设备
- Linux 支持发布屏幕与系统音频，并播放远端屏幕与音频
- Windows 支持发布屏幕与系统音频，并播放远端屏幕与音频
- Windows 支持选择兼容 1080p 或原生 QHD H.264 编码策略
- 改善 Linux 设备与音频选项的选择状态显示

### English

- Discover and connect to MoQCast devices on the same LAN from Linux and Windows
- Publish the screen and system audio, and play remote screen and audio on Linux
- Publish the screen and system audio, and play remote screen and audio on Windows
- Select compatible 1080p or native QHD H.264 encoding policies on Windows
- Improve selected states for Linux device and audio options
