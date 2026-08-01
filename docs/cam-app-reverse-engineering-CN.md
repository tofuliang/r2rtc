# CamApp 本地视频协议逆向说明

## 1. 目标与边界

本文说明如何在已获授权的 K2 设备上，以只读、可复现的方式分析 `cam_app` 与本机 `libdelivery` 之间的视频发布协议，并记录 r2rtc 当前已经验证的协议事实。

目标是订阅现有 H.264 数据，不修改摄像头状态、不注入媒体、不发送未知控制命令。逆向工作应在自有设备或明确授权的设备上进行；开始前记录固件版本和二进制哈希，避免把一个固件版本的结论直接推广到其他版本。

## 2. 结论摘要

当前实现确认的默认参数：

| 项目 | 值 |
|---|---|
| Unix Socket | `/tmp/delivery_socket100` |
| 传输类型 | Unix domain `SOCK_STREAM` |
| 字节序 | little-endian |
| 包头 | `payload_len: u32` + `packet_type: u32` |
| `cam_app` publisher station | `100` |
| 注册 station 类型 | `0x0001_0000` |
| 添加 topic 类型 | `0x0001_0001` |
| r2rtc subscriber base ID | `60000`；设备探针使用过 `65000`、`65001` |
| 视频 topic | `10000` (`0x0000_2710`) |
| 视频负载 | Annex-B H.264 access unit |
| 关键 NAL 类型 | IDR=5、SPS=7、PPS=8 |
| 本次设备实测 | `1280x720`、约 `15 fps`、H.264 High、SPS profile-level-id `64001f` |

线上的通用帧格式为：

```text
0               4               8
+---------------+---------------+--------------------+
| payload_len   | packet_type   | payload            |
| u32 little    | u32 little    | payload_len bytes  |
+---------------+---------------+--------------------+
```

Unix stream 不保留消息边界。一次 `read` 可能只得到半个包，也可能得到多个包，因此必须先累积字节，再按 `8 + payload_len` 拆包。

测试固件的 publisher 每个媒体包都以一次 `send(..., 8 + payload_len, MSG_NOSIGNAL)` 发出。一次设备兼容性实验中，订阅端把 header 和 payload 分两次写入时 ingress 超时并返回 504；改为先拼成连续的 `header + payload` 缓冲区再提交后正常收流。当前实现据此采用完整帧单次 `write_all`，但尚不能断言所有固件都硬性依赖 syscall 写边界。接收端绝不能依赖一次 `read` 对应一个完整包，仍须按字节流累积拆包。

## 3. 逆向前的取证记录

先建立不可变的分析基线：

```sh
uname -a
cat /etc/openwrt_release 2>/dev/null || true
pidof cam_app
readlink /proc/$(pidof cam_app)/exe
sha256sum /proc/$(pidof cam_app)/exe
```

至少记录：

- 设备型号和固件版本；
- `cam_app` 二进制 SHA256；
- 进程启动参数；
- 分析时间；
- 是否有打印、录像或其他客户端正在使用摄像头；
- 所有采集命令及其原始输出。

不要直接修改设备上的 `cam_app`。静态分析时复制二进制到分析机，并保留原始哈希。

## 4. 定位 Unix Socket

### 4.1 从进程文件描述符定位

```sh
pid=$(pidof cam_app)
for fd in /proc/$pid/fd/*; do
    printf '%s -> ' "$fd"
    readlink "$fd"
done
```

同时查看系统 Unix Socket 表：

```sh
cat /proc/net/unix
```

重点寻找：

```text
/tmp/delivery_socket100
```

需要区分监听端和连接端。仅看到路径不足以证明负载类型，还需要结合系统调用和数据内容验证。

### 4.2 从静态字符串交叉验证

在分析机上：

```sh
file cam_app
sha256sum cam_app
strings -a cam_app | grep -E 'delivery_socket|libdelivery|topic|station'
```

字符串只能作为定位线索，不能单独作为协议结论。编译器可能内联或删除字符串，相同字符串也可能被无关代码使用。

## 5. 动态观察系统调用

