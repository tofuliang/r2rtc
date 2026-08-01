# r2rtc

面向 Creality K2 系列打印机的轻量级 H.264 WebRTC 网关。

`r2rtc` 直接订阅 K2 本机 CamApp 的 `libdelivery` Unix Socket，将 Annex-B H.264 重新封装为 RTP，并通过浏览器可直接播放的 WebRTC 输出。项目只实现 K2 实时画面所需的最小链路，不包含通用摄像头网关的协议矩阵、转码器、音频和管理后台。

> 适用场景：已经取得 K2 系统访问权限，希望在打印机本机以尽可能低的 CPU 和内存成本提供浏览器视频预览。

## 特点

- **绕过上游 WebRTC**：直接读取 `/tmp/delivery_socket100`，不经过打印机的 `/call/webrtc_local`。
- **不解码、不转码**：H.264 全程保持压缩态，只进行 Annex-B 解析、RTP 分片、排序和 SRTP 封装。
- **低资源占用**：K2 实机单 Viewer 测得约 7.2 MiB RSS、1 个线程。
- **按需启动媒体链路**：第一个 Viewer 到来时启动 CamApp ingress，最后一个 Viewer 离开后延迟回收。
- **边界明确**：最多 4 个 Viewer，队列、HTTP、协商、超时和重试均有固定上限。
- **自动恢复**：浏览器 WebRTC 失败后自动重连；CamApp 中断由 supervisor 进行有限重试和清理。
- **完整画面显示**：Viewer 使用 `object-fit: contain` 保留完整摄像头画面，并显示连续播放时间。
- **单线程运行时**：Tokio current-thread runtime；crate 全局 `forbid(unsafe_code)`。
- **K2 定向优化**：ARMv7 release 使用 fat LTO、`opt-level = 3` 和 `target-cpu=cortex-a7`。
- **静态 ARMv7 制品**：ELF32、EABI5、hard-float，无 `PT_INTERP`、`DT_NEEDED` 或 GLIBC 引用。

## 运行架构

### r2rtc

```mermaid
flowchart LR
    CamApp[CamApp / libdelivery] -->|Unix Socket\nAnnex-B H.264| Ingress[r2rtc CamApp ingress]
    Ingress --> Packetizer[H.264 RTP packetizer]
    Packetizer --> Bounds[Reorder window\nFrame-aware bounded queue]
    Bounds --> Egress[str0m ICE / DTLS / SRTP]
    Egress -->|WebRTC| Browser[Browser]
```

核心路径：

1. 连接本机 `/tmp/delivery_socket100`。
2. 使用 station ID 和 topic 注册只读视频订阅。
3. 读取 Annex-B H.264 access unit。
4. 生成单 NAL RTP 或 FU-A 分片。
5. 在固定大小的重排窗口和帧队列中处理连续性。
6. 使用 `str0m` 建立下游 ICE、DTLS 和 SRTP。
7. 浏览器直接打开 `/stream.html` 播放。

上游没有 ICE、DTLS、SRTP 和 SDP 协商；WebRTC 只存在于 `r2rtc → Browser` 这一段。

### K2 上的 go2rtc 1.9.14

K2 实测配置：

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

该链路需要同时维护上游和下游 WebRTC，并加载 go2rtc 的通用 stream graph、API、RTSP、WebRTC、mDNS 及多协议能力。

## K2 实机资源对比

测量环境：

- 设备：`K2Pro-B928`
- 系统：Tina/OpenWrt，Linux 5.4.61，ARMv7，2 个 Cortex-A7 核心
- r2rtc：commit `54f7149`，1 个活跃 Viewer
- go2rtc：1.9.14，revision `b5948cf`，1 个活跃 Viewer
- 两个进程在同一台 K2 上同时运行并读取同一摄像头
- 采样窗口：111.55 秒
- CPU 来源：`/proc/<pid>/stat` 与 `/proc/stat`
- 内存和线程来源：`/proc/<pid>/status`

| 指标 | r2rtc | go2rtc | r2rtc 优势 |
|---|---:|---:|---:|
| 双核总 CPU | **2.25%** | 11.36% | 约低 80% |
| 折算单核 CPU | **4.50%** | 22.72% | 约低 80% |
| CPU 时间 | **5.02 s** | 25.34 s | 约 5.05× 更少 |
| RSS | **7,216 KiB** | 50,008 KiB | 少 42 MiB / 低 85.6% |
| 虚拟内存 | **9,608 KiB** | 551,824 KiB | 显著更小 |
| 线程数 | **1** | 10 | 少 90% |
| 固定服务监听 | **HTTP :1986** | API :1984、RTSP :8554、WebRTC TCP/UDP :8555、mDNS | 更小攻击面 |
| 二进制大小 | 6,182,396 B | **4,588,084 B** | go2rtc 更小 |

采样期间的实际输出：

