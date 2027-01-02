# MoQCast

English | [简体中文](README.zh-CN.md)

[![Windows CI](https://github.com/shermerL/moq-cast-desktop/actions/workflows/windows.yml/badge.svg?branch=main)](https://github.com/shermerL/moq-cast-desktop/actions/workflows/windows.yml?query=branch%3Amain)
[![macOS CI](https://github.com/shermerL/moq-cast-desktop/actions/workflows/macos.yml/badge.svg?branch=main)](https://github.com/shermerL/moq-cast-desktop/actions/workflows/macos.yml?query=branch%3Amain)
[![Linux CI](https://github.com/shermerL/moq-cast-desktop/actions/workflows/linux-appimage.yml/badge.svg?branch=main)](https://github.com/shermerL/moq-cast-desktop/actions/workflows/linux-appimage.yml?query=branch%3Amain)

**Discover nearby devices, share screens and windows, and watch with sound in real time.**

MoQCast is an open-source screen-sharing app built on [Media over QUIC](https://moq.dev) for Windows, macOS, and Linux. Use Nearby to discover devices and connect directly on the same LAN, or connect to a compatible relay to share and watch through that server. Multiple viewers can watch the same broadcast.

[Website](https://moqtcast.com) · [Download](https://github.com/shermerL/moq-cast-desktop/releases/latest) · [Changelog](CHANGELOG.md) · [Report an issue](https://github.com/shermerL/moq-cast-desktop/issues)

## Features

- **Nearby discovery**: find devices on the same local network through mDNS, without entering addresses manually.
- **Screen and window sharing**: choose what to share using native capture capabilities.
- **Multiple viewers**: let several receivers watch the same shared stream.
- **System audio**: send system sound with video on supported platforms and sources.
- **Native playback**: adjust volume, mute, enter fullscreen, and view video and audio information.
- **Two connection options.** Nearby connects devices directly on the same LAN. With Relay, the publisher and viewers connect to the same reachable server, which forwards the media.
- **Diagnostic logs**: export logs to help investigate connection, capture, and playback issues.

## Platform support

| Platform | Capabilities | Package |
| --- | --- | --- |
| Windows | Display and window sharing, cursor capture, system audio, remote playback | x64 ZIP |
| macOS | Screen and window sharing through the system picker, system audio for supported sources, remote playback | Universal 2 for Apple Silicon and Intel |
| Linux | X11 display selection, Wayland screen and window sharing, system audio, remote playback | x86-64 AppImage |

Audio and source selection differ by platform:

- On Windows, you can turn **Share system audio** on or off before sharing through Nearby or a relay. When enabled, it captures the default output device, including sounds from other windows.
- On macOS, system audio sharing is currently enabled only for main-display sources allowed by the application.
- On Linux, system audio uses PipeWire. X11 currently offers display selection; Wayland screens and windows are authorized through the system Portal picker.

## Download and install

The current stable release is [v0.9.8](https://github.com/shermerL/moq-cast-desktop/releases/tag/v0.9.8). Each download has a matching SHA-256 checksum file.

### Windows

Download the [Windows x64 ZIP](https://github.com/shermerL/moq-cast-desktop/releases/download/v0.9.8/moqcast-windows-v0.9.8.zip), extract it, and run `moqcast-windows.exe` with the `licenses` folder alongside it.

Screen and window capture requires Windows 10 version 2004 or later and a supported graphics environment. Allow the app through the firewall for your local network when prompted.

### macOS

Download the [macOS Universal 2 ZIP](https://github.com/shermerL/moq-cast-desktop/releases/download/v0.9.8/MoQCast-macOS-0.9.8.zip), extract it, and open MoQCast.

Requires macOS 14.2 or later. The same package supports Apple Silicon and Intel. Grant screen recording and related audio permissions when prompted.

The app is currently ad hoc signed and is not notarized by Apple. You may need to allow it manually in System Settings on first launch. Updates may also require granting capture permissions again.

### Linux

Choose an x86-64 AppImage for Ubuntu 22.04, Ubuntu 24.04, Debian 12, or Debian 13 on the [release page](https://github.com/shermerL/moq-cast-desktop/releases/tag/v0.9.8).

Make the file executable, then run it:

```bash
chmod +x "filename.AppImage"
./filename.AppImage
```

Wayland sharing requires a working ScreenCast Portal and PipeWire from your desktop environment. System audio sharing requires PipeWire audio services. See the [Linux notes](linux/README.md) for additional system dependencies.

On Linux with X11 and multiple monitors, stop sharing before connecting, disconnecting, or rearranging displays, then select the intended display again before restarting the share. [Issue](https://github.com/shermerL/moq-cast-desktop/issues/52)

## Quick start

New installations share H.264 by default. In Settings you can save a different default, or choose a format just for the current share. Single-track sharing on macOS defaults to the original pixel size of the display or window. You can choose a 1080p or 720p limit for each share. Larger images scale down to fit. Native landscape QHD on Windows still requires hardware encoding. The player selects its decoder automatically. When sharing or watching, MoQCast tries hardware first, then an available software backend for the same format. You can start a session with a fresh installation.

### Nearby

1. Open MoQCast on the sender and receivers, connected to the same local network.
2. Enable nearby devices and confirm that devices are discovered and connected.
3. On the sender, open screen sharing, select a screen or window, and enable system audio if needed.
4. Start sharing, then select the sending device on a receiver and choose to watch.
5. Additional receivers can join in the same way to watch the same stream.

Each receiver controls its own playback volume and mute state. Stop the current share before switching capture sources.

**Experimental H.264 rate control.** Start the publishing app with `MOQCAST_NEARBY_ADAPTIVE_BITRATE=1` to let the H.264 encoder follow the lowest bandwidth estimate among active Nearby viewers while leaving room for subscribed audio. Connected peers that are not watching do not lower the video budget. This is off by default and does not change the latency, resolution, frame rate, or on-demand capture settings, nor affect Relay. Restart without the variable to restore the default behavior.

### Share through a relay

1. Open Relay on both computers. Enter the server’s `moqt://` or `https://` address and connect. If the server uses a self-signed certificate, enter the SHA-256 certificate fingerprint you verified with its administrator.
2. On the publishing computer, select a screen or window, enable system audio if needed, and start sharing. On Linux with X11, select a display.
3. On the viewing computer, choose the broadcast in the Relay list and start watching. Returning to the list keeps playback running. Stopping playback leaves the connection open so you can choose another broadcast.

**Experimental H.264 rate control.** Start the publishing app with `MOQCAST_RELAY_ADAPTIVE_BITRATE=1` to let the encoder follow the upload budget to the relay. The video budget leaves room for subscribed audio. This does not change the resolution or frame rate settings, adapt to individual viewers, or affect Nearby. Restart without the variable to restore the default behavior.

For a relay on a trusted test network, you can also enter `http://192.168.1.10:4443/demo`. Without a pin, each connection fetches `/certificate.sha256` over unauthenticated HTTP, without the room path or query. An attacker could substitute a fingerprint. Enter a verified pin to skip the fetch. Media uses encrypted WebTransport with no plaintext WebSocket fallback. Specify the relay port and exclude the relay from HTTP proxies if needed.

To reuse a server after restarting, select **Save** next to the address field. This immediately stores the scheme, host and port on this computer, without connecting first. The saved entry stays until you select **Save** again; entering or failing to connect to another address does not replace it. To clear the record, empty the address field and select **Save**. A valid SHA-256 certificate fingerprint you entered is saved together with the address and follows that server. Paths and query parameters are never stored, and the form notes this when an address includes them; enter them again next time, then select **Connect**. After restarting, MoQCast refills the form and you connect manually.

**Hosting your own relay (optional).** On the server, run `docker pull moqdev/moq-relay:0.17.2` to fetch the official image tested with Desktop. Configure TLS certificates and publish/subscribe permissions, and allow inbound traffic on the configured UDP port. [0.17.2 configuration example](https://github.com/moq-dev/moq/blob/moq-relay-v0.17.2/packaging/moq-relay/relay.toml)

## How it works

MoQCast uses mDNS to discover nearby devices, QUIC and MoQ to publish and subscribe to media, and native media capabilities for capture, encoding, decoding, and playback.

```text
Sender
Screen / window → Capture and encode → MoQ
                                        ├──→ Receiver A: decode and play
                                        └──→ Receiver B: decode and play
```

The protocol and media libraries are provided by [moq-dev/moq](https://github.com/moq-dev/moq). See the [MoQ documentation](https://moq.dev) for details about the protocol and libraries.

## Frequently asked questions

### Can I cast remotely over the internet?

Yes. Both sides need access to the same compatible relay. Connect each app, start sharing on the publisher, then select the broadcast in the viewer’s Relay directory. Nearby remains available for direct connections on the same LAN.

### Does system audio include my microphone?

System audio sharing captures system output, not microphone input. Availability depends on the platform and selected source.

### Can different versions connect to each other?

Using the same version on all devices is recommended. The underlying protocol and media interfaces are evolving, so interoperability across arbitrary historical versions is not guaranteed.

## Development

Desktop applications use Rust `1.98.1`. See the platform notes for system dependencies and build instructions:

| Directory | Contents |
| --- | --- |
| [windows/](windows/README.md) | Native Windows application |
| [mac/](mac/README.md) | Native macOS application |
| [linux/](linux/README.md) | Native Linux application |
| [shared/](shared/) | UI and foundational modules shared across desktop platforms |

```bash
git clone https://github.com/shermerL/moq-cast-desktop.git
cd moq-cast-desktop
```

Starting from the repository root, choose the commands for your platform.

Windows (PowerShell):

```powershell
cd windows
cargo run --locked --release
```

macOS:

```bash
cd mac
cargo run --locked
```

Linux:

```bash
cd linux
cargo run --locked --release
```

For a separate diagnostic window, run the following command from the same platform directory with the same native build dependencies. The standalone tool uses synthetic video to test this build's encoding and decoding paths. Its saved results are private to the tool. To test one path and print JSON, append `-- --local-codec-check H.265 decode hardware`.

```bash
cargo run --locked --release --features codec-check --bin moqcast-codec-check
```

`main` is the stable and release line, using a fixed upstream MoQ `main` baseline. `dev` is reserved for development based on upstream MoQ `dev`.

## Contributing and feedback

Read the [contribution guide](CONTRIBUTING.md) before contributing.

When reporting an issue, include the app version, operating system and device details, sender and receiver platforms, reproduction steps, expected and actual behavior, and exported diagnostic logs. Screenshots can help explain UI issues. Check logs and screenshots for personal information before uploading them.

## License

Licensed under either [Apache License 2.0](LICENSE-APACHE) or [MIT License](LICENSE-MIT), at your option.

## Acknowledgements

Thanks to Luke Curley, the [moq-dev/moq](https://github.com/moq-dev/moq) community, and all contributors.