若实验固件提供 `strace`，在无业务负载的短时间窗口内附加：

```sh
strace -ff -tt -T -s 256 -xx \
  -e trace=connect,accept,read,write,recvfrom,sendto,close \
  -p "$(pidof cam_app)"
```

观察目标：

1. 哪个进程连接 `/tmp/delivery_socket100`；
2. 建连后最先写出的字节；
3. 头部字段是否以 little-endian 解释；
4. `read` 返回的数据是否以 Annex-B start code 开头；
5. 包长度是否始终等于头部声明值；
6. 媒体到达频率和 topic 是否稳定。

附加跟踪可能改变时序。不要用一次 trace 的间隔直接断言帧率；帧率应由较长时间的负载计数验证。

本次设备上的 syscall trace 还确认：publisher 对同一 access unit 向多个已订阅 socket 分别执行内容完全相同的 `send`。例如一个关键帧包同时写入 fd 11 和 fd 12，开头均为：

```text
37 05 00 00  10 27 00 00  00 00 00 01 67 64 00 1f ...
^^^^^^^^^^^  ^^^^^^^^^^^  ^^^^^^^^^^^^^^^^^^^^^^^^^^^
payload_len  topic=10000  Annex-B SPS, profile 64/level 1f
```

`0x00000537 = 1335` 字节 payload，加 8 字节头部后 syscall 长度为 1343 字节。这同时交叉验证了长度字段、topic 字段、字节序和 Annex-B 起始码。

## 6. 还原注册握手

订阅端连接 socket 后发送两个包。

### 6.1 注册 station

```text
packet_type = 0x0001_0000
payload_len = 4
payload     = station_id as u32 little-endian
```

以 station ID `65000` (`0x0000_FDE8`) 为例：

```text
04 00 00 00  00 00 01 00  e8 fd 00 00
^^^^^^^^^^^  ^^^^^^^^^^^  ^^^^^^^^^^^
payload_len  packet_type   station
```

### 6.2 添加视频 topic

```text
packet_type = 0x0001_0001
payload_len = 8
payload     = station_id:u32le + topic:u32le
```

station `65000`、topic `10000` (`0x0000_2710`) 的字节为：

```text
08 00 00 00  01 00 01 00  e8 fd 00 00  10 27 00 00
^^^^^^^^^^^  ^^^^^^^^^^^  ^^^^^^^^^^^  ^^^^^^^^^^^
payload_len  packet_type   station      topic
```

只应测试已知的注册和订阅类型。不要枚举或发送未知 system packet type；未知类型可能具有写配置、控制摄像头或影响其他订阅者的语义。

## 7. 识别视频负载

订阅成功后，视频包具有：

```text
packet_type = 10000
payload     = Annex-B H.264 access unit
```

典型负载开头：

```text
00 00 00 01 67 ...   # SPS，NAL type 7
00 00 00 01 68 ...   # PPS，NAL type 8
00 00 00 01 65 ...   # IDR，NAL type 5
```

也需要接受三字节 start code：

```text
00 00 01
```

NAL 类型由首字节低 5 位得到：

```text
nal_type = nal_header & 0x1f
```

验证负载时应检查：

- 每个 access unit 是否从 Annex-B start code 开始；
- SPS、PPS 是否定期出现；
- IDR 是否持续出现；
- SPS/PPS 是否在第一幅可独立解码的 IDR 前已经取得；
- topic 之外的包是否被正确忽略；
- socket 断开或无媒体时客户端是否能超时退出。

本次保存的样本从任意 GOP 中间开始时，`ffprobe` 曾输出 `non-existing PPS 0 referenced` 和 `no frame`；继续读到 SPS/PPS/IDR 后仍识别出 H.264 High、1280x720 并解析出后续帧。因此生产端等待“已获得 SPS + PPS + IDR”的首个自描述 access unit，不是 libdelivery 线协议要求，而是防止下游从不可解码位置起播的必要适配。

可以把探针输出保存为 `.h264`，再在分析机上用独立解码器验证，但不要把解码器加入 r2rtc 的运行依赖。

## 8. 使用仓库内只读探针验证

