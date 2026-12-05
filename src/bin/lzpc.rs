// SPDX-License-Identifier: Apache-2.0

//! `lzpc` command-line tool for compressing, decompressing, testing, and inspecting `.lzpc` files.

use std::env;
use std::fs;
use std::fs::File;
use std::io;
use std::io::BufReader;
use std::io::BufWriter;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;

use lzpc::DEFAULT_CHUNK_SIZE;
use lzpc::EncodeOptions;
use lzpc::FrameReader;
use lzpc::FrameWriter;
use lzpc::Level;
use lzpc::inspect;
use lzpc::level_from_number;
use lzpc::level_to_number;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Compress,
    Decompress,
    Test,
    Info,
}

#[allow(clippy::struct_excessive_bools)]
struct Cli {
    mode: Mode,
    level: Level,
    chunk_size: u32,
    checksum: bool,
    seek_table: bool,
    stdout: bool,
    force: bool,
    output: Option<PathBuf>,
    input: Option<PathBuf>,
}

fn print_help() {
    println!(
        "\
lzpc {} — Seekable, streaming .lzpc file compressor (backed by lz + PIVCO)

USAGE:
  lzpc [OPTIONS] [FILE]

MODES:
  (default)             Compress FILE (or stdin -> stdout)
  -d, --decompress      Decompress FILE (or stdin -> stdout)
  -t, --test            Verify integrity and checksums without writing output
  --info                Display .lzpc file header, frame count, and compression ratio

OPTIONS:
  -1 .. -11             Compression level (1=Warp .. 8=Balanced [default] .. 10=Optimal, 11=Ultra)
  -o, --output <PATH>   Write output to PATH
  -c, --stdout          Write output to stdout
  -f, --force           Overwrite existing output file
  --chunk-size <BYTES>  Independent frame size (65536..=67108864, default {DEFAULT_CHUNK_SIZE})
  --no-checksum         Disable per-frame 64-bit content checksums
  --no-seek-table       Disable trailing seek table footer
  -h, --help            Print help
  -V, --version         Print version",
        env!("CARGO_PKG_VERSION")
    );
}

fn parse_args() -> Result<Option<Cli>, String> {
    let mut cli = Cli {
        mode: Mode::Compress,
        level: Level::Balanced,
        chunk_size: DEFAULT_CHUNK_SIZE,
        checksum: true,
        seek_table: true,
        stdout: false,
        force: false,
        output: None,
        input: None,
    };

    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_help();
                return Ok(None);
            }
            "-V" | "--version" => {
                println!("lzpc {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "-d" | "--decompress" => cli.mode = Mode::Decompress,
            "-t" | "--test" => cli.mode = Mode::Test,
            "--info" => cli.mode = Mode::Info,
            "-c" | "--stdout" => cli.stdout = true,
            "-f" | "--force" => cli.force = true,
            "--no-checksum" => cli.checksum = false,
            "--no-seek-table" => cli.seek_table = false,
            "-o" | "--output" => {
                let p = args
                    .next()
                    .ok_or_else(|| "missing path after -o/--output".to_string())?;
                cli.output = Some(PathBuf::from(p));
            }
            "--chunk-size" => {
                let v = args
                    .next()
                    .ok_or_else(|| "missing value after --chunk-size".to_string())?;
                cli.chunk_size = v
                    .parse::<u32>()
                    .map_err(|_| format!("invalid --chunk-size value: {v}"))?;
            }
            s if s.starts_with('-')
                && s.len() >= 2
                && s[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                let n = s[1..]
                    .parse::<u8>()
                    .map_err(|_| format!("invalid level flag: {s}"))?;
                cli.level = level_from_number(n)
                    .ok_or_else(|| format!("compression level must be 1..=11, got {n}"))?;
            }
            "-" => cli.input = None,
            s if s.starts_with('-') => return Err(format!("unknown option: {s}")),
            path => {
                if cli.input.is_some() {
                    return Err(format!("unexpected extra input argument: {path}"));
                }
                cli.input = Some(PathBuf::from(path));
            }
        }
    }
    Ok(Some(cli))
}

fn default_output_path(input: &Path, mode: Mode) -> Result<PathBuf, String> {
    match mode {
        Mode::Compress => {
            let mut os = input.as_os_str().to_os_string();
            os.push(".lzpc");
            Ok(PathBuf::from(os))
        }
        Mode::Decompress => {
            let s = input.to_string_lossy();
            s.strip_suffix(".lzpc").map(PathBuf::from).ok_or_else(|| {
                format!(
                    "cannot infer output name for '{}' (does not end with .lzpc; pass -o)",
                    input.display()
                )
            })
        }
        Mode::Test | Mode::Info => Ok(PathBuf::new()),
    }
}

