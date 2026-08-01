# r2rtc

Lightweight H.264 WebRTC gateway for Creality K2 printers.

`r2rtc` subscribes directly to the K2 local CamApp `libdelivery` Unix socket, repackages Annex-B H.264 into RTP, and exposes a browser-playable WebRTC stream. The project only implements the minimum path needed for live K2 video; it does not include a general-purpose camera gateway protocol matrix, transcoding, audio, or an admin backend.

> Intended for: users who already have access to the K2 system and want browser video preview with the lowest practical CPU and memory cost on the printer itself.

## Highlights

- **Bypasses upstream WebRTC**: reads `/tmp/delivery_socket100` directly, without going through the printer’s `/call/webrtc_local`.
- **No decode, no transcode**: H.264 remains compressed end to end; only Annex-B parsing, RTP fragmentation, ordering, and SRTP encapsulation are performed.
- **Low resource usage**: on-device single-viewer measurements were about 7.2 MiB RSS and 1 thread.
- **On-demand media pipeline**: CamApp ingress starts when the first Viewer arrives, and is reclaimed after the last Viewer leaves.
- **Bounded behavior**: at most 4 Viewers, with fixed limits for queueing, HTTP, negotiation, timeouts, and retries.
- **Automatic recovery**: browser WebRTC failures reconnect automatically; CamApp interruptions are retried and cleaned up by the supervisor.
- **Full-frame viewer**: `/stream.html` fills the viewport and uses `object-fit: cover`.
- **Single-threaded runtime**: Tokio current-thread runtime; crate-wide `forbid(unsafe_code)`.
- **K2-tuned release**: ARMv7 release builds use fat LTO, `opt-level = 3`, and `target-cpu=cortex-a7`.
- **Static ARMv7 artifact**: ELF32, EABI5, hard-float, with no `PT_INTERP`, `DT_NEEDED`, or GLIBC references.

## Architecture

### r2rtc

```mermaid
flowchart LR
    CamApp[CamApp / libdelivery] -->|Unix Socket\nAnnex-B H.264| Ingress[r2rtc CamApp ingress]
    Ingress --> Packetizer[H.264 RTP packetizer]
    Packetizer --> Bounds[Reorder window\nFrame-aware bounded queue]
    Bounds --> Egress[str0m ICE / DTLS / SRTP]
    Egress -->|WebRTC| Browser[Browser]
```

Core flow:

1. Connect to the local `/tmp/delivery_socket100` socket.
2. Register a read-only video subscription using station ID and topic.
3. Read Annex-B H.264 access units.
4. Generate single-NAL RTP packets or FU-A fragments.
5. Enforce continuity with a bounded reorder window and frame queue.
6. Use `str0m` to establish downstream ICE, DTLS, and SRTP.
7. Open `/stream.html` in the browser and play the stream.

There is no upstream ICE, DTLS, SRTP, or SDP negotiation. WebRTC exists only on the `r2rtc → Browser` side.

### go2rtc 1.9.14 on K2

K2 test configuration:

```yaml
api:
  listen: :1984

streams:
  k2plus:
    - webrtc:http://127.0.0.1:8000/call/webrtc_local#format=creality

webrtc:
  listen: :8555
  candidates:
    - 192.168.1.52
  ice_servers:
    - urls:
        - stun:stun.l.google.com:19302
```

```mermaid
flowchart LR
    Camera[Camera / CamApp] --> Firmware[K2 webrtc_local]
    Firmware -->|Upstream WebRTC\nICE / DTLS / SRTP| Go2rtc[go2rtc stream graph]
    Go2rtc --> RTSP[RTSP :8554]
    Go2rtc --> API[API / UI :1984]
    Go2rtc --> WebRTC[WebRTC :8555]
    WebRTC -->|Downstream WebRTC| Browser[Browser]
```

That path needs both upstream and downstream WebRTC, plus go2rtc’s general stream graph, API, RTSP, WebRTC, mDNS, and multi-protocol machinery.

## K2 resource comparison

Measurement environment:

