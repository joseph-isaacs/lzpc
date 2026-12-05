# `lzpc`

Seekable, streaming `.lzpc` compressed file format and CLI backed by [`lz`](https://github.com/joseph-isaacs/lz) and [`pivco`](https://github.com/spiraldb/pivco).

See [`SPEC.md`](SPEC.md) for the v1 container specification.

## CLI Quick Start

```sh
# Compress at default level (-8 = Balanced) with 64-bit checksums + seek table
lzpc input.bin

# Compress at Zstd-19-class Ultra (-11)
lzpc -11 input.bin -o input.lzpc

# Inspect header, frame count, and compression ratio in O(1)
lzpc --info input.lzpc

# Verify integrity & checksums without writing output
lzpc -t input.lzpc

# Decompress
lzpc -d input.lzpc -o input.restored
```
