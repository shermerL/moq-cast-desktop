# MoQCast Windows

本目录是 `moq-cast-desktop` 单一桌面仓库的完整 Windows 桌面端实现，与同级 `linux/` 保持平台代码隔离。独立的轻量 discovery tray 与 loopback presence bridge 位于 [`windows-lite/`](../windows-lite/README.md)。本目录不包含 Linux 或 Android 平台代码。

当前 Windows 桌面端已经包含 W1/W2 发现与安全会话基础、deterministic mesh、共享 Origin、单路屏幕发布，以及远端 screen catalog 订阅和 Live Player。Nearby 根据上游 `should_dial` 自动直连，不提供手动 Connect/Disconnect；短暂 mDNS Lost 不会拆除健康 QUIC session。屏幕发布固定使用 `moqcast.screen/<local-peer-id>`，观看与发布互斥，停止媒体不会拆除 mesh。

界面由 shared-ui 内嵌 Noto Sans SC，统一中文与英文正文，默认字重400；等宽日志保留等宽字体并使用中文后备。字体与 SIL Open Font License 见 `../shared/ui/assets/fonts/`。

屏幕发布使用 moq-video 的 Windows Graphics Capture（WGC）。开播时默认使用 H.264，可为本场共享选择 H.265、AV1、VP8 或 VP9。WGC 要求 Windows 10 2004（build 19041）或更新系统及受支持的图形设备；旧系统会明确拒绝采集，不回退到 Desktop Duplication/GDI。

兼容模式默认最大发送分辨率为 1080p，也可在「附近设备」和 Relay 开播前为本场选择 720p。两档均以 30 fps 为目标。较大来源按比例缩至 1920 × 1080 或 1280 × 720 范围内，竖屏交换长短边，小窗口不放大。例如，2560 × 1600 的画面在 720p 档会发送 1152 × 720。自动选择时优先尝试 Media Foundation，打开 H.264 硬件编码器失败时可尝试 OpenH264。

原生 QHD 模式仅允许在开播时选择 2560 × 1440 的横屏来源，要求所选格式具有可用的硬件编码器，无法启动时会直接报错。该模式不使用兼容模式的分辨率上限。

选择 AV1 共享时，默认构建优先尝试 Media Foundation 硬件编码。兼容模式下若硬件编码器无法打开，可改用 libaom。原生 QHD 仍要求硬件编码。新观众从带有序列头、可直接显示的关键帧开始观看。普通帧重复附带序列头时，观看会延续当前视频组。

系统音频只采集默认 render endpoint 的 WASAPI loopback，不申请或采集麦克风；PCM 被规范化为 48 kHz stereo Opus，并与视频共享 publication Clock。音频采集或编码失败只更新独立音频状态，不结束视频发布。首版安全支持 mono/stereo mix format，多声道输出设备会明确标为不支持而不会按未知 channel mask 静默下混。

观看 VP9（Profile 0）和 AV1 的 8 位 4:2:0 画面时，默认构建优先尝试 Media Foundation 的 D3D11 解码路径。系统解码器无法打开，或在首帧前拒绝该码流时，播放器会在同一视频轨上改用 libvpx（VP9）或 libaom（AV1）。VP8 继续使用 libvpx。

远端播放会从 Hang catalog 选择同一 broadcast 中受支持的 Opus 或 PCM rendition，复用 pinned `moq-audio` 的 decoder 与 CPAL/WASAPI 默认输出设备。音频订阅和设备生命周期运行在独立任务中，因此设备打开、track 结束或输出失败不会阻塞视频首帧，也不会结束视频播放。当前只提供 bounded jitter/resample 播放，不宣称已经完成严格的音画时钟同步。

WGC 后端已合入 moq-dev/moq release，鼠标由 WGC 的 cursor 设置控制。无边框依赖 Windows 版本及系统授权，无法关闭时保留系统捕获边框。应用在共享开始前列出当前可捕获的显示器和可见窗口，并按来源类型和 opaque id 重新核对选择；共享中不能切换来源。窗口标题或尺寸在刷新时变化不会被误判为新窗口，关闭窗口会结束发布，已起播的窗口最小化时暂停新画面，恢复后由后端继续采集；起播前已最小化的窗口需要先还原。Windows 客户端启动后，「附近设备」的「共享系统声音」默认开启，可在开播前关闭；本次运行中后续 Nearby 共享沿用所选值。Relay 每场默认关闭。开启时 WASAPI 采集整机默认输出，即使只共享一个窗口也可能包含其他应用的声音；关闭时仅发布视频。