| 指标 | r2rtc | go2rtc |
|---|---:|---:|
| 输出 H.264/RTP 字节 | 18,719,364 | 22,132,237 |
| 输出包 | 16,223 | 40,021 |
| 每输出 MB 使用的 CPU 时间 | **0.268 s** | 1.145 s |

按输出字节归一化后，go2rtc 在该次 K2 实测中的 CPU 时间约为 r2rtc 的 **4.27 倍**。

> 两者的包数量和 drop 指标不能直接等价比较：上游接入方式、RTP 分片、重排策略和统计口径不同。CPU、RSS、线程和进程级采样来自同一设备、同一时间窗口，可用于比较本机资源成本。

## 只运行 r2rtc 时的额外节省

r2rtc 不调用 `http://127.0.0.1:8000/call/webrtc_local`。如果 K2 只使用 r2rtc，可以停止 go2rtc camera bridge，让 `webrtc_local` 没有消费者。

K2 同机实测：

| 状态 | webrtc_local 单核 CPU | RSS | 线程 |
|---|---:|---:|---:|
| go2rtc 正在读取 `webrtc_local` | 7.28% | 11,244 KiB | 7 |
| 停止 go2rtc、仅保留 r2rtc | **采样期 0.00%** | 10,192 KiB | 5 |

空闲采样持续 101.56 秒，`webrtc_local` 的进程 CPU jiffies 没有增长；同时 r2rtc 保持 `state=active`，视频转发未中断。这证明 r2rtc 与 `webrtc_local` 数据路径相互独立。

当前 K2 的 go2rtc bridge 由自定义脚本管理：

```sh
/etc/init.d/S99camera stop
```

停止它会结束 go2rtc 和配套 camera watchdog。对于 r2rtc-only 部署，这会带来两部分收益：

1. 直接释放 go2rtc 约 49 MiB RSS、10 个线程和约 22.72% 单核 CPU。
2. `webrtc_local` 因没有上游 WebRTC consumer，从约 7.28% 单核 CPU 降到本次采样不可见的水平。

因此，在本次同时运行对比的负载下，切换为 r2rtc-only 可避免约 **30 个单核 CPU 百分点**的 go2rtc + active `webrtc_local` 开销，并释放约 **49 MiB** go2rtc 常驻内存。

`webrtc_local` 进程本身仍会常驻并占用约 10 MiB RSS。理论上停止它还能释放这部分内存和 5 个空闲线程，但它属于打印机固件组件，可能被系统守护进程拉起，也可能影响原厂本地预览、云服务或其他固件功能。项目默认只建议停止 go2rtc bridge，不建议永久删除或禁用 `/usr/bin/webrtc_local`。

在修改开机启动前，应先备份 `/etc/init.d/S99camera`，并确认不再需要 go2rtc 的 RTSP、MSE、HLS、音频或 Home Assistant 能力。需要恢复时执行：

```sh
/etc/init.d/S99camera start
```

## 为什么 r2rtc 在 K2 上更轻

### 1. 直接读取 CamApp Unix Socket

r2rtc 从本机 `libdelivery` 获取压缩 H.264，不需要建立上游 WebRTC。相比 go2rtc 的 `webrtc_local` 路径，省去了上游：

- ICE connectivity checks
- DTLS handshake 和状态机
- SRTP 解密与认证
- SDP/codec 协商
- UDP WebRTC transport

### 2. 只有一个产品目标

go2rtc 是功能完整的通用摄像头网关，官方支持 RTSP、RTMP、WebRTC、HomeKit、HLS、MSE、MJPEG、FFmpeg、双向音频和大量私有协议。r2rtc 只负责：

```text
K2 CamApp H.264 → 浏览器 WebRTC
```

没有不需要的协议模块、转码器、设备发现、音频图、管理图和多源路由。

### 3. 全程保持 H.264 压缩态

r2rtc 不进行：

- H.264 解码
- H.264 重编码
- 色彩空间转换
- 缩放或图像处理
- 音频处理

视频缩放由浏览器完成，不消耗 K2 CPU。

### 4. 单所有者、固定上限

媒体状态由单线程 runtime 和单所有者数据结构驱动。关键上限包括：

| 资源 | 上限 |
|---|---:|
| Viewer | 4 |
| HTTP 并发连接 | 8 |
| 同时协商 | 4 |
| RTP 重排窗口 | 64 包 / 50 ms |
| 单 Viewer 媒体队列 | 256 包 / 512 KiB / 8 timestamps |
| 控制队列 | 32 条消息 |
| Supervisor 队列 | 32 条消息 |
| 下游连接超时 | 10 秒 |
| 无媒体超时 | 5 秒 |

不会根据异常客户端或网络抖动无限增长队列、任务或 Viewer。

### 5. 针对 Cortex-A7 编译

ARMv7 制品启用：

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

A/B 实测中，每个输出 RTP 包的 CPU 成本相对原 `opt-level = "z"` 制品降低约 7.4%，且没有增加运行时代码复杂度。

