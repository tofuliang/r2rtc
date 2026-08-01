# CamApp Local Video Protocol Reverse Engineering

## 1. Scope

This document describes the read-only, reproducible analysis of the video publication protocol between `cam_app` and the local `libdelivery` stack on an authorized K2 device, and records the protocol facts currently verified by r2rtc.

The goal is to subscribe to existing H.264 data without changing camera state, injecting media, or sending unknown control commands. Reverse-engineering must be performed only on owned or explicitly authorized devices. Record the firmware version and binary hashes before drawing conclusions.

## 2. Summary

Verified defaults on the current firmware:

| Item | Value |
|---|---|
| Unix socket | `/tmp/delivery_socket100` |
| Transport | Unix domain `SOCK_STREAM` |
| Byte order | little-endian |
| Frame header | `payload_len: u32` + `packet_type: u32` |
| `cam_app` publisher station | `100` |
| register station packet type | `0x0001_0000` |
| add topic packet type | `0x0001_0001` |
| r2rtc subscriber base ID | `60000`; probes used `65000` and `65001` |
| video topic | `10000` (`0x0000_2710`) |
| media payload | Annex-B H.264 access unit |
| key NAL types | IDR=5, SPS=7, PPS=8 |
| current device observation | `1280x720`, about `15 fps`, H.264 High, SPS `profile-level-id=64001f` |

Frame format:

```text
0               4               8
+---------------+---------------+--------------------+
| payload_len   | packet_type   | payload            |
| u32 little    | u32 little    | payload_len bytes  |
+---------------+---------------+--------------------+
```

Unix streams do not preserve message boundaries. One `read` may return a partial packet or multiple packets. Accumulate bytes first, then split by `8 + payload_len`.

The firmware under test emits each media packet with a single `send(..., 8 + payload_len, MSG_NOSIGNAL)`. In one compatibility experiment, splitting the header and payload into two writes caused the ingress path to time out and return 504. Joining them into one contiguous `header + payload` buffer restored normal reception. That is an observed compatibility behavior, not yet a universal protocol law. The receiver still must treat the stream as a byte stream.

## 3. Evidence collection

Baseline commands:

```sh
uname -a
cat /etc/openwrt_release 2>/dev/null || true
pidof cam_app
readlink /proc/$(pidof cam_app)/exe
sha256sum /proc/$(pidof cam_app)/exe
```

Record at least:

- device model and firmware version;
- `cam_app` SHA256;
- process arguments;
- analysis time;
- whether printing, recording, or other clients are using the camera;
- every capture command and its raw output.

Do not modify `cam_app` on the device. Copy binaries to the analysis machine for static analysis and keep the original hashes.

## 4. Locating the Unix socket

### 4.1 From file descriptors

```sh
pid=$(pidof cam_app)
for fd in /proc/$pid/fd/*; do
    printf '%s -> ' "$fd"
    readlink "$fd"
 done
```

Also inspect the Unix socket table:

```sh
cat /proc/net/unix
```

Look for:

```text
/tmp/delivery_socket100
```

A path alone is not enough. Confirm with system calls and payload bytes.

### 4.2 Static string cross-check

```sh
file cam_app
sha256sum cam_app
strings -a cam_app | grep -E 'delivery_socket|libdelivery|topic|station'
```

Strings are only hints; they are not proof.

## 5. Dynamic syscall observation

If `strace` is available on the device:

```sh
strace -ff -tt -T -s 256 -xx \
  -e trace=connect,accept,read,write,recvfrom,sendto,close \
  -p "$(pidof cam_app)"
```

Observe:

1. which process connects to `/tmp/delivery_socket100`;
2. the first bytes written after connect;
3. whether header fields are little-endian;
4. whether `read` returns Annex-B start codes;
5. whether the packet length always matches the header;
6. whether media rate and topic stay stable.

Tracing can perturb timing. Do not infer fps from a short trace; measure over longer windows.