仓库提供：

```text
tools/diagnostics/cam-app-probe.py
```

默认执行：

```sh
python3 tools/diagnostics/cam-app-probe.py --seconds 3
```

指定参数：

```sh
python3 tools/diagnostics/cam-app-probe.py \
  --socket /tmp/delivery_socket100 \
  --station-id 65000 \
  --topic 10000 \
  --seconds 10 \
  --output /tmp/cam-app.h264
```

探针会输出：

- 收到的 access unit 数量；
- payload 字节数；
- 实测帧率和码率；
- IDR 帧数量；
- SPS/PPS NAL 数量；
- 结束时尚未组成完整包的尾部字节数。

这里的“只读”表示不发送摄像头控制命令；建立订阅仍然需要发送 station 注册和 topic 添加包。

建议至少满足：

```text
frames > 0
idr_frames > 0
sps_nals > 0
pps_nals > 0
trailing_buffer_bytes = 0
```

短时间窗口中没有 SPS/PPS 不一定表示协议错误，可能只是采集窗口没有覆盖关键帧周期，应延长采集时间后再判断。

## 9. 静态分析的交叉验证方法

将 `cam_app` 导入 Ghidra、IDA 或 Binary Ninja 后：

1. 搜索 socket 路径 `/tmp/delivery_socket100`；
2. 搜索常量 `0x00010000`、`0x00010001`、`10000`；
3. 从 Unix socket 的 `connect`、`read`、`write` 调用点反向追踪；
4. 识别写入前的 8 字节结构组装；
5. 确认长度和类型字段的字节序；
6. 从 topic 分发逻辑追踪视频 payload 的来源；
7. 搜索 Annex-B start code 和 H.264 NAL type 掩码 `0x1f`；
8. 将静态结果与 syscall trace、探针输出逐项对照。

不要仅凭反编译器生成的变量名命名协议字段。字段语义应至少由两类证据确认，例如“静态数据流 + 动态字节序列”或“动态字节序列 + 可解码 H.264”。

## 10. 差分实验

在不发送未知命令的前提下，可以做有限差分：

### station ID

使用两个不冲突的非零 station ID 分别订阅，观察：

- 是否都能收到媒体；
- station 冲突时连接是否被替换或拒绝；
- 断开一个订阅者是否影响另一个订阅者。

生产实现会基于配置值、进程 ID 和 ingress generation 派生 station ID。这是 r2rtc 的冲突规避策略，不是已证明的 libdelivery 协议要求。

### topic

只对已知 topic 做正向验证。错误 topic 可以用于确认过滤行为，但不要扫描整个 `u32` 空间，也不要尝试未知 system topic。

### 时间窗口

分别采集 3 秒、10 秒和一个完整关键帧周期，比较帧率、码率及 SPS/PPS/IDR 计数。若结论随窗口显著变化，应记录为动态行为，而不是固定协议常量。

## 11. 协议事实与 r2rtc 策略的边界

以下属于已经验证的 CamApp/libdelivery 协议事实：

- 使用 Unix stream；
- 8 字节 little-endian 包头；
- station 注册包和 topic 添加包；
- `cam_app` publisher station 为 `100`；
- 视频 topic `10000`；
- 视频 payload 是 Annex-B H.264；
- publisher 每个 access unit 形成一个 delivery packet，并向每个订阅 socket 各发送一份；
- 同一 publisher 支持至少两个额外只读 subscriber 与原生 `webrtc_local` 并存；
- stream 可能发生任意分段，需要累积拆包；

以下是 r2rtc 的防御或适配策略，不应描述成上游协议要求：

- 单包最大 4 MiB；
- RTP payload type 96；
- RTP 时钟 90 kHz；
- 当前按 15 fps 使用 6000 timestamp step；
- RTP payload 上限 1200 字节；
- 固定本地 SSRC；
- 必须等到同时具有 SPS、PPS 和 IDR 才启动下游；
- 无媒体超时和重试策略。
- 订阅控制帧先拼成连续缓冲区再执行一次 `write_all` 的兼容策略。

