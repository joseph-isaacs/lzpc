// SPDX-License-Identifier: Apache-2.0

//! `.lzpc` container header, seek table footer, and in-memory / random-access APIs.

use lz::Level;
use lz::LzPivcoDecoder;
use lz::LzPivcoEncoder;

use crate::error::Error;
use crate::error::Result;

/// 4-byte file header magic (`LZPC`).
pub const FILE_MAGIC: [u8; 4] = *b"LZPC";
/// 4-byte seek-table footer magic (`CPLZ`).
pub const FOOTER_MAGIC: [u8; 4] = *b"CPLZ";
/// Current `.lzpc` container format version.
pub const FORMAT_VERSION: u8 = 1;
/// Size of the fixed file header in bytes.
pub const HEADER_SIZE: usize = 16;

/// Header flag bit 0: each frame carries a verified 64-bit content checksum.
pub const FLAG_CHECKSUM: u8 = 0x01;
/// Header flag bit 1: trailing seek table footer is present.
pub const FLAG_SEEK_TABLE: u8 = 0x02;
const KNOWN_FLAGS: u8 = FLAG_CHECKSUM | FLAG_SEEK_TABLE;

/// Minimum allowed independent frame chunk size (`64 KiB`).
pub const MIN_CHUNK_SIZE: u32 = 64 * 1024;
/// Default independent frame chunk size (`4 MiB`).
pub const DEFAULT_CHUNK_SIZE: u32 = 4 * 1024 * 1024;
/// Maximum allowed independent frame chunk size (`64 MiB`).
pub const MAX_CHUNK_SIZE: u32 = 64 * 1024 * 1024;

/// Maps numeric CLI levels `1..=11` to [`lz::Level`].
#[must_use]
pub const fn level_from_number(n: u8) -> Option<Level> {
    match n {
        1 => Some(Level::Warp),
        2 => Some(Level::Hyper),
        3 => Some(Level::Turbo),
        4 => Some(Level::Sprint),
        5 => Some(Level::Rapid),
        6 => Some(Level::RapidOpt),
        7 => Some(Level::Fast),
        8 => Some(Level::Balanced),
        9 => Some(Level::High),
        10 => Some(Level::Optimal),
        11 => Some(Level::Ultra),
        _ => None,
    }
}

/// Maps a [`lz::Level`] to its numeric level `1..=11`.
#[must_use]
pub const fn level_to_number(level: Level) -> u8 {
    match level {
        Level::Warp => 1,
        Level::Hyper => 2,
        Level::Turbo => 3,
        Level::Sprint => 4,
        Level::Rapid => 5,
        Level::RapidOpt => 6,
        Level::Fast => 7,
        Level::Balanced => 8,
        Level::High => 9,
        Level::Optimal => 10,
        Level::Ultra => 11,
    }
}

/// Configuration for encoding `.lzpc` files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodeOptions {
    /// Compression effort tier (`1..=11`).
    pub level: Level,
    /// Uncompressed bytes per independent seekable frame (`64 KiB..=64 MiB`).
    pub chunk_size: u32,
    /// Include per-frame 64-bit content checksums (verified automatically on decode).
    pub checksum: bool,
    /// Emit a trailing seek table footer for O(1) inspection and range reads.
    pub seek_table: bool,
}

impl Default for EncodeOptions {
    fn default() -> Self {
        Self {
            level: Level::Balanced,
            chunk_size: DEFAULT_CHUNK_SIZE,
            checksum: true,
            seek_table: true,
        }
    }
}

impl EncodeOptions {
    /// Creates options with the given compression level and defaults for all other settings.
    #[must_use]
    pub const fn new(level: Level) -> Self {
        Self {
            level,
            chunk_size: DEFAULT_CHUNK_SIZE,
            checksum: true,
            seek_table: true,
        }
    }

