# MoQCast macOS

## UI v2

桌面端已接入 `moqcast_ui::v2`，采用本机卡片、附近设备列表及固定页脚的新布局。设备名称/信息按钮打开详情，观看按钮进入播放器；设置和详情使用弹层。共享设置保留系统选择器，开始/停止操作固定在可见区域。浅色、深色、跟随系统可切换并持久保存。

返回附近设备不停止播放；媒体互斥、Nearby 关闭确认、采集权限与 runtime 状态契约沿用现有实现。播放器保持 LIVE 及原红色，画面按比例使用独立黑色舞台，工具栏跟随主题，等待只保留转圈。字体随二进制内嵌，默认字重明确为400。三端均已接入新 UI 并集成 main；已知问题与发行状态见仓库更新日志。

从 `mac/` 目录使用 `cargo +1.98.1 run --release --locked` 运行，以读取本目录的 macOS 14.2 部署配置。组件契约与目录入口见 `../shared/ui/README.md`。

更新时间：2026-10-19 Asia/Shanghai

`mac/` 是 MoQCast macOS 桌面端的唯一产品代码目录。当前实现 Nearby direct-only session、ScreenCaptureKit 屏幕/窗口共享与原生音视频播放。

观看工具栏的「播放统计」可显式开启最近 60 秒的采样。解码输出按 SDK 成功读出的帧计数，UI 新接收按成功更新的唯一纹理帧计数。返回附近设备后，已开启的采样随当前观看继续；结束观看会清空历史。

## 当前范围

屏幕共享默认使用 H.264。开播前可以为本场选择 H.265，编码和解码由 VideoToolbox 提供。

在「附近设备」或 Relay 开播前，单轨共享默认选择「原始尺寸」，也可以为本场选择 1080p 或 720p。三档均以 30 fps 为目标。停播或离开开播页后恢复默认选择。

「原始尺寸」按开播时所选屏幕或窗口的内容区域及像素倍率设置采集宽高，按编码需要向下对齐至偶数。比如 1280 × 800 点的窗口在 2 倍显示倍率下请求 2560 × 1600 像素。若 H.264 编码器无法按原始尺寸启动，应用会保留已选来源和声音设置。可手动改用 H.265 或选择 1080p、720p 后重新开播。应用不会自动降低分辨率或切换格式。观看设备需能解码相应尺寸的画面。若设备负载过高或无法播放，可以改用较低上限重新开播。

1080p 和 720p 沿用原有采集方式，在编码前将较大的画面等比缩小至 1920 × 1080 或 1280 × 720 以内。竖屏交换长短边，小窗口不放大。显式启用 Nearby 双清晰度的固定码率 H.264 共享仍默认选 1080p，按需提供 720p。实际发送尺寸以「共享信息」中的编码输出为准。

- Rust 1.98.1、eframe/egui 与独立 Tokio runtime owner。
- 容量为 32 的 bounded runtime command channel，以及只发布最新状态的 watch channel。
- `moq-tokio::mdns` Nearby、QUIC listener、fingerprint pin、credential path 与 upstream `should_dial`。
- discovery、session、media、capture 与 decoder 的独立 typed lifecycle 和 generation 边界。
- 固定 `_moq._udp.local.`、`/.cluster/<credential>` 与 `moqcast.screen/<peer-id>` 契约。
- 一个本地 publish Origin 与独立 remote receive Origin。健康 session 不因 mDNS Lost 被拆除。
- Nearby、Screen Share、播放器和 Settings；播放器支持音量、静音与播放信息。
- Relay 独立页面支持手动连接、公告列表和单路观看，`moqt://` 与 `https://` 使用系统信任或手填 SHA-256 指纹。仅在可信测试网络使用 `http://`：未填指纹时每次通过明文 HTTP 获取指纹，填入后跳过获取。媒体使用加密 WebTransport，不回退到明文 WebSocket。
- 固定 moq-dev/moq release revision `ce11c2e22a42e97e0fe05038c887615673b7225f`，Cargo manifest、锁文件与构建来源一致。
- 结构化且不含内部身份的普通日志，以及仅供应用内部消费的 typed snapshot。
- macOS 14.2 deployment target、bundle ID `dev.moq.moqcast.macos` 和 ad hoc 签名 Universal 2 `.app` 打包。

