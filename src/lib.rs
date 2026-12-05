// SPDX-License-Identifier: Apache-2.0

//! Seekable, streaming `.lzpc` compressed file format backed by [`lz`] and `PIVCO`.
//!
//! # File Format
//!
//! Each `.lzpc` file consists of:
//! 1. A 16-byte [`FileHeader`] (`LZPC`, version `1`, flags, nominal `chunk_size`).
//! 2. Zero or more independent length-prefixed `PVLZ` frames (with optional per-frame 64-bit
//!    content checksums), terminated by a `0u32` sentinel.
//! 3. An optional trailing [`SeekTable`] footer (`CPLZ`) enabling O(1) metadata [`inspect`]
//!    and random-access byte-range [`decompress_range`].
//!
//! # Quick Start
//!
//! ```
//! use lzpc::{EncodeOptions, Level, compress_slice, decompress_range, decompress_slice};
//!
//! let data = b"hello seekable lzpc world! ".repeat(5_000);
//! let wire = compress_slice(&data, EncodeOptions::new(Level::Balanced))?;
//! assert_eq!(decompress_slice(&wire)?, data);
//! assert_eq!(decompress_range(&wire, 100, 64)?, &data[100..164]);
//! # Ok::<(), lzpc::Error>(())
//! ```

pub mod error;
pub mod format;
pub mod stream;

pub use error::Error;
pub use error::Result;
pub use format::DEFAULT_CHUNK_SIZE;
pub use format::EncodeOptions;
pub use format::FILE_MAGIC;
pub use format::FLAG_CHECKSUM;
pub use format::FLAG_SEEK_TABLE;
pub use format::FOOTER_MAGIC;
pub use format::FORMAT_VERSION;
pub use format::FileHeader;
pub use format::FileInfo;
pub use format::HEADER_SIZE;
pub use format::MAX_CHUNK_SIZE;
pub use format::MIN_CHUNK_SIZE;
pub use format::SeekEntry;
pub use format::SeekTable;
pub use format::compress_slice;
pub use format::decompress_range;
pub use format::decompress_slice;
pub use format::inspect;
pub use format::level_from_number;
pub use format::level_to_number;
pub use lz::Level;
pub use stream::FrameReader;
pub use stream::FrameWriter;

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::io::Read;
    use std::io::Write;

    use super::*;

    #[test]
    fn roundtrip_all_levels_and_empty() {
        let payload =
            b"{\"event\":\"page_view\",\"path\":\"/docs/lzpc\",\"ok\":true}\n".repeat(400);
        for n in 1..=11u8 {
            let level = level_from_number(n).expect("valid level");
            assert_eq!(level_to_number(level), n);
            let opts = EncodeOptions::new(level);
            let wire = compress_slice(&payload, opts).expect("compress");
            let dec = decompress_slice(&wire).expect("decompress");
            assert_eq!(dec, payload, "mismatch on level {n} ({level:?})");

            let info = inspect(&wire).expect("inspect");
            assert_eq!(info.total_raw_len, payload.len() as u64);
            assert_eq!(info.num_frames, 1);
            assert!(info.header.has_checksum());
            assert!(info.header.has_seek_table());
        }

        // Empty file roundtrip (with and without seek table).
        for seek_table in [true, false] {
            let opts = EncodeOptions {
                seek_table,
                ..EncodeOptions::default()
            };
            let wire = compress_slice(&[], opts).expect("empty compress");
            assert!(
                decompress_slice(&wire)
                    .expect("empty decompress")
                    .is_empty()
            );
            let info = inspect(&wire).expect("empty inspect");
            assert_eq!(info.total_raw_len, 0);
            assert_eq!(info.num_frames, 0);
        }
    }

    #[test]
    fn multi_frame_streaming_and_random_access_range() {
        let mut data = Vec::with_capacity(200_000);
        for i in 0..5_000u32 {
            data.extend_from_slice(format!("row={i:06} payload=repeated_text_block\n").as_bytes());
        }
        let opts = EncodeOptions {
            level: Level::Fast,
            chunk_size: MIN_CHUNK_SIZE, // 64 KiB -> 3+ independent frames
            checksum: true,
            seek_table: true,
        };

        let mut writer = FrameWriter::new(Vec::new(), opts).expect("writer");
        for part in data.chunks(13_337) {
            writer.write_all(part).expect("write");
        }
        let wire = writer.finish().expect("finish");

        let info = inspect(&wire).expect("inspect");
        assert!(info.num_frames >= 3);
        assert_eq!(info.total_raw_len, data.len() as u64);

        // Streaming read roundtrip.
        let mut reader = FrameReader::new(Cursor::new(&wire)).expect("reader");
        let mut streamed = Vec::new();
        reader.read_to_end(&mut streamed).expect("read_to_end");
        assert_eq!(streamed, data);

        // Random-access range spanning frame boundaries.
        for &(start, len) in &[
            (0usize, 0usize),
            (0, 128),
            (65_500, 128),
            (65_536, 70_000),
            (data.len() - 50, 50),
        ] {
            let slice = decompress_range(&wire, start as u64, len).expect("range");
            assert_eq!(slice, &data[start..start + len]);
        }

        // Out-of-bounds range must error.
        assert!(decompress_range(&wire, data.len() as u64, 1).is_err());
    }

    #[test]
    fn rejects_corruption_and_malformed_headers() {
        let data = b"integrity check payload ".repeat(1_000);
        let wire = compress_slice(&data, EncodeOptions::default()).expect("compress");

        // Bit flip inside frame payload must fail checksum verification.
        let mut flipped = wire.clone();
        flipped[HEADER_SIZE + 20] ^= 0x01;
        assert!(decompress_slice(&flipped).is_err());

        // Bad magic / version / unknown flags / non-zero reserved bytes.
        let mut bad_magic = wire.clone();
        bad_magic[0] = b'X';
        assert!(decompress_slice(&bad_magic).is_err());

        let mut bad_ver = wire.clone();
        bad_ver[4] = 99;
        assert!(decompress_slice(&bad_ver).is_err());

        let mut bad_flags = wire.clone();
        bad_flags[5] |= 0x80;
        assert!(decompress_slice(&bad_flags).is_err());

        let mut bad_res = wire.clone();
        bad_res[6] = 1;
        assert!(decompress_slice(&bad_res).is_err());

        // Trailing garbage after footer must fail.
        let mut trailing = wire;
        trailing.push(0xFF);
        assert!(decompress_slice(&trailing).is_err());
    }
}
