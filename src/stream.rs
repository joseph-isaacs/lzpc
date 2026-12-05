// SPDX-License-Identifier: Apache-2.0

//! Streaming [`std::io::Write`] and [`std::io::Read`] adapters for `.lzpc` files.

use std::io;
use std::io::Read;
use std::io::Write;

use lz::LzPivcoDecoder;
use lz::LzPivcoEncoder;

use crate::error::Error;
use crate::error::Result;
use crate::format::EncodeOptions;
use crate::format::FORMAT_VERSION;
use crate::format::FileHeader;
use crate::format::HEADER_SIZE;
use crate::format::MAX_CHUNK_SIZE;
use crate::format::SeekEntry;
use crate::format::SeekTable;

/// Streaming `.lzpc` encoder implementing [`std::io::Write`].
///
/// Call [`FrameWriter::finish`] when done writing to flush the final frame,
/// write the end-of-frames sentinel, and emit the optional seek table footer.
pub struct FrameWriter<W: Write> {
    inner: W,
    opts: EncodeOptions,
    header_written: bool,
    finished: bool,
    pending: Vec<u8>,
    frame_wire: Vec<u8>,
    enc: LzPivcoEncoder,
    entries: Vec<SeekEntry>,
    total_raw_len: u64,
}

impl<W: Write> FrameWriter<W> {
    /// Creates a new streaming `.lzpc` writer with the given options.
    pub fn new(inner: W, opts: EncodeOptions) -> Result<Self> {
        opts.validate()?;
        Ok(Self {
            inner,
            opts,
            header_written: false,
            finished: false,
            pending: Vec::with_capacity(opts.chunk_size as usize),
            frame_wire: Vec::new(),
            enc: LzPivcoEncoder::new(),
            entries: Vec::new(),
            total_raw_len: 0,
        })
    }

    fn ensure_header(&mut self) -> io::Result<()> {
        if !self.header_written {
            let hdr = FileHeader {
                version: FORMAT_VERSION,
                flags: self.opts.flags(),
                chunk_size: self.opts.chunk_size,
            };
            self.inner.write_all(&hdr.to_bytes())?;
            self.header_written = true;
        }
        Ok(())
    }

    fn flush_chunk(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.ensure_header()?;
        let res = if self.opts.checksum {
            lz::compress_bytes_with_checksum(
                &self.pending,
                self.opts.level,
                &mut self.enc,
                &mut self.frame_wire,
            )
        } else {
            lz::compress_bytes_with(
                &self.pending,
                self.opts.level,
                &mut self.enc,
                &mut self.frame_wire,
            )
        };
        res.map_err(|e| io::Error::other(e.to_string()))?;

        let wire_len = u32::try_from(self.frame_wire.len())
            .map_err(|_| io::Error::other("compressed frame exceeds 4 GiB"))?;
        let raw_len = u32::try_from(self.pending.len())
            .map_err(|_| io::Error::other("uncompressed frame exceeds 4 GiB"))?;

        self.inner.write_all(&wire_len.to_le_bytes())?;
        self.inner.write_all(&self.frame_wire)?;
        self.entries.push(SeekEntry { wire_len, raw_len });
        self.total_raw_len += u64::from(raw_len);
        self.pending.clear();
        Ok(())
    }

    /// Flushes all buffered data, writes the end-of-frames sentinel and optional
    /// seek table footer, and returns the underlying writer.
    pub fn finish(mut self) -> Result<W> {
        if !self.finished {
            self.ensure_header()?;
            self.flush_chunk()?;
            self.inner.write_all(&0u32.to_le_bytes())?;
            if self.opts.seek_table {
                let table = SeekTable {
                    entries: core::mem::take(&mut self.entries),
                    total_raw_len: self.total_raw_len,
                };
                let mut footer = Vec::new();
                table.write_into(&mut footer)?;
                self.inner.write_all(&footer)?;
            }
            self.inner.flush()?;
            self.finished = true;
        }
        Ok(self.inner)
    }
}

impl<W: Write> Write for FrameWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.finished {
            return Err(io::Error::other("cannot write to finished FrameWriter"));
        }
        let chunk_size = self.opts.chunk_size as usize;
        let mut consumed = 0usize;
        while consumed < buf.len() {
            let space = chunk_size - self.pending.len();
            let take = space.min(buf.len() - consumed);
            self.pending
                .extend_from_slice(&buf[consumed..consumed + take]);
            consumed += take;
            if self.pending.len() == chunk_size {
                self.flush_chunk()?;
            }
        }
        Ok(consumed)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Streaming `.lzpc` decoder implementing [`std::io::Read`].
pub struct FrameReader<R: Read> {
    inner: R,
    header: FileHeader,
    dec: LzPivcoDecoder,
    wire_buf: Vec<u8>,
    raw_buf: Vec<u8>,
    raw_pos: usize,
    eof: bool,
}

impl<R: Read> FrameReader<R> {
    /// Reads and validates the 16-byte `.lzpc` header and constructs a streaming reader.
    pub fn new(mut inner: R) -> Result<Self> {
        let mut hdr_bytes = [0u8; HEADER_SIZE];
        inner.read_exact(&mut hdr_bytes)?;
        let header = FileHeader::parse(&hdr_bytes)?;
        Ok(Self {
            inner,
            header,
            dec: LzPivcoDecoder::new(),
            wire_buf: Vec::new(),
            raw_buf: Vec::new(),
            raw_pos: 0,
            eof: false,
        })
    }

    /// Returns the parsed `.lzpc` file header.
    #[must_use]
    pub const fn header(&self) -> FileHeader {
        self.header
    }

    fn load_next_frame(&mut self) -> io::Result<bool> {
        if self.eof {
            return Ok(false);
        }
        let mut len_bytes = [0u8; 4];
        self.inner.read_exact(&mut len_bytes)?;
        let wire_len = u32::from_le_bytes(len_bytes) as usize;
        if wire_len == 0 {
            self.eof = true;
            return Ok(false);
        }
        self.wire_buf.resize(wire_len, 0);
        self.inner.read_exact(&mut self.wire_buf)?;

        let raw_len = lz::decompressed_len(&self.wire_buf)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if raw_len > MAX_CHUNK_SIZE as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                Error::format("frame decompressed length exceeds maximum").to_string(),
            ));
        }
        self.raw_buf.resize(raw_len, 0);
        let written = lz::decompress_bytes_into(&self.wire_buf, &mut self.dec, &mut self.raw_buf)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if written != raw_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "frame decompressed length mismatch",
            ));
        }
        self.raw_pos = 0;
        Ok(true)
    }
}

impl<R: Read> Read for FrameReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.raw_pos >= self.raw_buf.len() {
            if !self.load_next_frame()? {
                return Ok(0);
            }
        }
        let avail = self.raw_buf.len() - self.raw_pos;
        let n = avail.min(buf.len());
        buf[..n].copy_from_slice(&self.raw_buf[self.raw_pos..self.raw_pos + n]);
        self.raw_pos += n;
        Ok(n)
    }
}