    /// Validates options before encoding.
    pub fn validate(self) -> Result<()> {
        if self.chunk_size < MIN_CHUNK_SIZE || self.chunk_size > MAX_CHUNK_SIZE {
            return Err(Error::format(format!(
                "invalid chunk_size {} (must be {MIN_CHUNK_SIZE}..={MAX_CHUNK_SIZE})",
                self.chunk_size
            )));
        }
        Ok(())
    }

    #[must_use]
    pub(crate) const fn flags(self) -> u8 {
        let mut f = 0u8;
        if self.checksum {
            f |= FLAG_CHECKSUM;
        }
        if self.seek_table {
            f |= FLAG_SEEK_TABLE;
        }
        f
    }
}

/// Parsed 16-byte `.lzpc` file header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileHeader {
    /// Format version (`1`).
    pub version: u8,
    /// Bitmask of [`FLAG_CHECKSUM`] and [`FLAG_SEEK_TABLE`].
    pub flags: u8,
    /// Nominal uncompressed bytes per independent frame.
    pub chunk_size: u32,
}

impl FileHeader {
    /// Encodes the 16-byte header.
    #[must_use]
    pub const fn to_bytes(self) -> [u8; HEADER_SIZE] {
        let cs = self.chunk_size.to_le_bytes();
        [
            FILE_MAGIC[0],
            FILE_MAGIC[1],
            FILE_MAGIC[2],
            FILE_MAGIC[3],
            self.version,
            self.flags,
            0,
            0,
            cs[0],
            cs[1],
            cs[2],
            cs[3],
            0,
            0,
            0,
            0,
        ]
    }

    /// Parses and strictly validates a 16-byte `.lzpc` header.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < HEADER_SIZE {
            return Err(Error::format("truncated .lzpc header"));
        }
        if bytes[..4] != FILE_MAGIC {
            return Err(Error::format("invalid .lzpc magic bytes"));
        }
        let version = bytes[4];
        if version != FORMAT_VERSION {
            return Err(Error::format(format!(
                "unsupported .lzpc version {version} (expected {FORMAT_VERSION})"
            )));
        }
        let flags = bytes[5];
        if (flags & !KNOWN_FLAGS) != 0 {
            return Err(Error::format(format!(
                "unsupported .lzpc header flags {flags:#04x}"
            )));
        }
        if bytes[6] != 0
            || bytes[7] != 0
            || bytes[12] != 0
            || bytes[13] != 0
            || bytes[14] != 0
            || bytes[15] != 0
        {
            return Err(Error::format("non-zero reserved bytes in .lzpc header"));
        }
        let chunk_size = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if !(MIN_CHUNK_SIZE..=MAX_CHUNK_SIZE).contains(&chunk_size) {
            return Err(Error::format(format!(
                "invalid .lzpc chunk_size {chunk_size}"
            )));
        }
        Ok(Self {
            version,
            flags,
            chunk_size,
        })
    }

    /// Returns `true` if per-frame 64-bit checksums are enabled.
    #[must_use]
    pub const fn has_checksum(self) -> bool {
        (self.flags & FLAG_CHECKSUM) != 0
    }

    /// Returns `true` if a trailing seek table footer is present.
    #[must_use]
    pub const fn has_seek_table(self) -> bool {
        (self.flags & FLAG_SEEK_TABLE) != 0
    }
}

/// One frame entry in the trailing seek table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SeekEntry {
    /// Compressed `PVLZ` payload byte length (excluding the 4-byte frame length prefix).
    pub wire_len: u32,
    /// Uncompressed byte length of this frame.
    pub raw_len: u32,
}

/// Parsed seek table footer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeekTable {
    /// Per-frame `(wire_len, raw_len)` entries in file order.
    pub entries: Vec<SeekEntry>,
    /// Total uncompressed byte length across all frames.
    pub total_raw_len: u64,
}

