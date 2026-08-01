#!/usr/bin/env python3
"""Read-only probe for cam_app's libdelivery H.264 publisher."""

import argparse
import json
import socket
import struct
import sys
import time

HEADER = struct.Struct("<II")
U32 = struct.Struct("<I")
TOPIC_VIDEO = 10_000
SYSTEM_REGISTER_STATION = 0x0001_0000
SYSTEM_ADD_TOPICS = 0x0001_0001
MAX_PAYLOAD_BYTES = 16 * 1024 * 1024


def send_packet(sock, packet_type, payload):
    sock.sendall(HEADER.pack(len(payload), packet_type) + payload)


def annex_b_nal_types(payload):
    offsets = []
    cursor = 0
    while cursor + 3 <= len(payload):
        if payload[cursor : cursor + 3] == b"\x00\x00\x01":
            offsets.append(cursor + 3)
            cursor += 3
        elif cursor + 4 <= len(payload) and payload[cursor : cursor + 4] == b"\x00\x00\x00\x01":
            offsets.append(cursor + 4)
            cursor += 4
        else:
            cursor += 1
    return [payload[offset] & 0x1F for offset in offsets if offset < len(payload)]


def parse_args():
    parser = argparse.ArgumentParser(
        description="Subscribe to cam_app H.264 without changing camera state"
    )
    parser.add_argument("--socket", default="/tmp/delivery_socket100")
    parser.add_argument("--station-id", type=int, default=65_000)
    parser.add_argument("--topic", type=int, default=TOPIC_VIDEO)
    parser.add_argument("--seconds", type=float, default=3.0)
    parser.add_argument("--output", help="optional Annex-B output path")
    return parser.parse_args()


def main():
    args = parse_args()
    if not 0 <= args.station_id <= 0xFFFF:
        raise SystemExit("--station-id must fit in an unsigned 16-bit integer")
    if args.seconds <= 0:
        raise SystemExit("--seconds must be positive")

    counts = {"frames": 0, "bytes": 0, "idr": 0, "sps": 0, "pps": 0}
    started = time.monotonic()
    deadline = started + args.seconds
    buffer = bytearray()
    output = open(args.output, "wb") if args.output else None

    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as subscriber:
            subscriber.settimeout(min(args.seconds, 1.0))
            subscriber.connect(args.socket)
            station = U32.pack(args.station_id)
            send_packet(subscriber, SYSTEM_REGISTER_STATION, station)
            send_packet(
                subscriber,
                SYSTEM_ADD_TOPICS,
                station + U32.pack(args.topic),
            )

            while time.monotonic() < deadline:
                try:
                    chunk = subscriber.recv(64 * 1024)
                except socket.timeout:
                    continue
                if not chunk:
                    break
                buffer.extend(chunk)

                while len(buffer) >= HEADER.size:
                    payload_len, packet_type = HEADER.unpack_from(buffer)
                    if payload_len > MAX_PAYLOAD_BYTES:
                        raise RuntimeError(
                            "invalid libdelivery payload length: {}".format(payload_len)
                        )
                    packet_len = HEADER.size + payload_len
                    if len(buffer) < packet_len:
                        break
                    payload = bytes(buffer[HEADER.size:packet_len])
                    del buffer[:packet_len]
                    if packet_type != args.topic:
                        continue

                    nal_types = annex_b_nal_types(payload)
                    counts["frames"] += 1
                    counts["bytes"] += len(payload)
                    counts["idr"] += int(5 in nal_types)
                    counts["sps"] += nal_types.count(7)
                    counts["pps"] += nal_types.count(8)
                    if output is not None:
                        output.write(payload)
    finally:
        if output is not None:
            output.close()

    elapsed = time.monotonic() - started
    summary = {
        "socket": args.socket,
        "station_id": args.station_id,
        "topic": args.topic,
        "elapsed_seconds": round(elapsed, 3),
        "frames": counts["frames"],
        "payload_bytes": counts["bytes"],
        "frames_per_second": round(counts["frames"] / elapsed, 3),
        "megabits_per_second": round(counts["bytes"] * 8 / elapsed / 1_000_000, 3),
        "idr_frames": counts["idr"],
        "sps_nals": counts["sps"],
        "pps_nals": counts["pps"],
        "trailing_buffer_bytes": len(buffer),
    }
    print(json.dumps(summary, sort_keys=True))
    if counts["frames"] == 0:
        print("no H.264 packets received", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