ScreenCaptureKit 系统选择器负责屏幕/窗口选择，VideoToolbox 与上游编码接口负责媒体处理；Opus 播放、诊断日志导出已接入。系统声音是否可用按所选来源明确提示。Developer ID 签名、公证尚未接入。

升级后的采集使用上游 `encode::Capture`，音视频共享 catalog 时钟；实时播放从最新缓存组开始。纯视频订阅的最大延迟预算为 33 ms，有可播放音轨时为 80 ms。播放中增减可用音轨会更新预算，本地静音不改变预算。

纯视频调度允许视频时间戳领先本地播放时钟最多 16 ms，超过时重新定位时钟。有可播放音轨时优先跟随音频时钟，在其建立前或中断期间保持 33 ms 的视频回退上限。这些数值不保证实际端到端延迟。

## 本地验证

### Relay 观看

从顶部 Relay 入口填写服务器 URL 后连接。列表仅表示已收到的公告，点击观看才请求广播和媒体目录；暂无公告不代表目录同步完成或权限已获准。当前未发现共享时，后续公告会自动显示。指纹绑定协议、主机与有效端口（HTTP 指纹请求默认 80，其余默认 443；建议显式填写端口），更换路径或查询参数会保留。更换端点会清空旧指纹，请核对证书设置后再次点击连接。默认仅在本次使用填写的地址和指纹。点地址框旁的「保存」会立即把协议、主机和端口写入本机唯一记录，无须先连接；填入的有效 SHA-256 指纹随地址一起保存并跟随该服务器。只有再次点「保存」才替换记录，清空地址后再点「保存」可清除。路径和查询参数不落盘，含路径或查询时表单会明示。重启仅回填表单，仍须补上本场路径及查询参数并手动连接。

Nearby 与 Relay 使用独立网络资源，共用一个媒体槽，准备和停止期间也不能启动另一条媒体。切换页面或返回列表继续播放；停止播放保留 Relay 连接；断开 Relay 会先停止其媒体，但不关闭 LAN。Nearby Off 只关闭 LAN，保留 Relay 连接和播放。休眠会关闭连接与媒体，醒来后 Relay 需手动连接。

启用 HTTP 代理时，运行回环测试前将 `127.0.0.1,localhost` 加入测试进程的 `NO_PROXY`，避免本地指纹请求被代理转发。

固定 SDK 的 Relay loopback 公告、数据、撤回、证书拒绝和 H.264 播放测试包含在默认库测试中。外部测试服务器仅允许匿名 `test/` 范围时，可显式运行以下检查，地址和 pin 必须对应测试服务器：

```sh
MOQCAST_TEST_RELAY_URL=moqt://127.0.0.1:4443/test/ \
MOQCAST_TEST_RELAY_PIN=<sha256-hex> \
cargo +1.98.1 test --locked --release --lib relay::integration_tests::docker_relay -- --ignored --nocapture
```

也应以 `https://127.0.0.1:4443/test/` 验证 WebTransport。此检查包含合成视频到生产播放 owner 的解码，不等于窗口呈现或音频验收。

### 常规检查

只运行必要检查，并关注 `mac/target` 占用：

```bash
cd mac
cargo fmt --all --check
cargo test --locked --no-default-features --lib
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
```

`app` 默认包含 `publish`，并通过 `watch` 包含 `network`。当前 macOS CI 运行同一组默认 feature 测试和 Clippy，另行执行 no-default 契约测试；双架构 release build 也使用默认 feature。`foundation` 同样启用 `publish` 媒体依赖。

默认测试包含 loopback listener、credential/fingerprint 拒绝、direct-only Origin 与 generation 状态测试。同机 mDNS smoke 需要本地网络套接字，因此默认忽略并单独运行：