impl SeekTable {
    /// Encodes the seek table footer into `out`.
    pub fn write_into(&self, out: &mut Vec<u8>) -> Result<()> {
        let num_frames = u32::try_from(self.entries.len())
            .map_err(|_| Error::format("too many frames for .lzpc seek table"))?;
        let footer_size = 20u32
            .checked_add(
                num_frames
                    .checked_mul(8)
                    .ok_or_else(|| Error::format("seek table size overflow"))?,
            )
            .ok_or_else(|| Error::format("seek table size overflow"))?;
        out.extend_from_slice(&num_frames.to_le_bytes());
        for e in &self.entries {
            out.extend_from_slice(&e.wire_len.to_le_bytes());
            out.extend_from_slice(&e.raw_len.to_le_bytes());
        }
        out.extend_from_slice(&self.total_raw_len.to_le_bytes());
        out.extend_from_slice(&footer_size.to_le_bytes());
        out.extend_from_slice(&FOOTER_MAGIC);
        Ok(())
    }

    /// Parses the seek table footer from the tail of a complete `.lzpc` byte slice.
    ///
    /// Returns `(table, footer_start_offset)`.
    pub fn parse_from_file(data: &[u8]) -> Result<(Self, usize)> {
        if data.len() < HEADER_SIZE + 4 + 20 {
            return Err(Error::format("truncated .lzpc seek table footer"));
        }
        let n = data.len();
        if data[n - 4..n] != FOOTER_MAGIC {
            return Err(Error::format("invalid .lzpc footer magic"));
        }
        let footer_size =
            u32::from_le_bytes([data[n - 8], data[n - 7], data[n - 6], data[n - 5]]) as usize;
        if footer_size < 20 || footer_size > n - HEADER_SIZE - 4 {
            return Err(Error::format("invalid .lzpc footer size"));
        }
        let start = n - footer_size;
        let num_frames = u32::from_le_bytes([
            data[start],
            data[start + 1],
            data[start + 2],
            data[start + 3],
        ]) as usize;
        let expected_size = 20usize
            .checked_add(
                num_frames
                    .checked_mul(8)
                    .ok_or_else(|| Error::format("seek table frame count overflow"))?,
            )
            .ok_or_else(|| Error::format("seek table size overflow"))?;
        if expected_size != footer_size {
            return Err(Error::format("seek table footer size mismatch"));
        }
        let mut entries = Vec::with_capacity(num_frames);
        let mut sum_raw = 0u64;
        let mut cur = start + 4;
        for _ in 0..num_frames {
            let wire_len =
                u32::from_le_bytes([data[cur], data[cur + 1], data[cur + 2], data[cur + 3]]);
            let raw_len =
                u32::from_le_bytes([data[cur + 4], data[cur + 5], data[cur + 6], data[cur + 7]]);
            sum_raw = sum_raw
                .checked_add(u64::from(raw_len))
                .ok_or_else(|| Error::format("seek table total_raw_len overflow"))?;
            entries.push(SeekEntry { wire_len, raw_len });
            cur += 8;
        }
        let total_raw_len = u64::from_le_bytes([
            data[cur],
            data[cur + 1],
            data[cur + 2],
            data[cur + 3],
            data[cur + 4],
            data[cur + 5],
            data[cur + 6],
            data[cur + 7],
        ]);
        if total_raw_len != sum_raw {
            return Err(Error::format("seek table total_raw_len mismatch"));
        }
        Ok((
            Self {
                entries,
                total_raw_len,
            },
            start,
        ))
    }
}

/// Summary metadata returned by [`inspect`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInfo {
    /// Parsed header.
    pub header: FileHeader,
    /// Number of independent compressed frames.
    pub num_frames: usize,
    /// Total uncompressed byte length.
    pub total_raw_len: u64,
    /// Total `.lzpc` file byte length.
    pub total_wire_len: usize,
}

