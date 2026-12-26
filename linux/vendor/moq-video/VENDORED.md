# moq-video for MoQCast Desktop

source_repository = `https://github.com/moq-dev/moq`
source_revision = `e26c130011c5808ed6b64abc329400312426e4af`
source_path = `rs/moq-video`
downstream_reference_tree = `5ad257823a8a503d54e36b356b4c0b5bd5308e1b`
previous_source_revision = `925010b252f860bf3687df4ee1f4cb73b60791eb`

The three desktop apps use this copy of `rs/moq-video` from the revision
above. Desktop pins the other MoQ crates to that same commit. The path
under `linux/vendor` is shared by macOS, Windows and Linux.

## Desktop changes

- The VideoToolbox encoder disables frame reordering for every preset. For
  H.264 it also signals zero reorder depth when the SPS has no bitstream
  restriction and round-trips losslessly. Existing restrictions and incoming
  streams are unchanged.
- After a sink publishes its first access unit successfully, the producer
  reports the active codec, coded dimensions, encoder and any known execution
  mode to the publication span. Reopening the encoder starts a fresh observation.
  Probes and source labels are excluded.
- Windows Media Foundation AV1 output uses the same OBU parser as moq-mux.
  Only a shown keyframe with its own sequence header starts a group. A
  repeated header on an inter frame keeps the current group open.
- The static software codec shim uses libaom for AV1 and libvpx for VP8
  and VP9 encoding. Encoded packets preserve timestamps and keyframe flags.
  The publisher uses the SDK importers and container producer. A change in
  packet identity that requires a new track returns `UnsupportedConfig`.
- Desktop enables on-demand capture explicitly. The initial probe can still
  open the source. A stop already queued before capture prevents that open.
- macOS, Linux and Windows compatible mode set `encode::Capture::max_size`
  for a single video track. The default is 1920 × 1080, with 1280 × 720
  available per share. Both target 30 fps. Probing and encoding use the
  same bounds when capture opens or reopens on demand. Larger frames scale to fit
  before encoding, preserving orientation and aspect ratio without cropping.
  Smaller frames retain their size. The capture source can still allocate
  full-size buffers. Windows native QHD mode leaves `max_size` unset and
  requires a 2560 × 1440 landscape source and hardware encoding at startup.
- On Linux the application owns Portal cleanup. A stream retained from the
  probe can be reused immediately. Reopening waits for the previous session
  to close. The application awaits cleanup on shutdown and can report errors
  when cancellation or closure cannot be confirmed.
- Automatic backend selection can try another encoder when opening one
  fails. A busy Media Foundation encoder at stream startup can still return
  `EncoderBusy` to the application. Probe success alone does not guarantee
  a live first frame. The player can retry failed H.264 decoder startup
  once in software on the same track.
- On Windows, Media Foundation also accepts VP9 and AV1. Both require
  D3D11-backed output. If native startup fails before the first picture,
  the player can retry the same track once with libvpx or libaom.
- `encode::EncodeStats` and `encode::Publication::encode_stats()` expose
  cumulative local video encoder load counters for the original capture
  rendition across macOS, Windows and Linux: `encoded_frames` counts frames
  completed by `Sink::encode`; `encoder_missed_frames` counts source frames
  read by `capture_loop` while that rendition's local encoder was busy
  (excluding frames replaced inside the capture source before the loop read
  them); `encode_busy_us` accumulates elapsed wall time strictly around
  `Sink::encode` (after lazy reopen and before synchronous publication),
  including any in-flight encode monotonically and clearing on completion,
  error or cancellation. Busy time measures elapsed request time including
  worker scheduling rather than direct hardware utilization.

## Upstream code and test inputs

The upstream implementation already negotiates the Media Foundation HEVC
input size and NV12 output before streaming. The Portal selection and X11
capture implementations also come from this SDK baseline.

The unit tests in `src/decode/vui.rs` include three upstream inputs from
`rs/moq-mux/fuzz/regressions/annexb` at the revision above. The files live
in `../moq-mux/fuzz/regressions/annexb` alongside a copy of the upstream
root `LICENSE-MIT` in `../moq-mux`. The application still depends on the
pinned moq-mux crate.

## Validation scope

The codec tests exercise packet handling and fallback selection, including
NVDEC on Linux, Media Foundation on Windows and direct software startup
on macOS. Verifying hardware acceleration, capture and playback requires
native devices with the corresponding drivers.

The PipeWire modifier test uses a negotiated format with a fixed size and
frame rate. PipeWire 0.3.48 rejects the ranges in a format offer when
parsing a negotiated format. The format offer is tested separately.

AI implementation: gpt-6.1-sol (Pi API Key).

AI 修订：gpt-6.3-astra（SDK 0.22 集成、平台生命周期、测试样本来源与验证范围）

AI 修订：gpt-6.3-astra（PipeWire 协商格式夹具与 AV1 分平台验证范围）

AI 修订：gpt-6.3-astra（实际发布首包的编码参数与诊断事件）

AI 修订：gemini-4-neon（本地视频编码负载只读计数 `EncodeStats` 与 `Publication::encode_stats`）
