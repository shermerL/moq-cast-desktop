# Vendored moq-video

source_repository = `https://github.com/moq-dev/moq`
source_revision = `f8215bc47199b48512d805ae9fc710cc6586de51`
source_path = `rs/moq-video`

The baseline includes the accepted Portal selection API (PR #5089), including
per-selection restore tokens, cancellation-safe grant storage and older Portal
source-type compatibility, and the X11 MIT-SHM/event-update backend (PR #4749).
Those implementations now come directly from upstream, rather than backports.

The Windows application also uses this fixed-revision copy. Its Media Foundation
decoder negotiates the input frame size and NV12 output type before starting
the transform. This backports the negotiation fix from moq-dev/moq
`65b1080a506d11859da5dd3f1bb433a08e673718` (#9449) to the pinned decode API.

The retained Linux product patches are:

- The PipeWire portal client uses ashpd's async-io backend. AccessKit also
  drives zbus on async-io. Enabling zbus's Tokio backend would require a Tokio
  reactor on AccessKit's accessibility thread.
- `encode::Options::max_size` resizes display capture before probing and
  encoding, keeping the catalog and encoded output within MoQCast's 1080p
  ceiling. It is applied through the upstream `encode::Capture` driver.
- X11 backend selection prioritizes `XDG_SESSION_TYPE`, so stale display
  environment variables do not redirect an X11 session or expose XWayland
  windows as native Wayland sources. The upstream SHM implementation remains
  intact, including the GetImage fallback and event-driven geometry handling.
- `capture::cleanup::Owner` retains portal acquisition and close tasks outside
  a cancellable capture future. The application stops capture, joins its
  PipeWire thread, and awaits session close acknowledgement before completing
  publication teardown. Close failures remain visible. A recoverable stream
  end or demand idle may reopen after cleanup; an upstream source-loss error is
  terminal and clears the restore token. A sticky cleanup error prevents a
  demand-idle race from reopening after source loss. The vendor's cleanup and
  producer tests cover this decision; real portal/compositor behavior still
  requires a Wayland environment.

Upstream now creates its ScreenCast `SessionGuard` immediately after
`CreateSession` (PR #4492). The local `Owner`/`Handle` contract already owns the
session before negotiation, including an in-flight `CreateSession`, and waits
for close acknowledgement. It remains the sole cleanup owner here; no second
upstream guard is layered onto the same session.

The upstream revision also includes native camera mode selection, capture-clock
fixtures, capture-clock reanchoring, V4L2/PipeWire camera deduplication, encoder
flush timing, and the NVDEC CUDA-context lifetime fix. The
local cleanup scope is retained across the shared screen/camera capture loop;
the application exposes screen and single-window sharing through the portal.

The upstream revision already provides primary-display XRandR selection,
XFixes cursor blending, Frame conversion, stable PipeWire transfer constants,
and the PipeWire loop quit/join ordering. Those are not separate local patches.
The old `src/encode/rate.rs` remains as an unreferenced file from the previous
vendor copy; the synchronized upstream crate does not include it, and this
update intentionally deletes no files.

`Cargo.toml` replaces workspace dependencies with the same pinned moq-dev
revision used by the desktop application, including moq-nvenc and moq-v4l.
PipeWire tests retain fixed negotiated format fixtures and stable transfer
constants for the supported distribution headers. `LICENSE-APACHE` and `LICENSE-MIT`
come from the source repository root.

AI 修订：gpt-6.2-astra（Linux Portal 的 D-Bus 后端选择）

## Desktop software video backends

The desktop builds use this local copy on macOS, Windows and Linux. The
`software-codecs` feature adds real-time AV1, VP8 and VP9 encoding on the
existing capture driver, and AV1 decoding through libaom. VP8 and VP9 use the
pinned SDK's existing `vpx` decoder. The local probe and live producer use the
fixed SDK's AV1/VP8/VP9 importers. Build the target archives with
`shared/software-codecs/prepare.sh`; library versions and source digests are
pinned there. Native AVC and HEVC backends still own their respective codecs.

AV1 random access requires an in-band sequence header in the key sample.
The software decoder accepts 8-bit I420 with BT.601, BT.709 or unspecified
matrix coefficients. An explicitly unsupported matrix is reported at decode.

## Desktop native codec selection

Automatic selection opens a native candidate before an available software
candidate for the same video format. The selections available in the shipping
Desktop builds depend on the platform and the compiled features.

| Platform | Native encoding candidates | Native decoding candidates |
| --- | --- | --- |
| macOS | VideoToolbox H.264 and HEVC | VideoToolbox H.264, HEVC, AV1 and VP9 |
| Windows | Hardware Media Foundation MFT for H.264, HEVC and AV1 | Media Foundation MFT for H.264, HEVC, AV1, VP8 and VP9 |
| Linux | NVENC for H.264, HEVC and AV1 | NVDEC for H.264, HEVC, AV1, VP8 and VP9 |

A hardware-only or automatic VideoToolbox trial requires an accelerated
session. A caller naming VideoToolbox directly leaves execution mode to the
framework. Both read the execution property of the active session. Windows
encoding enumerates hardware MFTs. The synchronous Windows decoder reports
unknown execution when the active MFT cannot attest hardware acceleration;
a D3D output surface by itself establishes only how the picture is delivered.
NVENC and NVDEC identify the CUDA context they actually opened. Platform
capabilities vary by installed hardware, driver, stream profile and dimensions.

The packaged software alternatives are OpenH264 for H.264, libaom for AV1
and libvpx for VP8 and VP9. HEVC requires a working platform backend. A
publisher tests the first compressed output before advertising the track;
a native encoder failure before the first live random-access sample also
allows a same-format software retry. A viewer can retry the same rendition
in software after an initial native decoding error or bounded warm-up with
no pictures. Nearby still owns one video track for the session. Relay can
consider other renditions after the current one exhausts its candidates.

AI 修订：Codex（具体型号未记录，Desktop 硬件与软件编解码候选、执行证据及首帧回退）