/// Compresses an in-memory slice into a complete `.lzpc` container.
pub fn compress_slice(input: &[u8], opts: EncodeOptions) -> Result<Vec<u8>> {
    opts.validate()?;
    let header = FileHeader {
        version: FORMAT_VERSION,
        flags: opts.flags(),
        chunk_size: opts.chunk_size,
    };
    let mut out = Vec::with_capacity(input.len() / 2 + 128);
    out.extend_from_slice(&header.to_bytes());

    let mut enc = LzPivcoEncoder::new();
    let mut frame_buf = Vec::new();
    let mut entries = Vec::new();

    for chunk in input.chunks(opts.chunk_size as usize) {
        if opts.checksum {
            lz::compress_bytes_with_checksum(chunk, opts.level, &mut enc, &mut frame_buf)?;
        } else {
            lz::compress_bytes_with(chunk, opts.level, &mut enc, &mut frame_buf)?;
        }
        let wire_len = u32::try_from(frame_buf.len())
            .map_err(|_| Error::format("compressed frame exceeds 4 GiB"))?;
        let raw_len = u32::try_from(chunk.len())
            .map_err(|_| Error::format("uncompressed frame exceeds 4 GiB"))?;
        out.extend_from_slice(&wire_len.to_le_bytes());
        out.extend_from_slice(&frame_buf);
        entries.push(SeekEntry { wire_len, raw_len });
    }

    // End-of-frames sentinel (`0u32`).
    out.extend_from_slice(&0u32.to_le_bytes());

    if opts.seek_table {
        let table = SeekTable {
            entries,
            total_raw_len: input.len() as u64,
        };
        table.write_into(&mut out)?;
    }

    Ok(out)
}

/// Decompresses a complete `.lzpc` container in memory.
pub fn decompress_slice(data: &[u8]) -> Result<Vec<u8>> {
    let header = FileHeader::parse(data)?;
    let (frames_end, expected_total) = if header.has_seek_table() {
        let (table, footer_start) = SeekTable::parse_from_file(data)?;
        (footer_start, Some(table.total_raw_len))
    } else {
        (data.len(), None)
    };

    let mut out = if let Some(total) = expected_total {
        let cap = usize::try_from(total)
            .map_err(|_| Error::format("decompressed size exceeds usize"))?;
        let mut v = Vec::new();
        v.try_reserve_exact(cap)
            .map_err(|_| Error::format("failed to allocate output buffer"))?;
        v
    } else {
        Vec::new()
    };

    let mut dec = LzPivcoDecoder::new();
    let mut cur = HEADER_SIZE;
    let mut frame_raw = Vec::new();
    let mut saw_sentinel = false;

    while cur < frames_end {
        if cur + 4 > frames_end {
            return Err(Error::format("truncated .lzpc frame length prefix"));
        }
        let wire_len =
            u32::from_le_bytes([data[cur], data[cur + 1], data[cur + 2], data[cur + 3]]) as usize;
        cur += 4;
        if wire_len == 0 {
            saw_sentinel = true;
            break;
        }
        if cur + wire_len > frames_end {
            return Err(Error::format("truncated .lzpc frame payload"));
        }
        let frame_wire = &data[cur..cur + wire_len];
        cur += wire_len;

        let raw_len = lz::decompressed_len(frame_wire)?;
        if raw_len > MAX_CHUNK_SIZE as usize {
            return Err(Error::format("frame decompressed length exceeds maximum"));
        }
        frame_raw.resize(raw_len, 0);
        let written = lz::decompress_bytes_into(frame_wire, &mut dec, &mut frame_raw)?;
        if written != raw_len {
            return Err(Error::format("frame decompressed length mismatch"));
        }
        out.extend_from_slice(&frame_raw[..written]);
    }

    if !saw_sentinel {
        return Err(Error::format("missing .lzpc end-of-frames sentinel"));
    }
    if cur != frames_end {
        return Err(Error::format("unexpected trailing bytes in .lzpc file"));
    }
    if let Some(total) = expected_total
        && out.len() as u64 != total
    {
        return Err(Error::format("total decompressed size mismatch"));
    }

    Ok(out)
}