fn open_output(path: &Path, force: bool) -> Result<BufWriter<File>, String> {
    if !force && path.exists() {
        return Err(format!(
            "output '{}' already exists (pass -f/--force to overwrite)",
            path.display()
        ));
    }
    let f =
        File::create(path).map_err(|e| format!("failed to create '{}': {e}", path.display()))?;
    Ok(BufWriter::new(f))
}

fn run(cli: &Cli) -> Result<(), String> {
    match cli.mode {
        Mode::Info => {
            let data = if let Some(p) = &cli.input {
                fs::read(p).map_err(|e| format!("failed to read '{}': {e}", p.display()))?
            } else {
                let mut buf = Vec::new();
                io::stdin()
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("failed to read stdin: {e}"))?;
                buf
            };
            let info = inspect(&data).map_err(|e| e.to_string())?;
            let ratio = if info.total_wire_len > 0 {
                (info.total_raw_len as f64) / (info.total_wire_len as f64)
            } else {
                0.0
            };
            println!(
                "version={} frames={} chunk_size={} checksum={} seek_table={} raw={} wire={} ratio={ratio:.3}x",
                info.header.version,
                info.num_frames,
                info.header.chunk_size,
                info.header.has_checksum(),
                info.header.has_seek_table(),
                info.total_raw_len,
                info.total_wire_len,
            );
            Ok(())
        }
        Mode::Test => {
            let mut reader: Box<dyn Read> = match &cli.input {
                Some(p) => Box::new(BufReader::new(
                    File::open(p).map_err(|e| format!("failed to open '{}': {e}", p.display()))?,
                )),
                None => Box::new(BufReader::new(io::stdin())),
            };
            let mut dec = FrameReader::new(&mut reader).map_err(|e| e.to_string())?;
            let n = io::copy(&mut dec, &mut io::sink()).map_err(|e| e.to_string())?;
            eprintln!("OK ({n} bytes verified)");
            Ok(())
        }
        Mode::Compress => {
            let opts = EncodeOptions {
                level: cli.level,
                chunk_size: cli.chunk_size,
                checksum: cli.checksum,
                seek_table: cli.seek_table,
            };
            let mut reader: Box<dyn Read> = match &cli.input {
                Some(p) => Box::new(BufReader::new(
                    File::open(p).map_err(|e| format!("failed to open '{}': {e}", p.display()))?,
                )),
                None => Box::new(BufReader::new(io::stdin())),
            };
            let writer: Box<dyn Write> =
                if cli.stdout || (cli.input.is_none() && cli.output.is_none()) {
                    Box::new(BufWriter::new(io::stdout()))
                } else {
                    let out_path = if let Some(p) = &cli.output {
                        p.clone()
                    } else {
                        let inp = cli
                            .input
                            .as_deref()
                            .ok_or_else(|| "missing input path".to_string())?;
                        default_output_path(inp, Mode::Compress)?
                    };
                    Box::new(open_output(&out_path, cli.force)?)
                };
            let mut fw = FrameWriter::new(writer, opts).map_err(|e| e.to_string())?;
            let raw_bytes = io::copy(&mut reader, &mut fw).map_err(|e| e.to_string())?;
            let _ = fw.finish().map_err(|e| e.to_string())?;
            if !cli.stdout && cli.input.is_some() {
                eprintln!(
                    "Compressed {raw_bytes} bytes at level {}",
                    level_to_number(cli.level)
                );
            }
            Ok(())
        }
        Mode::Decompress => {
            let mut reader: Box<dyn Read> = match &cli.input {
                Some(p) => Box::new(BufReader::new(
                    File::open(p).map_err(|e| format!("failed to open '{}': {e}", p.display()))?,
                )),
                None => Box::new(BufReader::new(io::stdin())),
            };
            let mut writer: Box<dyn Write> =
                if cli.stdout || (cli.input.is_none() && cli.output.is_none()) {
                    Box::new(BufWriter::new(io::stdout()))
                } else {
                    let out_path = if let Some(p) = &cli.output {
                        p.clone()
                    } else {
                        let inp = cli
                            .input
                            .as_deref()
                            .ok_or_else(|| "missing input path".to_string())?;
                        default_output_path(inp, Mode::Decompress)?
                    };
                    Box::new(open_output(&out_path, cli.force)?)
                };
            let mut fr = FrameReader::new(&mut reader).map_err(|e| e.to_string())?;
            let _ = io::copy(&mut fr, &mut writer).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match parse_args() {
        Ok(None) => ExitCode::SUCCESS,
        Ok(Some(cli)) => match run(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("lzpc: {msg}");
                ExitCode::FAILURE
            }
        },
        Err(msg) => {
            eprintln!("lzpc: {msg}");
            ExitCode::FAILURE
        }
    }
}
