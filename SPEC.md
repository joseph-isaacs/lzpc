# `.lzpc` File Format Specification (v1)

All multi-byte integers are **little-endian**.

## 1. File Layout

```text
+--------------------------------------------------+
| File Header (16 bytes)                           |
+--------------------------------------------------+
| Frame 0: [wire_len: u32][PVLZ frame bytes]       |
| Frame 1: [wire_len: u32][PVLZ frame bytes]       |
| ...                                              |
| End-of-Frames Sentinel: [0u32] (4 bytes)         |
+--------------------------------------------------+
| Optional Seek Table Footer (if FLAG_SEEK_TABLE)  |
+--------------------------------------------------+
```

## 2. File Header (16 bytes)

| Offset | Size | Field | Description |
| :--- | ---: | :--- | :--- |
| `0` | `4` | `magic` | ASCII `LZPC` (`0x4C 0x5A 0x50 0x43`) |
| `4` | `1` | `version` | Format version (`1`) |
| `5` | `1` | `flags` | Bit `0` (`0x01`): `FLAG_CHECKSUM` (per-frame 64-bit checksum); Bit `1` (`0x02`): `FLAG_SEEK_TABLE` (trailing seek table); Bits `2..=7`: reserved (`0`) |
| `6` | `2` | `reserved0` | Must be `0` |
| `8` | `4` | `chunk_size` | Nominal uncompressed bytes per independent frame (`65_536..=67_108_864`) |
| `12` | `4` | `reserved1` | Must be `0` |

Decoders MUST reject unknown flag bits, unsupported versions, and non-zero reserved bytes.

## 3. Independent Frames

Each frame is encoded as:
- `wire_len: u32` (`> 0`): byte length of the immediately following `PVLZ` frame.
- `payload: [u8; wire_len]`: a self-contained `PVLZ` frame produced by `lz::compress_bytes_with` (or `lz::compress_bytes_with_checksum` when `FLAG_CHECKSUM` is set).

A `wire_len` of `0` marks the end of the frame stream.

## 4. Seek Table Footer (Optional, `FLAG_SEEK_TABLE`)

Immediately following the `0u32` end-of-frames sentinel:

| Offset (from table start) | Size | Field | Description |
| :--- | ---: | :--- | :--- |
| `0` | `4` | `num_frames` | Number of frames `N` |
| `4` | `8 * N` | `entries[N]` | Each entry is `[wire_len: u32, raw_len: u32]` |
| `4 + 8 * N` | `8` | `total_raw_len` | Total uncompressed file size in bytes |
| `12 + 8 * N` | `4` | `footer_size` | Total byte size of this footer (`20 + 8 * N`) |
| `16 + 8 * N` | `4` | `footer_magic` | ASCII `CPLZ` (`0x43 0x50 0x4C 0x5A`) |

Readers can inspect total size, frame count, and perform O(1) random-access range decompression by reading the last 8 bytes (`footer_size` + `CPLZ`) and jumping directly to the seek table.