On the tested firmware, the publisher sends the same access unit to multiple subscribed sockets with identical bytes. A keyframe packet written to fd 11 and fd 12 started with:

```text
37 05 00 00  10 27 00 00  00 00 00 01 67 64 00 1f ...
```

`0x00000537 = 1335` bytes of payload, and 8 more bytes of header make the 1343-byte syscall length. This cross-checks length, topic, byte order, and Annex-B start code.

## 6. Reconstructed handshake

The subscriber sends two packets after connecting.

### 6.1 Register station

```text
packet_type = 0x0001_0000
payload_len = 4
payload     = station_id as u32 little-endian
```

Example with station ID `65000` (`0x0000_FDE8`):

```text
04 00 00 00  00 00 01 00  e8 fd 00 00
```

### 6.2 Add video topic

```text
packet_type = 0x0001_0001
payload_len = 8
payload     = station_id:u32le + topic:u32le
```

Example with station `65000` and topic `10000` (`0x0000_2710`):

```text
08 00 00 00  01 00 01 00  e8 fd 00 00  10 27 00 00
```

Only the known register and topic-add packets should be used. Unknown packet types may control camera state or affect other subscribers.

## 7. Identifying media payloads

After a successful subscription:

```text
packet_type = 10000
payload     = Annex-B H.264 access unit
```

Typical payload start:

```text
00 00 00 01 67 ...   # SPS, NAL type 7
00 00 00 01 68 ...   # PPS, NAL type 8
00 00 00 01 65 ...   # IDR, NAL type 5
```

Three-byte start codes must also be accepted:

```text
00 00 01
```

NAL type is the low 5 bits of the NAL header:

```text
nal_type = nal_header & 0x1f
```

Validate that:

- each access unit starts with an Annex-B start code;
- SPS and PPS appear periodically;
- IDR keeps arriving;
- SPS/PPS are available before the first independently decodable IDR;
- packets for other topics are ignored;
- the client times out cleanly when the socket closes or media stops.

When capture starts in the middle of a GOP, `ffprobe` may report `non-existing PPS 0 referenced` and `no frame`. After SPS/PPS/IDR arrive, the stream still decodes as H.264 High at 1280x720. Waiting until SPS + PPS + IDR are available is therefore an r2rtc compatibility policy, not a libdelivery protocol requirement.

## 8. Read-only probe

Tooling:

```text
tools/diagnostics/cam-app-probe.py
```

Default run:

```sh
python3 tools/diagnostics/cam-app-probe.py --seconds 3
```

Example with output file:

```sh
python3 tools/diagnostics/cam-app-probe.py \
  --socket /tmp/delivery_socket100 \
  --station-id 65000 \
  --topic 10000 \
  --seconds 10 \
  --output /tmp/cam-app.h264
```

The probe reports frames, bytes, fps, bitrate, IDR count, SPS/PPS count, and trailing incomplete bytes. It does not send camera-control commands, but it still needs to send the station register packet and topic-add packet to subscribe.

## 9. Static validation method

In Ghidra, IDA, or Binary Ninja:

1. search for `/tmp/delivery_socket100`;
2. search for `0x00010000`, `0x00010001`, and `10000`;
3. trace from `connect`, `read`, and `write` calls;
4. identify the 8-byte write framing;
5. confirm the length and type byte order;
6. trace where video payloads are sourced;
7. search for Annex-B start codes and the `0x1f` NAL mask;
8. compare static results with syscall traces and probe output.

Do not name protocol fields only from decompiler variable names. Confirm each field with at least two evidence types.

## 10. Differential experiments

### station ID

Use two non-zero station IDs and observe:

- whether both receive media;
- what happens on station collision;
- whether disconnecting one affects the other.

The production implementation derives station IDs from config, process ID, and ingress generation. That is r2rtc’s collision-avoidance policy, not a proven libdelivery requirement.

### topic

Only test known topics. Unknown topics may have control semantics.

### time window