## r2rtc 不适合什么场景

r2rtc 不是 go2rtc 的通用替代品。以下需求应继续使用 [go2rtc](https://github.com/AlexxIT/go2rtc)：

- RTSP、RTMP、HLS、MSE、MJPEG 或 HomeKit 输出
- 多品牌、多协议摄像头聚合
- 音频或双向对讲
- FFmpeg 转码
- 多源混流、复杂 codec negotiation
- Home Assistant 等通用平台集成
- 需要完整管理 API 和通用 Web UI

r2rtc 的优势来自主动缩小问题范围。如果扩大到 go2rtc 的功能集合，资源和维护成本也会随之上升。

## 快速使用

### 配置

K2 上推荐使用 `1986`，避免与 go2rtc 默认的 `1984` 冲突：

```toml
cam_app_socket = "/tmp/delivery_socket100"
cam_app_station_id = 60000
cam_app_topic = 10000
listen = "0.0.0.0:1986"
```

默认配置路径：

```text
/etc/r2rtc/config.toml
```

也可以指定绝对路径：

```sh
r2rtc --config /absolute/path/config.toml
```

### 查看版本

```sh
r2rtc -v
r2rtc --version
```

输出示例：

```text
r2rtc 0.1.0 commitId=786c27ec3f976a66abda2b23dabf55510bd18e9d
```

构建时默认从 Git 读取 commit ID。没有 `.git` 的源码归档应在构建时设置十六进制 `R2RTC_COMMIT_ID`；未设置时输出 `unknown`。

### 页面和接口

| 地址 | 用途 |
|---|---|
| `GET /stream.html` | 自适应浏览器 Viewer |
| `GET /stream.html?debug=1` | WebRTC/H.264 可视化诊断 Viewer |
| `POST /api/webrtc` | SDP offer/answer 信令 |
| `GET /healthz` | 生命周期和资源指标 |

K2 示例：

```text
http://192.168.1.52:1986/stream.html
http://192.168.1.52:1986/healthz
http://192.168.1.52:1986/stream.html?debug=1
```

Viewer 行为：

- 保持完整视频比例，不裁切画面
- 左下角显示连续播放时间
- WebRTC 失败后退避重连
- 断线后播放时间归零
- 重连并重新播放后重新计时

诊断模式会显示运行时、User-Agent、iframe 状态、H.264 receiver capabilities、本地 offer、服务端 answer、信令状态和连接错误。诊断失败后不会自动重试，避免覆盖现场；复制信息后可点击 `Retry` 手动重试。普通 `/stream.html` 不显示诊断面板，并保持自动重连行为。

### 本机编译和检查

补丁版 `str0m` 从锁定的 crates.io 原包和补丁生成，不提交完整上游源码。首次构建或清理 `.vendor/` 后先运行：

```sh
tools/vendor/prepare-str0m.sh
```

```sh
cargo build --all-targets --all-features
cargo test --all-targets --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
```

### CamApp 数据源诊断

只读探针位于 `tools/diagnostics/cam-app-probe.py`，可在 K2 上验证 Unix Socket、帧率、码率以及 SPS/PPS/IDR 是否持续输出：

```sh
python3 tools/diagnostics/cam-app-probe.py --seconds 3
```

完整的协议发现、静态分析、动态跟踪、差分验证和事实边界见 [`docs/cam-app-reverse-engineering-CN.md`](docs/cam-app-reverse-engineering-CN.md)。

### 构建 ARMv7/K2 安装包

构建脚本要求 macOS ARM64，并使用锁定版本的 Rust、cargo-zigbuild 和 Zig：

```sh
tools/package.sh
tools/test-package.sh
tools/cross/check-armv7.sh
```

输出：

```text
dist/r2rtc-armv7/rootfs/usr/bin/r2rtc
dist/r2rtc-armv7/rootfs/etc/init.d/r2rtc
dist/r2rtc-armv7/rootfs/etc/r2rtc/config.toml
dist/r2rtc-armv7/manifest.txt
dist/r2rtc-armv7/elf.json
```

制品门禁检查：

- ARM ELF32 / EABI5 / hard-float
- 静态链接
- 无 GLIBC、`PT_INTERP` 和 `DT_NEEDED`
- 最大 8 MiB
- 锁定的 native/crypto provenance

### K2 初次安装

```sh
scp -r dist/r2rtc-armv7/rootfs root@K2_IP:/tmp/r2rtc-package
scp tools/install.sh root@K2_IP:/tmp/r2rtc-install.sh
ssh root@K2_IP
chmod 0755 /tmp/r2rtc-install.sh
/tmp/r2rtc-install.sh /tmp/r2rtc-package /
/etc/init.d/r2rtc enable
/etc/init.d/r2rtc start
```

### AI 实现说明

当前项目代码库由 AI 辅助编码会话完整实现；本仓库中保留的证据与修改流程记录了这一过程。

## 许可证

MIT