兼容模式在编码前缩放，系统仍可能采集原尺寸画面。窗口尺寸变化导致重新打开采集时，沿用本场上限。「共享信息」中的发送尺寸以编码器实际输出为准。原生 QHD 模式只在开播时检查来源尺寸，窗口大小改变后可能跟随新尺寸重新编码。

依赖固定到 moq-dev/moq release `e26c130011c5808ed6b64abc329400312426e4af`，manifest、Cargo.lock 与构建来源保持一致。Windows 通过 Cargo patch 复用同基线的 `../linux/vendor/moq-video`；Media Foundation 解码器先协商输入及 NV12 输出类型，再开始流处理。缺少 HEVC 后端时，观看端自动尝试同一目录中的其他支持轨。采集接入上游 `encode::Capture`，实时播放从最新缓存组开始。纯视频订阅的最大延迟预算为 33 ms，有可播放音轨时为 80 ms。播放中增减可用音轨会更新预算，本地静音不改变预算。纯视频解码后立即交付最新帧，不额外等待视频时钟。33 ms 限制的是订阅时允许的延迟，与固定播放等待时间无关。新基线仍需真机验证。已确认单显示器 Windows 11 25H2 整屏采集正常且鼠标可见；静止画面持续交付、首帧等待竞态、颜色、窗口关闭/最小化/恢复/resize、重复共享及混合 GPU 场景仍需相应真机验证。升级采集后端后请重新确认目标来源，旧 display/window id 不保证对应同一来源。

## 启动桌面端

```powershell
cargo run -- --bind "[::]:0"
```

listener 默认绑定 `[::]:0`，后台 runtime owner 启动后把实际端口和自动生成证书的 SHA-256 fingerprint 交给 mDNS。发现、连接与媒体仍是分开的 typed state；看到 peer 不等于 TLS、credential 或 MoQ session 已成功。

若局域网成员使用共享 secret，只接受 secret 文件，避免把 secret 直接放进进程参数：

```powershell
cargo run -- --bind "[::]:0" --secret-file C:\path\to\lan-secret.txt
```

文件内容必须是 32 字节 secret 的 64 位十六进制编码。应用日志和 UI snapshot 不会输出 secret、peer credential 或完整 TLS fingerprint。

普通日志将 `moq_tokio` 与 `mdns_sd` 限制到 warn。设置中开启详细诊断后，允许 `moq_tokio` 的连接、客户端、服务端、QUIC 与 mDNS 适配层输出 INFO/DEBUG，保留原始错误及端点信息；`mdns_sd` 仍不启用底层 TXT 调试输出。

## 验证

```powershell
cargo fmt --all --check
cargo check --locked --all-targets
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
```

Windows 的 `cargo test --locked --lib audio::resample::tests` 覆盖重采样分包一致性、启动延迟不重复裁剪、左右声道电平及已有的重置检查；这些测试不打开 WASAPI 设备，也不验证实际输出设备切换。

macOS 上的纯逻辑测试不会编译或运行 WASAPI、WGC、Media Foundation/D3D11/DXVA 或 Windows 音频输出。Windows CI 只能证明 Windows runner 上能够编译和运行自动测试。真实 Found/Updated/Lost、多网卡、IPv4/IPv6、TLS/QUIC、防火墙、GPU codec、系统音频采集、默认输出设备、设备切换、音画表现与 shutdown 行为仍需 Windows 真机和 Android/Linux peer 联调。

## Nearby 多地址连接

普通 LAN 设备的同一份广告地址作为一个连接目标，复用上游 QUIC 交错拨号；某个地址不响应时，后续候选不必等待它超时。地址保留 IPv6 scope，沿用证书指纹与凭据校验、原有连接预算和取消机制。只有握手赢家进入业务会话；显式 node URL 保持原有处理。单独的 mDNS Lost 仍不会拆除健康连接。