/// Inspects a `.lzpc` file's metadata. Uses the O(1) seek table when present,
/// or scans frame headers otherwise.
pub fn inspect(data: &[u8]) -> Result<FileInfo> {
    let header = FileHeader::parse(data)?;
    if header.has_seek_table() {
        let (table, _) = SeekTable::parse_from_file(data)?;
        return Ok(FileInfo {
            header,
            num_frames: table.entries.len(),
            total_raw_len: table.total_raw_len,
            total_wire_len: data.len(),
        });
    }

    let mut cur = HEADER_SIZE;
    let mut num_frames = 0usize;
    let mut total_raw_len = 0u64;
    let mut saw_sentinel = false;
    while cur < data.len() {
        if cur + 4 > data.len() {
            return Err(Error::format("truncated .lzpc frame length prefix"));
        }
        let wire_len =
            u32::from_le_bytes([data[cur], data[cur + 1], data[cur + 2], data[cur + 3]]) as usize;
        cur += 4;
        if wire_len == 0 {
            saw_sentinel = true;
            break;
        }
        if cur + wire_len > data.len() {
            return Err(Error::format("truncated .lzpc frame payload"));
        }
        let raw_len = lz::decompressed_len(&data[cur..cur + wire_len])?;
        total_raw_len = total_raw_len
            .checked_add(raw_len as u64)
            .ok_or_else(|| Error::format("total_raw_len overflow"))?;
        num_frames += 1;
        cur += wire_len;
    }
    if !saw_sentinel || cur != data.len() {
        return Err(Error::format("malformed .lzpc frame stream"));
    }
    Ok(FileInfo {
        header,
        num_frames,
        total_raw_len,
        total_wire_len: data.len(),
    })
}

/// Random-access byte-range decompression using the `.lzpc` seek table.
///
/// Only decompresses the independent frame(s) overlapping `[start..start + len)`.
pub fn decompress_range(data: &[u8], start: u64, len: usize) -> Result<Vec<u8>> {
    let header = FileHeader::parse(data)?;
    if !header.has_seek_table() {
        return Err(Error::format(
            "random-access decompress_range requires FLAG_SEEK_TABLE",
        ));
    }
    let (table, footer_start) = SeekTable::parse_from_file(data)?;
    let end = start
        .checked_add(len as u64)
        .ok_or_else(|| Error::format("range end overflow"))?;
    if end > table.total_raw_len {
        return Err(Error::format(format!(
            "requested range {start}..{end} exceeds file size {}",
            table.total_raw_len
        )));
    }
    if len == 0 {
        return Ok(Vec::new());
    }

    let mut out = Vec::with_capacity(len);
    let mut dec = LzPivcoDecoder::new();
    let mut frame_raw = Vec::new();
    let mut wire_off = HEADER_SIZE;
    let mut raw_off = 0u64;

    for entry in &table.entries {
        let frame_raw_len = u64::from(entry.raw_len);
        let frame_wire_len = entry.wire_len as usize;
        let frame_end = raw_off + frame_raw_len;

        if wire_off + 4 + frame_wire_len > footer_start {
            return Err(Error::format("seek table frame offset out of bounds"));
        }

        if frame_end > start && raw_off < end {
            let payload = &data[wire_off + 4..wire_off + 4 + frame_wire_len];
            frame_raw.resize(entry.raw_len as usize, 0);
            let written = lz::decompress_bytes_into(payload, &mut dec, &mut frame_raw)?;
            if written != entry.raw_len as usize {
                return Err(Error::format("seek table frame raw_len mismatch"));
            }
            let slice_start = start.saturating_sub(raw_off) as usize;
            let slice_end = (end.min(frame_end) - raw_off) as usize;
            out.extend_from_slice(&frame_raw[slice_start..slice_end]);
        }

        wire_off += 4 + frame_wire_len;
        raw_off = frame_end;
        if raw_off >= end {
            break;
        }
    }

    Ok(out)
}