- Device: `K2Pro-B928`
- System: Tina/OpenWrt, Linux 5.4.61, ARMv7, 2× Cortex-A7 cores
- r2rtc: commit `54f7149`, 1 active Viewer
- go2rtc: 1.9.14, revision `b5948cf`, 1 active Viewer
- Both processes ran on the same K2 and read the same camera
- Sampling window: 111.55 seconds
- CPU source: `/proc/<pid>/stat` and `/proc/stat`
- Memory/thread source: `/proc/<pid>/status`

| Metric | r2rtc | go2rtc | r2rtc advantage |
|---|---:|---:|---:|
| Total CPU across 2 cores | **2.25%** | 11.36% | about 80% lower |
| Single-core equivalent CPU | **4.50%** | 22.72% | about 80% lower |
| CPU time | **5.02 s** | 25.34 s | about 5.05× less |
| RSS | **7,216 KiB** | 50,008 KiB | 42 MiB less / 85.6% lower |
| Virtual memory | **9,608 KiB** | 551,824 KiB | much smaller |
| Threads | **1** | 10 | 90% fewer |
| Fixed service listeners | **HTTP :1986** | API :1984, RTSP :8554, WebRTC TCP/UDP :8555, mDNS | smaller attack surface |
| Binary size | 6,182,396 B | **4,588,084 B** | go2rtc smaller |

Observed output during sampling:

| Metric | r2rtc | go2rtc |
|---|---:|---:|
| Output H.264/RTP bytes | 18,719,364 | 22,132,237 |
| Output packets | 16,223 | 40,021 |
| CPU time per output MB | **0.268 s** | 1.145 s |

Normalized by output bytes, go2rtc consumed about **4.27×** the CPU time of r2rtc in that K2 run.

> Packet counts and drop metrics are not directly comparable: upstream path, RTP fragmentation, reorder strategy, and accounting differ. CPU, RSS, threads, and process-level sampling came from the same device and the same window, so they are suitable for comparing local resource cost.

## Extra savings when only r2rtc runs

r2rtc does not call `http://127.0.0.1:8000/call/webrtc_local`. If the K2 uses only r2rtc, the go2rtc camera bridge can be stopped so `webrtc_local` has no consumer.

On-device measurements:

| State | webrtc_local single-core CPU | RSS | Threads |
|---|---:|---:|---:|
| go2rtc reading `webrtc_local` | 7.28% | 11,244 KiB | 7 |
| stop go2rtc, keep r2rtc only | **0.00% during sample** | 10,192 KiB | 5 |

The idle sample lasted 101.56 seconds, and `webrtc_local` CPU jiffies did not increase. r2rtc stayed in `state=active`, and video forwarding continued. That shows the r2rtc and `webrtc_local` data paths are independent.

The current K2 go2rtc bridge is managed by a custom script:

```sh
/etc/init.d/S99camera stop
```

Stopping it terminates go2rtc and the associated camera watchdog. For an r2rtc-only deployment, this saves roughly 49 MiB of go2rtc RSS, 10 threads, and about 22.72% single-core CPU. It also drops `webrtc_local` from about 7.28% single-core CPU to the sampled-no-growth level.

`webrtc_local` itself still stays resident and uses about 10 MiB RSS. Stopping it could free that memory and 5 idle threads, but it is part of the printer firmware and may be relaunched by the system. The project only recommends stopping the go2rtc bridge, not permanently removing or disabling `/usr/bin/webrtc_local`.

Before changing boot startup, back up `/etc/init.d/S99camera` and confirm that go2rtc’s RTSP, MSE, HLS, audio, and Home Assistant features are no longer needed. To restore:

```sh
/etc/init.d/S99camera start
```

## Why r2rtc is lighter on K2

### 1. Direct CamApp Unix Socket access

r2rtc gets compressed H.264 from the local `libdelivery` socket and does not establish upstream WebRTC. Compared with go2rtc’s `webrtc_local` path, it avoids:

- ICE connectivity checks
- DTLS handshake and state machine
- SRTP decryption and authentication
- SDP / codec negotiation
- UDP WebRTC transport