```bash
cargo test --locked --lib network::tests::two_local_services_discover_and_open_one_direct_session -- --ignored --nocapture
```

该 smoke 或构建成功只证明当前 Mac 上的局部机制，不证明 Android、Windows、Linux 真机互操作，也不证明 ScreenCaptureKit、VideoToolbox 或 CoreAudio。

M0-M6 开发包使用 ad hoc 签名。测试者可以手动批准 Gatekeeper 提示。Developer ID、公证和 App Store 都不阻塞开发测试。

## 证据边界

- 源码：能够确认契约、状态所有权、generation、依赖 pin、权限声明与 UI 隐私边界。
- 本地构建：能够确认当前主机和 SDK 上的编译/链接。
- CI：能够确认 GitHub macOS runner 上的测试、lint 和双架构 ad hoc 签名打包。
- 同机 smoke：能够确认两个本地实例曾通过 mDNS 发现并建立一个 direct-only session，不等于跨平台真机。
- 真机：必须由明确的应用日志或用户观察确认 Android、Windows、Linux 的发现和连接，以及后续权限、画面、声音、睡眠/网络切换和生命周期。

发行与凭据边界见 [RELEASE.md](RELEASE.md)。

### 构建来源

应用诊断和打包元数据由 [共享生成器](../shared/build-provenance/README.md) 从实际依赖与 Git 状态生成。手工合包时需同时传入各架构的编译记录：

```sh
./scripts/package-app.sh arm64-binary arm64-build-info.txt x86_64-binary x86_64-build-info.txt output-directory
```

各架构编译设置 `MOQCAST_BUILD_IDENTITY=macos-universal2-adhoc` 和 `MOQCAST_PROVENANCE_OUTPUT`；Cargo 的实际 target 自动记录，合包时校验共同来源并派生 Universal 2 元数据。

## Nearby 多地址连接

普通 LAN 设备的同一份广告地址作为一个连接目标，复用上游 QUIC 交错拨号；某个地址不响应时，后续候选不必等待它超时。地址保留 IPv6 scope，沿用证书指纹与凭据校验、原有连接预算和取消机制。只有握手赢家进入业务会话；显式 node URL 保持原有处理。单独的 mDNS Lost 仍不会拆除健康连接。

三端锁定 `mdns-sd 0.22.0`，保留冲突改名后的 goodbye 修复。Desktop 还在本地回移了子类型 PTR 应答修复，见 [依赖来源与补丁范围](../shared/vendor/mdns-sd/VENDORED.toml)。这不能代替跨重启身份管理，也不保证所有网络环境都能连接。

入站凭据内容通过公开的 `rind::constant_time::verify` 等时比较（长度公开）；严格路径解析、证书指纹校验和固定 SDK 基线不变。公开 nonce 仍不构成成员认证。

## Nearby 状态与操作权限

设备发现、精确关联连接和可观看内容由[共享状态策略](../shared/lan-state/README.md)组合显示。单独 mDNS Lost 不会隐藏有效连接或广播；观看根据有效路由准入，不用无关设备的全局入站数量判断。本机 LAN 就绪后可开始共享并等待观看者，发布与观看仍互斥。关闭过程中禁止新的共享和观看。

匿名入站会话目前不能可靠映射到某个 mDNS 设备，不能据此宣称该设备已连接。当前关闭仅有应用 owner 的可观察清理；上游 mDNS Drop 仍是 best-effort 请求，不是 daemon/socket 全部释放的证明。

关闭 LAN 时会等待出站连接循环和本应用拥有的清理任务退出；主动取消与任务异常分别处理。一个任务清理失败不会跳过其余资源，详细错误记录到日志，界面保留关闭异常。mDNS 的底层 daemon 退出仍不可等待，不能把应用任务结束等同于远端立即离线。

固定依赖仍有 mDNS 创建完成前取消的清理缺口；启动中关闭、重启或休眠涉及这一路径。现有应用任务退出不构成底层 daemon 已退出的证明，此边界仍需上游修复接入后验证。

## LAN 地址刷新与诊断