实际帧率应由探针测量。若未来固件输出可变帧率，固定 15 fps timestamp 策略需要重新评估。

## 12. 尚未确认的部分

当前不应断言：

- 所有固件版本都使用相同 socket、topic 和包类型；
- station ID 的全局唯一性和冲突规则；
- 是否存在正式的 unsubscribe 包；
- `deliveryStation::subscribe` 第三个参数固定传 `0` 时的具体语义；
- 是否存在安全的关键帧请求包；
- 其他 topic 的含义；
- 最大合法 payload 长度；
- 分辨率、帧率和 H.264 profile 永远固定；
- CamApp 重启或 OTA 后协议 ABI 保持兼容。

每次固件 OTA 后至少重新执行：socket 定位、握手抓取、探针采集、SPS/PPS/IDR 检查和二进制哈希记录。

## 13. 证据保存格式

建议为每个固件版本保存：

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

这些是设备分析产物，不应直接加入 r2rtc 源码仓库。若需要长期归档，应放入访问受控、明确标注固件版本和授权范围的独立存储。

## 14. 与当前实现的对应关系

| 协议部分 | 实现位置 |
|---|---|
| 默认 socket、station、topic | `src/webrtc/cam_app.rs` |
| 注册和添加 topic | `register` |
| 8 字节包读写 | `write_delivery_packet`、`read_delivery_packet` |
| Annex-B 拆分 | `annex_b_ranges` |
| SPS/PPS/IDR 等待 | `read_initial_keyframe` |
| H.264 profile 提取 | `profile_level_id` |
| 单 NAL/FU-A RTP 封装 | `packetize_nal` |
| 设备只读验证 | `tools/diagnostics/cam-app-probe.py` |
| 协议单元测试 | `subscribes_and_reads_cam_app_libdelivery_frames` |

修改协议实现前，应先更新本说明中的事实等级，再补充可重复的字节级测试和设备探针结果。

## 15. 本次设备取证快照

以下数值来自同一台已授权 K2 设备的一次会话快照，只用于说明证据链，不应直接推广到其他固件。

### 15.1 摄像头与进程

`cam_app` 的实际启动命令为：

```text
/usr/bin/cam_app -i /dev/v4l/by-id/main-video0 -t 0 -w 1280 -h 720 -f 15 -c
```

设备节点关系与当前格式：

```text
/dev/v4l/by-id/main-video0 -> /dev/video0
driver: uvcvideo 5.4.61
camera: Ingenic HD Web Camera, serial Ucamera001
active format: H264 1280x720, 15/1 fps
sizeimage: 2097152 bytes
```

摄像头枚举出的压缩格式包括 MJPEG 和 H.264；H.264 在 1280x720、800x600、640x480、640x360 下均报告支持 30、25、20、15、10、7、5 fps。该能力表只证明 UVC 设备可协商这些模式，不证明在厂商完整业务链路中把 `cam_app` 改到 25/30 fps 是安全的。

`/proc/3502/fd` 映射确认：

```text
fd 4 -> /dev/video0
fd 5 -> /mnt/UDISK/timelapse/main_output.h264
fd 6 -> /tmp/shm/main_timelapse
fd 7 -> /tmp/shm/main_ai_image
fd 9 -> /tmp/delivery_socket100 listener
fd 11/12 -> connected libdelivery subscribers
```

因此 `cam_app` 同时承担摄像头采集、timelapse、AI image 和本地 H.264 发布。r2rtc 选择只读订阅而不是抢占 `/dev/video0`，避免改变这些厂商功能的设备状态。

### 15.2 二进制与运行时

当时复制并检查到的文件大小为：

| 文件 | 大小 |
|---|---:|
| `/usr/bin/cam_app` | 54,892 bytes |
| `/usr/bin/webrtc_local` | 129,084 bytes |
| `/usr/lib/libdelivery.so` | 95,600 bytes |
| `/usr/lib/libshm.so` | 9,548 bytes |