### 2. Only one product goal

go2rtc is a full-purpose camera gateway. It supports RTSP, RTMP, WebRTC, HomeKit, HLS, MSE, MJPEG, FFmpeg, audio, and many protocol adapters. r2rtc only does:

```text
K2 CamApp H.264 → browser WebRTC
```

No unused protocol modules, transcoders, discovery code, audio graph, admin graph, or multi-source routing.

### 3. Stay compressed end to end

r2rtc does not:

- decode H.264
- re-encode H.264
- convert colorspaces
- scale or post-process images
- process audio

The browser handles scaling, so the K2 does not spend CPU on it.

### 4. Single owner, fixed limits

Media state is driven by a single-thread runtime and single-owner data structures. Key limits:

| Resource | Limit |
|---|---:|
| Viewers | 4 |
| HTTP concurrent connections | 8 |
| simultaneous negotiations | 4 |
| RTP reorder window | 64 packets / 50 ms |
| media queue per Viewer | 256 packets / 512 KiB / 8 timestamps |
| control queue | 32 messages |
| supervisor queue | 32 messages |
| downstream connect timeout | 10 s |
| no-media timeout | 5 s |

The code does not let queues, tasks, or Viewers grow without bound because of broken clients or network jitter.

### 5. Built for Cortex-A7

ARMv7 release builds use:

```toml
[profile.release]
codegen-units = 1
lto = "fat"
opt-level = 3
panic = "abort"
strip = "symbols"

[target.armv7-unknown-linux-musleabihf]
rustflags = ["-C", "target-cpu=cortex-a7"]
```

A/B measurements showed each output RTP packet costs about 7.4% less CPU than the earlier `opt-level = "z"` artifact, without increasing runtime complexity.

## What r2rtc is not for

r2rtc is not a drop-in replacement for go2rtc. Continue using [go2rtc](https://github.com/AlexxIT/go2rtc) for:

- RTSP, RTMP, HLS, MSE, MJPEG, or HomeKit output
- multi-brand, multi-protocol camera aggregation
- audio or bidirectional talkback
- FFmpeg transcoding
- multi-source mixing or complex codec negotiation
- Home Assistant integration
- a full admin API and general-purpose web UI

r2rtc’s advantage comes from narrowing the problem. Expanding it to the go2rtc feature set also expands resource cost and maintenance cost.

## Quick start

### Configuration

On K2, `1986` is recommended to avoid conflicting with go2rtc’s default `1984`:

```toml
cam_app_socket = "/tmp/delivery_socket100"
cam_app_station_id = 60000
cam_app_topic = 10000
listen = "0.0.0.0:1986"
```

Default config path:

```text
/etc/r2rtc/config.toml
```

You can also pass an absolute path:

```sh
r2rtc --config /absolute/path/config.toml
```

### Version

```sh
r2rtc -v
r2rtc --version
```

Example:

```text
r2rtc 0.1.0 commitId=786c27ec3f976a66abda2b23dabf55510bd18e9d
```

The commit ID is read from Git at build time. For source archives without `.git`, set `R2RTC_COMMIT_ID` to a hexadecimal commit ID while building; otherwise the value is `unknown`.

### Page and API

| Address | Purpose |
|---|---|
| `GET /stream.html` | responsive browser Viewer |
| `GET /healthz` | lifecycle and resource metrics |

### Build

#### Local development

```sh
cargo build --all-targets --all-features
cargo test --all-targets --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

#### ARMv7 artifact

```sh
tools/cross/check-armv7.sh
```

The ARMv7 script emits the static K2 artifact, verifies the ELF, and records evidence under `.omo/evidence/armv7-cross-build/`.

#### Package build

```sh
tools/package.sh
tools/test-package.sh
```

Then copy `dist/r2rtc-armv7/rootfs` to a trusted staging host and install with `tools/install.sh PACKAGE_ROOT /`.

### AI implementation note

The current project codebase was implemented entirely by AI-assisted coding sessions, with evidence gathered and changes applied through the same tooling workflow documented here.

## License

MIT