同一设备的拨号尚未完成时，发现新增地址会更新候选连接，沿用本轮原有截止时间；重复地址不重新计时，已建立的连接不因补充地址而被替换。凭据变化继续按身份替换处理，旧代次的结果不能覆盖新连接。

联调前在设置中开启详细诊断，再开启附近设备。日志保留设备 ID、发现地址、刷新前后地址、连接代次、剩余预算、逐地址失败原文、握手阶段和连接关闭原因；正常模式不放开底层 DEBUG。入站编号只表示本机接纳的会话，不推断它属于某个 mDNS 设备。导出三端日志并提供操作时间，可对齐事件顺序；日志不能替代抓包或保证复现当时的网络环境。

## GPU 视频呈现

Mac 播放器保留已到呈现时刻的原生帧，复用 eframe 的 GPU device/queue，通过固定版本 `moq-video/render` 导入 VideoToolbox 的 PixelBuffer。软件 I420 帧仍由上游上传并进行 GPU 色彩转换。旋转和镜像使用纹理坐标，不在 CPU 重排整帧 RGBA；显示比例继续使用媒体目录的元数据。

音频时钟、视频到期选择、有限队列和 latest-frame 通道不变。呈现层按播放和解码代次管理纹理，停止或换源会移除 egui 注册；GPU 在途引用由 wgpu/上游导入器持有。返回设备列表不停止媒体。呈现失败通过当前播放会话自己的反馈通道进入原有清理流程，不经过可能已满的 UI 命令队列；旧帧的迟到通知不能停止新会话。不持续重试同一个失败代次。

默认 Mac 库测试包含实际 Metal 绘制回归，需要可用 GPU；覆盖方向、颜色、尺寸变化、窗口输出格式、代次隔离、在途帧释放、连续 GPU 提交与停止重播。普通命令队列满时的失败反馈和旧会话隔离另有不依赖 GPU 的回归。下面是单独运行的优化构建基准，不与其他 GPU 测试并行：

```sh
cargo +1.98.1 test --locked --release --lib app::video::tests::benchmark_gpu_presentation -- --ignored --nocapture --test-threads=1
```

基准循环使用 8 个真实 VideoToolbox 解码帧，对比旧 CPU RGBA/egui 上传与当前 GPU 呈现器；1080p/4K，各三轮，每轮预热 20 次后测 60 次，并交替两条路径的先后顺序。`submit` 是转换、UI 纹理更新和提交绘制的墙钟耗时；`complete` 额外等待 GPU 完成。解码/网络、桌面窗口合成、显示器扫描、CPU 占用率和持续内存趋势不在此基准范围内。旧 CPU 路径仅作为测试参考，不编入产品呈现逻辑。浮点 GPU 和整数 CPU 转换可能有少量舍入差异，原生导入正确性另与同样本的强制上传路径逐像素比较。

## 软件视频格式构建

默认构建把 libaom 3.14.1（AV1）和 libvpx 1.16.0（VP8、VP9）静态链接进应用。H.264 仍是默认共享格式。编译时先按目标安装静态库，并在同一 shell 中载入环境。

Intel 切片将下列目标改为 `x86_64-apple-darwin` 并准备 NASM；两种架构分别构建。

从仓库根目录运行。

```bash
codec_target=aarch64-apple-darwin
rustup target add "$codec_target"
bash shared/software-codecs/prepare.sh "$codec_target" "${TMPDIR:-/tmp}/moqcast-codecs"
source "${TMPDIR:-/tmp}/moqcast-codecs/$codec_target/env.sh"
(cd mac && cargo build --locked --release --target "$codec_target")
```

目标文件和下载缓存可复用；运行成品无需另装软件视频库或命令行转码器。第三方通知保存在 `shared/software-codecs/licenses/`。

AI 修订：gpt-6.3-astra（更新 SDK 与 mDNS 依赖来源）

AI 修订：gpt-6.3-astra（纯视频订阅预算与音轨切换）

AI 修订：gpt-6.3-astra（Mac 纯视频调度与音频时钟回退）