Sample 3 seconds, 10 seconds, and one full keyframe interval. Compare fps, bitrate, and SPS/PPS/IDR counts.

## 11. Protocol facts vs r2rtc policy

Verified CamApp/libdelivery facts:

- Unix stream;
- 8-byte little-endian packet header;
- station register and topic-add packets;
- `cam_app` publisher station `100`;
- video topic `10000`;
- Annex-B H.264 payloads;
- each access unit is delivered as a packet to each subscriber socket;
- at least two additional read-only subscribers can coexist with native `webrtc_local` on the tested firmware;
- the stream may fragment arbitrarily;
- the tested firmware is sensitive to write boundaries for the control packets, and the compatibility fix is to submit the full frame in one `write_all`.

r2rtc policy, not upstream protocol requirements:

- max packet 4 MiB;
- RTP payload type 96;
- 90 kHz RTP clock;
- 6000 timestamp step at 15 fps;
- 1200-byte RTP payload limit;
- fixed local SSRC;
- wait until SPS + PPS + IDR before starting downstream;
- timeout and retry behavior.

## 12. Unconfirmed items

Do not assert:

- all firmware versions use the same socket, topic, and packet types;
- station ID uniqueness or collision rules;
- whether a formal unsubscribe packet exists;
- whether a safe keyframe-request packet exists;
- meanings of other topics;
- maximum legal payload size;
- that resolution, fps, and H.264 profile never change;
- that CamApp preserves protocol ABI across OTA updates.

Re-run socket discovery, handshake capture, probe sampling, SPS/PPS/IDR checks, and binary hash recording after each OTA.

## 13. Evidence archive

Suggested archive layout per firmware version:

```text
cam-app-analysis/<firmware-version>/
├── metadata.json
├── cam_app.sha256
├── proc-net-unix.txt
├── fd-map.txt
├── syscall-trace.txt
├── probe-summary.json
├── sample.h264
└── notes.md
```

These are device-analysis artifacts, not r2rtc source files.

## 14. Mapping to the current implementation

| Protocol part | Implementation location |
|---|---|
| default socket, station, topic | `src/webrtc/cam_app.rs` |
| register and topic-add | `register` |
| 8-byte packet read/write | `write_delivery_packet`, `read_delivery_packet` |
| Annex-B splitting | `annex_b_ranges` |
| SPS/PPS/IDR waiting | `read_initial_keyframe` |
| H.264 profile extraction | `profile_level_id` |
| single NAL / FU-A RTP packetization | `packetize_nal` |
| device read-only verification | `tools/diagnostics/cam-app-probe.py` |
| protocol unit test | `subscribes_and_reads_cam_app_libdelivery_frames` |

Update this document before changing the protocol implementation.

## 15. Device snapshot

These values came from one authorized K2 session and should not be generalized without revalidation.

### 15.1 Camera and processes

Actual `cam_app` command:

```text
/usr/bin/cam_app -i /dev/v4l/by-id/main-video0 -t 0 -w 1280 -h 720 -f 15 -c
```

Device and format:

```text
/dev/v4l/by-id/main-video0 -> /dev/video0
driver: uvcvideo 5.4.61
camera: Ingenic HD Web Camera, serial Ucamera001
active format: H264 1280x720, 15/1 fps
sizeimage: 2097152 bytes
```

The camera advertises MJPEG and H.264. At 1280x720, 800x600, 640x480, and 640x360 it reports 30, 25, 20, 15, 10, 7, and 5 fps. That capability table proves the UVC device can negotiate those modes; it does not prove that changing `cam_app` to 25/30 fps is safe in the vendor pipeline.

`/proc/3502/fd` showed:

```text
fd 4 -> /dev/video0
fd 5 -> /mnt/UDISK/timelapse/main_output.h264
fd 6 -> /tmp/shm/main_timelapse
fd 7 -> /tmp/shm/main_ai_image
fd 9 -> /tmp/delivery_socket100 listener
fd 11/12 -> connected libdelivery subscribers
```