`cam_app` 和 `webrtc_local` 是 ARM hard-float glibc 动态程序，加载器为 `/lib/ld-linux-armhf.so.3`，并依赖 `libstdc++.so.6`。会话没有保存这些厂商文件的 SHA256，因此这些大小不能充当固件指纹；后续复测必须补充固件版本和二进制哈希。

## 16. 静态反汇编得到的调用关系

### 16.1 `cam_app` 发布端

动态符号表确认 `cam_app` 导入：

```text
deliveryStation::deliveryStation(...)
deliveryStation::publish(unsigned short, char const*, int)
deliveryStation::destroy()
```

调用点反汇编确认构造 publisher station 时使用常量 `100`，发布媒体时使用 topic `0x2710`：

```asm
mov  r3, #100
...
movw r1, #0x2710
bl   deliveryStation::publish
```

这比仅凭 socket 名称推断 station/topic 更强：常量直接进入厂商 C++ API 的构造和发布调用。

### 16.2 `webrtc_local` 订阅端

动态符号表确认 `webrtc_local` 导入：

```text
deliveryStation::deliveryStation(...)
deliveryStation::subscribe(unsigned short, unsigned short, unsigned short)
deliveryStation::destroy()
```

`send_h264_thread` 中的订阅调用为：

```asm
mov  r3, #0
movw r2, #0x2710
mov  r1, #100
bl   deliveryStation::subscribe
```

对应高层语义：

```cpp
station.subscribe(100, 10000, 0);
```

收到的 payload 随后进入厂商 `h264_packetizer.c`；二进制同时包含 `rtp_h264_pack_nalu`、`rtp_h264_pack_fu_a` 等符号和字符串。这证明原生链路也是“libdelivery Annex-B H.264 -> RTP H.264”，不是从 socket 中读取已封装 RTP。

### 16.3 `libdelivery.so` 内部符号

用于还原 wire protocol 的关键符号包括：

```text
packData::pack(char const*, int, unsigned int)
unpackData::unpack()
localSocket::send_message(char const*, unsigned int, unsigned int)
subscribeWorker::send_topic(unsigned int, SYSTEM_TOPICS)
subscribeManager::add_subscribe_topic(unsigned int, unsigned int)
publishManager::publish(unsigned int, char const*, int)
```

反汇编显示 subscriber socket 进入已连接状态后发送 `0x00010000`，`subscribeWorker::add_topic` 使用 `0x00010001`。结合 Python 探针实际收流结果，得到本文第 6 节的两个控制包格式。

## 17. 动态媒体包证据

### 17.1 普通 P 帧

一次 syscall trace：

```text
send(fd, "\x91\x01\x00\x00\x10\x27\x00\x00\x00\x00\x00\x01\x41...",
     409, MSG_NOSIGNAL) = 409
```

解释：

```text
91 01 00 00 -> payload_len = 0x191 = 401
10 27 00 00 -> packet_type = 0x2710 = 10000
00 00 00 01 41 -> Annex-B non-IDR slice, NAL type 1
409 = 8-byte header + 401-byte payload
```

### 17.2 关键帧 access unit

关键帧 delivery packet 的 payload 中连续出现：

```text
00 00 00 01 67 64 00 1f ...  # SPS, High profile, level 3.1
00 00 00 01 68 ee ...        # PPS
... IDR NAL type 5 ...
```

这说明一次 publish 对应一个 access unit，access unit 可以包含多个 Annex-B NAL，而不是“一次 publish 只包含一个 NAL”。RTP 化时必须先拆出全部 NAL，再对超出 MTU 的 NAL 使用 FU-A；RTP marker 只能设置在该 access unit 最后一个 NAL 的最后一个 RTP 包上。

## 18. 只读探针与并发订阅实测

### 18.1 单探针

5.02 秒探针结果：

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

该窗口约每 15 个 access unit 出现一次 SPS/PPS/IDR，即约 1 秒一个关键帧组；这是当前场景的观测值，不是协议常量。静态画面下的 0.047 Mbit/s 也不能代表运动场景的上限码率。

### 18.2 两个额外 subscriber 并发

两个探针使用 station ID `65000`、`65001` 同时订阅 8 秒：