三端锁定 `mdns-sd 0.22.0`，保留冲突改名后的 goodbye 修复。Desktop 还在本地回移了子类型 PTR 应答修复，见 [依赖来源与补丁范围](../shared/vendor/mdns-sd/VENDORED.toml)。这不能代替跨重启身份管理，也不保证所有网络环境都能连接。

入站凭据内容通过公开的 `rind::constant_time::verify` 等时比较（长度公开）；严格路径解析、证书指纹校验和固定 SDK 基线不变。公开 nonce 仍不构成成员认证。

## UI v2 开发候选

UI v2 候选复用 shared-ui 的主题、品牌、页头、设备行、弹层与播放器。观看从附近设备进入，返回列表不停止播放；WGC 来源页保持屏幕/窗口切换、刷新和启动前校验，开始/停止区固定。设置保留日志导出、语言及跟随系统/浅色/深色。系统声音开关在开播前可编辑，发布中显示本场实际声音状态。

Mac 主机上的 UI/状态测试不覆盖 Windows WGC、WASAPI、GPU 或原生窗口；目标编译、125%/150%/200% DPI、全屏和媒体回归仍须分别验收。

## Nearby 状态与操作权限

设备发现、精确关联连接和可观看内容由[共享状态策略](../shared/lan-state/README.md)组合显示。单独 mDNS Lost 不会隐藏有效连接或广播；观看根据有效路由准入，不用无关设备的全局入站数量判断。本机 LAN 就绪后可开始共享并等待观看者，发布与观看仍互斥。关闭过程中禁止新的共享和观看。

匿名入站会话目前不能可靠映射到某个 mDNS 设备，不能据此宣称该设备已连接。当前关闭仅有应用 owner 的可观察清理；上游 mDNS Drop 仍是 best-effort 请求，不是 daemon/socket 全部释放的证明。

关闭 LAN 时会等待出站连接循环和本应用拥有的清理任务退出；主动取消与任务异常分别处理。一个任务清理失败不会跳过其余资源，详细错误记录到日志，界面保留关闭异常。mDNS 的底层 daemon 退出仍不可等待，不能把应用任务结束等同于远端立即离线。

启动期间也会处理关闭命令：尚未开始的构造不再执行；已经开始的构造保持所有权，返回后清理结果，期间保持“关闭中”。这避免主动丢弃旧版 mDNS 构造，但不修复其内部错误路径的清理缺口，也不新增 daemon 完全退出的保证。

## LAN 地址刷新与诊断

同一设备的拨号尚未完成时，发现新增地址会更新候选连接，沿用本轮原有截止时间；重复地址不重新计时，已建立的连接不因补充地址而被替换。凭据变化继续按身份替换处理，旧代次的结果不能覆盖新连接。

联调前在设置中开启详细诊断，再开启附近设备。日志保留设备 ID、发现地址、刷新前后地址、连接代次、剩余预算、逐地址失败原文、握手阶段和连接关闭原因；正常模式不放开底层 DEBUG。入站编号只表示本机接纳的会话，不推断它属于某个 mDNS 设备。导出三端日志并提供操作时间，可对齐事件顺序；日志不能替代抓包或保证复现当时的网络环境。

## 软件视频格式构建

默认构建把 libaom 3.14.1（AV1）和 libvpx 1.16.0（VP8、VP9）静态链接进应用。H.264 仍是默认共享格式。编译时先按目标安装静态库，并在同一 shell 中载入环境。

在能找到 MSBuild、CMake、GNU make、NASM 和 Perl 的 MSYS2 shell 中运行。

从仓库根目录运行。

```bash
bash shared/software-codecs/prepare.sh x86_64-pc-windows-msvc "${TMPDIR:-/tmp}/moqcast-codecs"
source "${TMPDIR:-/tmp}/moqcast-codecs/x86_64-pc-windows-msvc/env.sh"
cargo build --manifest-path windows/Cargo.toml --locked --release
```

目标文件和下载缓存可复用；运行成品无需另装软件视频库或命令行转码器。第三方通知保存在 `shared/software-codecs/licenses/`。

AI 修订：gpt-6.3-astra（更新 SDK 与 mDNS 依赖来源）

AI 修订：gpt-6.3-astra（纯视频订阅预算与音轨切换）

AI 修订：gpt-6.3-astra（Windows 纯视频即时交付与订阅预算）