So `cam_app` simultaneously handles camera capture, timelapse, AI image, and local H.264 publishing. r2rtc uses read-only subscription so it does not disturb those vendor features.

### 15.2 Binary/runtime facts

Observed file sizes:

| File | Size |
|---|---:|
| `/usr/bin/cam_app` | 54,892 bytes |
| `/usr/bin/webrtc_local` | 129,084 bytes |
| `/usr/lib/libdelivery.so` | 95,600 bytes |
| `/usr/lib/libshm.so` | 9,548 bytes |

Both `cam_app` and `webrtc_local` are ARM hard-float glibc binaries loaded by `/lib/ld-linux-armhf.so.3` and depend on `libstdc++.so.6`. The session did not preserve SHA256 for the vendor files.

## 16. Static call graph

### 16.1 `cam_app` publisher side

Dynamic symbols confirm `cam_app` imports:

```text
deliveryStation::deliveryStation(...)
deliveryStation::publish(unsigned short, char const*, int)
deliveryStation::destroy()
```

Disassembly confirms the publisher station constant is `100` and the media topic is `0x2710`:

```asm
mov  r3, #100
...
movw r1, #0x2710
bl   deliveryStation::publish
```

That is a stronger statement than naming the socket path alone.

### 16.2 `webrtc_local` subscriber side

Dynamic symbols confirm `webrtc_local` imports:

```text
deliveryStation::deliveryStation(...)
deliveryStation::subscribe(unsigned short, unsigned short, unsigned short)
deliveryStation::destroy()
```

Inside `send_h264_thread`, the subscription call is:

```asm
mov  r3, #0
movw r2, #0x2710
mov  r1, #100
bl   deliveryStation::subscribe
```

Equivalent high-level meaning:

```cpp
station.subscribe(100, 10000, 0);
```

The received payload then enters the vendor H.264 packetizer. The binary contains `rtp_h264_pack_nalu`, `rtp_h264_pack_fu_a`, and related symbols. So the native chain is `libdelivery` Annex-B H.264 to RTP H.264, not RTP already embedded in the socket payloads.

### 16.3 `libdelivery.so` internals

Key symbols used to reconstruct the wire protocol:

```text
packData::pack(char const*, int, unsigned int)
unpackData::unpack()
localSocket::send_message(char const*, unsigned int, unsigned int)
subscribeWorker::send_topic(unsigned int, SYSTEM_TOPICS)
subscribeManager::add_subscribe_topic(unsigned int, unsigned int)
publishManager::publish(unsigned int, char const*, int)
```

The disassembly shows the subscriber socket sending `0x00010000` after connection and `subscribeWorker::add_topic` using `0x00010001`.

## 17. Media packet evidence

### 17.1 P-frame example

One syscall trace:

```text
send(fd, "\x91\x01\x00\x00\x10\x27\x00\x00\x00\x00\x00\x01\x41...",
     409, MSG_NOSIGNAL) = 409
```

Interpretation:

```text
91 01 00 00 -> payload_len = 0x191 = 401
10 27 00 00 -> packet_type = 0x2710 = 10000
00 00 00 01 41 -> Annex-B non-IDR slice, NAL type 1
409 = 8-byte header + 401-byte payload
```

### 17.2 Keyframe access unit

A keyframe packet payload contains:

```text
00 00 00 01 67 64 00 1f ...  # SPS, High profile, level 3.1
00 00 00 01 68 ee ...        # PPS
... IDR NAL type 5 ...
```

This means one publish corresponds to one access unit. An access unit can contain multiple Annex-B NALs. RTP packetization therefore must split all NALs first, then use FU-A for NALs larger than the MTU. The RTP marker should only be set on the final RTP packet of the final NAL in that access unit.

## 18. Read-only probes and concurrency

### 18.1 Single probe

A 5.02-second probe produced:

```json
{
  "elapsed_seconds": 5.02,
  "frames": 76,
  "frames_per_second": 15.14,
  "payload_bytes": 29755,
  "megabits_per_second": 0.047,
  "idr_frames": 5,
  "sps_nals": 5,
  "pps_nals": 5,
  "station_id": 65000,
  "topic": 10000,
  "trailing_buffer_bytes": 0
}
```

This window showed roughly one SPS/PPS/IDR group per second. That is an observed value, not a protocol constant.

### 18.2 Two additional subscribers

Two probes with station IDs `65000` and `65001` ran concurrently for about 8 seconds:

| station | elapsed | frames | fps | payload bytes | IDR | SPS | PPS | trailing |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 65000 | 8.007 s | 119 | 14.861 | 71,838 | 8 | 8 | 8 | 0 |
| 65001 | 8.045 s | 120 | 14.915 | 71,916 | 8 | 8 | 8 | 0 |

The syscall trace showed identical media packets written separately to both subscriber fds. After the experiment, `cam_app` PID 3502 and native `webrtc_local` PID 3528 were still alive. On the tested firmware, the publisher therefore supports at least the native subscriber plus two extra read-only subscribers.

Subscriber limits, slow-subscriber backpressure, station collision behavior, and cross-firmware stability remain unconfirmed.

## 19. H.264 sample analysis

The saved Annex-B sample was recognized by `ffprobe` as:

```text
codec: H.264
profile: High
width: 1280
height: 720
SPS profile-level-id: 64001f
```

The probe measured about 15 fps, matching `cam_app -f 15` and the current V4L2 setting. When the sample started in the middle of a GOP, `ffprobe` reported `non-existing PPS 0 referenced`; after SPS/PPS/IDR arrived, decoding continued normally.

`ffprobe` also reported `r_frame_rate=30/1` and `avg_frame_rate=25/1` for the raw stream, but packet counts, process parameters, and V4L2 status all indicated about 15 fps. So those inferred rates are not reliable protocol facts.

## 20. Why the Rust native wire protocol exists

Linking against the vendor `libdelivery.so` would bind r2rtc to:

- glibc and the vendor ARM hard-float ABI;
- `libstdc++` and C++ name mangling;
- private `deliveryStation` layout and lifecycle;
- the exact shared-library version shipped in firmware.

r2rtc’s K2 artifact is a statically linked ARMv7 musl ELF. A native Rust `tokio::net::UnixStream` implementation of the 8-byte framing and the two known subscription control packets keeps the binary single-file, avoids `unsafe` FFI, and does not copy the vendor library.

That choice does not mean the wire protocol is a stable public API. OTA updates still require revalidation.

## 21. Conclusion and evidence levels

| Conclusion | Static evidence | Dynamic evidence | Probe evidence | Status |
|---|---|---|---|---|
| publisher station = 100 | `cam_app` constructor constant | socket/path relation | indirect | confirmed |
| video topic = 10000 | publish/subscribe constants | packet header `10 27 00 00` | normal reception | confirmed |
| header = len + type, u32le | `packData` / `unpackData` | syscall lengths and bytes match | trailing buffer zero | confirmed |
| register type `0x10000` | connected callback constant | control frame accepted | normal reception | confirmed |
| add topic type `0x10001` | `add_topic` constant | control frame accepted | normal reception | confirmed |
| payload = Annex-B H.264 AU | publish into H.264 packetizer | start codes + NALs | SPS/PPS/IDR counts | confirmed |
| at least three subscribers can coexist | manager/worker structure | identical sends to multiple fds | dual probes + `webrtc_local` | confirmed on this firmware |
| 1280x720 High at about 15 fps | process parameters | current V4L2 format | probe + ffprobe | device observation |
| station collision / reuse rules | incomplete | not fully exercised | unconfirmed | unconfirmed |
| maximum payload / subscriber count | incomplete | not pushed to boundary | unconfirmed | unconfirmed |

## 22. AI implementation note

The current project codebase was implemented entirely by AI-assisted coding sessions, with evidence gathered and changes applied through the same tooling workflow documented here.