| station | elapsed | frames | fps | payload bytes | IDR | SPS | PPS | trailing |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 65000 | 8.007 s | 119 | 14.861 | 71,838 | 8 | 8 | 8 | 0 |
| 65001 | 8.045 s | 120 | 14.915 | 71,916 | 8 | 8 | 8 | 0 |

syscall trace 同时显示相同媒体包分别写入两个 subscriber fd。实验后 `cam_app` PID 3502 和原生 `webrtc_local` PID 3528 均存活。由此确认当前固件至少支持“原生订阅者 + 两个额外只读订阅者”并存，且 publisher 会为每个 subscriber 复制 delivery packet。

尚未确认 subscriber 数量上限、慢 subscriber 的背压策略、station 冲突行为和跨固件稳定性。

## 19. H.264 样本分析

保存的 Annex-B 样本被 `ffprobe` 识别为：

```text
codec: H.264
profile: High
width: 1280
height: 720
SPS profile-level-id: 64001f
```

探针实测约 15 fps，与 `cam_app -f 15` 和 V4L2 当前 `15/1` 一致。`ffprobe` 对从 GOP 中间开始的文件曾给出 `non-existing PPS 0 referenced`；这是采样起点问题，不能据此否定后续帧。生产实现应从持续字节流中收集最新 SPS/PPS，并等到 IDR 后再向下游暴露完整 codec contract。

`ffprobe` 对该无容器裸流报告过 `r_frame_rate=30/1`、`avg_frame_rate=25/1`，但 delivery packet 计数、进程参数和 V4L2 当前状态三者均为约 15 fps。因此裸流的推导帧率不是可靠协议事实。

## 20. 为什么采用 Rust 原生 wire protocol

直接链接厂商 `libdelivery.so` 会把 r2rtc 绑定到：

- glibc 与厂商 ARM hard-float ABI；
- `libstdc++` 和 C++ name mangling；
- `deliveryStation` 私有类布局和生命周期；
- 固件内动态库版本。

而 r2rtc 的 K2 制品是静态链接的 ARMv7 musl ELF。通过 `tokio::net::UnixStream` 原生实现 8 字节 framing 和两个已知订阅控制包，可以保持单文件静态制品，不引入 `unsafe` FFI，也不复制厂商二进制。

此选择不意味着 wire protocol 已成为稳定公共 API。OTA 后仍必须重新验证 socket、控制包、topic、SPS/PPS/IDR 和并发订阅行为。

## 21. 结论与证据等级

| 结论 | 静态证据 | 动态证据 | 设备探针 | 等级 |
|---|---|---|---|---|
| publisher station = 100 | `cam_app` 构造调用常量 | socket 路径/连接关系 | 间接 | 已确认 |
| video topic = 10000 | publish/subscribe 调用常量 | packet header `10 27 00 00` | 正常收流 | 已确认 |
| header = len + type, u32le | `packData`/`unpackData` | syscall 长度与字节吻合 | 尾部 0 字节 | 已确认 |
| 注册类型 `0x10000` | connected callback 常量 | 完整控制帧可订阅 | 正常收流 | 已确认 |
| 添加 topic 类型 `0x10001` | `add_topic` 常量 | 完整控制帧可订阅 | 正常收流 | 已确认 |
| payload = Annex-B H.264 AU | publish 到 H.264 packetizer | start code + NAL | SPS/PPS/IDR 计数 | 已确认 |
| 至少三个 subscriber 并存 | manager/worker 结构 | 多 fd 相同 send | 双探针 + `webrtc_local` | 已确认于当前固件 |
| 1280x720 High 约 15 fps | 进程参数 | V4L2 当前格式 | probe + ffprobe | 当前设备观测 |
| station ID 冲突/复用规则 | 不完整 | 未做受控全矩阵实验 | 未确认 | 未确认 |
| 最大 payload / subscriber 上限 | 不完整 | 未触碰边界 | 未确认 | 未确认 |

## 22. AI 实现说明

当前项目代码库由 AI 辅助编码会话完整实现；本文记录的分析过程、证据与修改流程也都由同一工具链完成。
