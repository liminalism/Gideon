//! Fetching the `TensorRT` runtime from NVIDIA at install time.
//!
//! NVIDIA publishes the runtime as a Python wheel on its public package index
//! (`pypi.nvidia.com`, no login). The wheel is about 2 GB because it carries an
//! engine builder for every GPU generation, while one PC needs the runtime
//! libraries and one builder. A wheel is a zip, and the index serves byte
//! ranges, so this reads the zip's central directory from the end of the file
//! and then streams only the members it needs, inflating them as they arrive.
//!
//! Nothing fetched is trusted: every member must match the size and SHA-256
//! that `gideon::TensorRtRuntimeLock` pinned when the installer was built
//! (`scripts/package_windows_tensorrt.ps1 -TensorRTRuntime download`). Only
//! then is it moved into place and added to the OCR pack's checksummed
//! manifest, which the broker verifies again before it loads anything.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;
use gideon::{TensorRtRuntimeFile, TensorRtRuntimeLock};
use sha2::{Digest, Sha256};

/// A file that can be read by byte range: the wheel over HTTP, or a local file
/// in tests.
pub trait RangeSource {
    /// Total length of the file in bytes.
    fn total_len(&self) -> Result<u64, String>;
    /// A reader over `len` bytes starting at `start`.
    fn open_range(&self, start: u64, len: u64) -> Result<Box<dyn Read + '_>, String>;
}

/// Progress of a fetch, for a progress bar.
#[derive(Debug, Clone)]
pub struct FetchProgress {
    /// The file being fetched.
    pub file: String,
    /// One-based attempt for this file.
    pub attempt: usize,
    /// Whether the current attempt has received body bytes.
    pub receiving: bool,
    /// Compressed bytes received so far, over all files.
    pub done_bytes: u64,
    /// Compressed bytes this fetch will receive in all.
    pub total_bytes: u64,
}

/// One zip member as the central directory describes it.
#[derive(Debug, Clone)]
struct ZipEntry {
    method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const ZIP64_LOCATOR_SIGNATURE: u32 = 0x0706_4b50;
const ZIP64_EOCD_SIGNATURE: u32 = 0x0606_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_SIGNATURE: u32 = 0x0403_4b50;
const ATTEMPTS: usize = 3;

fn u16_at(bytes: &[u8], at: usize) -> Result<u16, String> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "truncated zip structure".to_owned())
}

fn u32_at(bytes: &[u8], at: usize) -> Result<u32, String> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "truncated zip structure".to_owned())
}

fn u64_at(bytes: &[u8], at: usize) -> Result<u64, String> {
    bytes
        .get(at..at + 8)
        .map(|b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
        .ok_or_else(|| "truncated zip structure".to_owned())
}

fn read_range(source: &dyn RangeSource, start: u64, len: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    source
        .open_range(start, len)?
        .read_to_end(&mut bytes)
        .map_err(|error| format!("reading bytes {start}+{len}: {error}"))?;
    if bytes.len() as u64 != len {
        return Err(format!(
            "expected {len} bytes at {start}, received {}",
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// Reads the central directory: the end record from the file's tail, then the
/// directory it points at. ZIP64 is followed when a field overflows.
fn read_central_directory(
    source: &dyn RangeSource,
    total: u64,
) -> Result<HashMap<String, ZipEntry>, String> {
    // The end record is 22 bytes plus a comment of at most 64 KiB.
    let tail_len = total.min(22 + 65_535);
    let tail_start = total - tail_len;
    let tail = read_range(source, tail_start, tail_len)?;
    let eocd = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&at| u32_at(&tail, at).is_ok_and(|sig| sig == EOCD_SIGNATURE))
        .ok_or_else(|| "the file is not a zip (no end-of-central-directory record)".to_owned())?;
    let mut entries = u64::from(u16_at(&tail, eocd + 10)?);
    let mut cd_size = u64::from(u32_at(&tail, eocd + 12)?);
    let mut cd_offset = u64::from(u32_at(&tail, eocd + 16)?);
    if entries == 0xFFFF || cd_size == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        let locator = eocd
            .checked_sub(20)
            .filter(|&at| u32_at(&tail, at).is_ok_and(|sig| sig == ZIP64_LOCATOR_SIGNATURE))
            .ok_or_else(|| "ZIP64 archive without a ZIP64 locator".to_owned())?;
        let record_offset = u64_at(&tail, locator + 8)?;
        let record = read_range(source, record_offset, 56)?;
        if u32_at(&record, 0)? != ZIP64_EOCD_SIGNATURE {
            return Err("bad ZIP64 end-of-central-directory record".to_owned());
        }
        entries = u64_at(&record, 32)?;
        cd_size = u64_at(&record, 40)?;
        cd_offset = u64_at(&record, 48)?;
    }
    if cd_offset.checked_add(cd_size).is_none_or(|end| end > total) || cd_size > 16 << 20 {
        return Err("the zip's central directory lies outside the file".to_owned());
    }

    let directory = read_range(source, cd_offset, cd_size)?;
    let mut map = HashMap::new();
    let mut at = 0usize;
    for _ in 0..entries {
        if u32_at(&directory, at)? != CENTRAL_SIGNATURE {
            return Err("corrupt zip central directory".to_owned());
        }
        let method = u16_at(&directory, at + 10)?;
        let mut compressed_size = u64::from(u32_at(&directory, at + 20)?);
        let mut uncompressed_size = u64::from(u32_at(&directory, at + 24)?);
        let name_len = usize::from(u16_at(&directory, at + 28)?);
        let extra_len = usize::from(u16_at(&directory, at + 30)?);
        let comment_len = usize::from(u16_at(&directory, at + 32)?);
        let mut local_header_offset = u64::from(u32_at(&directory, at + 42)?);
        let name_start = at + 46;
        let name = directory
            .get(name_start..name_start + name_len)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .ok_or_else(|| "truncated zip entry name".to_owned())?;
        // A ZIP64 extra field holds, in this order, whichever of the three
        // 32-bit fields overflowed.
        let extra = directory
            .get(name_start + name_len..name_start + name_len + extra_len)
            .ok_or_else(|| "truncated zip extra field".to_owned())?;
        let mut x = 0usize;
        while x + 4 <= extra.len() {
            let tag = u16_at(extra, x)?;
            let len = usize::from(u16_at(extra, x + 2)?);
            if tag == 1 {
                let mut field = x + 4;
                for value in [
                    &mut uncompressed_size,
                    &mut compressed_size,
                    &mut local_header_offset,
                ] {
                    if *value == 0xFFFF_FFFF && field + 8 <= x + 4 + len {
                        *value = u64_at(extra, field)?;
                        field += 8;
                    }
                }
            }
            x += 4 + len;
        }
        map.insert(
            name,
            ZipEntry {
                method,
                compressed_size,
                uncompressed_size,
                local_header_offset,
            },
        );
        at = name_start + name_len + extra_len + comment_len;
    }
    Ok(map)
}

pub(crate) fn sha256_of_file(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = BufReader::new(File::open(path)?);
    loop {
        let bytes = file.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        hasher.update(bytes);
        let len = bytes.len();
        file.consume(len);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Whether `path` already holds exactly the pinned file (an earlier install
/// downloaded it), so it need not be fetched again.
fn already_present(path: &Path, file: &TensorRtRuntimeFile) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.len() == file.size)
        && sha256_of_file(path).is_ok_and(|hash| hash.eq_ignore_ascii_case(&file.sha256))
}

/// Counts bytes as they pass, so progress follows the wire, not the inflater.
struct Counting<'a, R> {
    inner: R,
    on_bytes: &'a mut dyn FnMut(u64),
}

impl<R: Read> Read for Counting<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        (self.on_bytes)(n as u64);
        Ok(n)
    }
}

/// Streams one member into `<target>.part`, checks size and SHA-256, then
/// moves it into place. A mismatch deletes the part file and is an error.
fn fetch_member(
    source: &dyn RangeSource,
    entry: &ZipEntry,
    file: &TensorRtRuntimeFile,
    target: &Path,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let header = read_range(source, entry.local_header_offset, 30)?;
    if u32_at(&header, 0)? != LOCAL_SIGNATURE {
        return Err(format!("{} has no local zip header", file.member));
    }
    let data_start = entry.local_header_offset
        + 30
        + u64::from(u16_at(&header, 26)?)
        + u64::from(u16_at(&header, 28)?);
    let raw = Counting {
        inner: source.open_range(data_start, entry.compressed_size)?,
        on_bytes,
    };
    let mut reader: Box<dyn Read> = match entry.method {
        0 => Box::new(raw),
        8 => Box::new(DeflateDecoder::new(raw)),
        other => {
            return Err(format!(
                "{} uses zip compression method {other}, which is not supported",
                file.member
            ));
        }
    };

    let part = target.with_extension("part");
    let result = (|| {
        let mut out = BufWriter::new(
            File::create(&part).map_err(|e| format!("creating {}: {e}", part.display()))?,
        );
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 1 << 20];
        let mut written = 0u64;
        loop {
            let n = reader
                .read(&mut buffer)
                .map_err(|e| format!("downloading {}: {e}", file.member))?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            out.write_all(&buffer[..n])
                .map_err(|e| format!("writing {}: {e}", part.display()))?;
            written += n as u64;
            if written > file.size {
                return Err(format!("{} is larger than pinned", file.member));
            }
        }
        out.flush()
            .map_err(|e| format!("writing {}: {e}", part.display()))?;
        drop(out);
        let actual = hex::encode(hasher.finalize());
        if written != file.size || !actual.eq_ignore_ascii_case(&file.sha256) {
            return Err(format!(
                "{} does not match the pinned file ({written} bytes, SHA-256 {actual}; expected {} bytes, {})",
                file.member, file.size, file.sha256
            ));
        }
        if target.exists() {
            fs::remove_file(target).map_err(|e| format!("replacing {}: {e}", target.display()))?;
        }
        fs::rename(&part, target)
            .map_err(|e| format!("moving {} into place: {e}", target.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Fetches `files` (chosen with `TensorRtRuntimeLock::files_for`) into the
/// install root and returns their paths. Files already present and matching
/// are kept. Each file is retried a few times; a file that never matches its
/// pin is an error and nothing unverified is left behind.
pub fn fetch_runtime(
    source: &dyn RangeSource,
    lock: &TensorRtRuntimeLock,
    files: &[&TensorRtRuntimeFile],
    install_root: &Path,
    on_progress: &mut dyn FnMut(&FetchProgress),
    on_log: &mut dyn FnMut(String),
) -> Result<Vec<PathBuf>, String> {
    let targets: Vec<PathBuf> = files.iter().map(|f| install_root.join(&f.path)).collect();
    let pending: Vec<usize> = (0..files.len())
        .filter(|&i| {
            let present = already_present(&targets[i], files[i]);
            if present {
                on_log(format!(
                    "{} is already downloaded and verified.",
                    files[i].path
                ));
            }
            !present
        })
        .collect();
    if pending.is_empty() {
        return Ok(targets);
    }

    let total = source.total_len()?;
    if total != lock.source.size {
        return Err(format!(
            "NVIDIA's TensorRT {} wheel is {total} bytes, not the {} this installer was built against; NVIDIA may have replaced it. A newer Gideon installer is needed.",
            lock.tensorrt_version, lock.source.size
        ));
    }
    let directory = read_central_directory(source, total)?;

    let total_bytes: u64 = pending.iter().map(|&i| files[i].compressed_size).sum();
    let mut done_bytes = 0u64;
    for &i in &pending {
        let file = files[i];
        let target = &targets[i];
        let entry = directory
            .get(&file.member)
            .ok_or_else(|| format!("NVIDIA's wheel has no {}", file.member))?;
        if entry.uncompressed_size != file.size {
            return Err(format!(
                "{} in NVIDIA's wheel is {} bytes, not the pinned {}",
                file.member, entry.uncompressed_size, file.size
            ));
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        on_log(format!(
            "Downloading {} ({} MB)...",
            file.path,
            entry.compressed_size.div_ceil(1024 * 1024)
        ));
        let mut last_error = String::new();
        let start_bytes = done_bytes;
        for attempt in 1..=ATTEMPTS {
            on_progress(&FetchProgress {
                file: file.path.clone(),
                attempt,
                receiving: false,
                done_bytes: start_bytes,
                total_bytes,
            });
            let mut received = 0u64;
            let mut on_bytes = |n: u64| {
                received += n;
                on_progress(&FetchProgress {
                    file: file.path.clone(),
                    attempt,
                    receiving: true,
                    done_bytes: start_bytes + received,
                    total_bytes,
                });
            };
            match fetch_member(source, entry, file, target, &mut on_bytes) {
                Ok(()) => {
                    last_error.clear();
                    break;
                }
                Err(error) => {
                    on_log(format!("Attempt {attempt} of {ATTEMPTS} failed: {error}"));
                    last_error = error;
                }
            }
        }
        if !last_error.is_empty() {
            return Err(last_error);
        }
        done_bytes = start_bytes + file.compressed_size;
        on_log(format!("{} verified.", file.path));
    }
    Ok(targets)
}

/// Adds the fetched files to the OCR pack's `manifest.json` (as checksummed
/// `runtime` artifacts, so the broker verifies them before every load) and to
/// the install's `package-manifest.json`, which lists what is installed.
pub fn record_fetched_files(
    install_root: &Path,
    lock: &TensorRtRuntimeLock,
    files: &[&TensorRtRuntimeFile],
) -> Result<(), String> {
    let pack_prefix = format!("{}/", lock.pack.trim_end_matches('/'));
    let pack_manifest_path = install_root.join(&lock.pack).join("manifest.json");
    let mut pack: serde_json::Value = read_json(&pack_manifest_path)?;
    let artifacts = pack
        .get_mut("artifacts")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| format!("{} has no artifacts list", pack_manifest_path.display()))?;
    for file in files {
        let Some(relative) = file.path.strip_prefix(&pack_prefix) else {
            continue;
        };
        artifacts.retain(|a| a.get("path").and_then(serde_json::Value::as_str) != Some(relative));
        artifacts.push(serde_json::json!({
            "role": "runtime",
            "path": relative,
            "sha256": file.sha256.to_ascii_lowercase(),
        }));
    }
    write_json(&pack_manifest_path, &pack)?;

    let package_path = install_root.join("package-manifest.json");
    let mut package: serde_json::Value = read_json(&package_path)?;
    let listed = package
        .get_mut("files")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| format!("{} has no files list", package_path.display()))?;
    let pack_manifest_relative = format!("{pack_prefix}manifest.json");
    let pack_manifest_entry = (
        pack_manifest_relative.clone(),
        fs::metadata(&pack_manifest_path)
            .map_err(|e| format!("reading {}: {e}", pack_manifest_path.display()))?
            .len(),
        sha256_of_file(&pack_manifest_path)
            .map_err(|e| format!("hashing {}: {e}", pack_manifest_path.display()))?,
    );
    let entries = files
        .iter()
        .map(|f| (f.path.clone(), f.size, f.sha256.to_ascii_lowercase()))
        .chain(std::iter::once(pack_manifest_entry));
    for (path, bytes, sha256) in entries {
        listed.retain(|e| e.get("path").and_then(serde_json::Value::as_str) != Some(&path));
        listed.push(serde_json::json!({ "path": path, "bytes": bytes, "sha256": sha256 }));
    }
    write_json(&package_path, &package)
}

fn read_json(path: &Path) -> Result<serde_json::Value, String> {
    let bytes = fs::read(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    // The packaging scripts write UTF-8 without a BOM, but tolerate one.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(bytes).map_err(|e| format!("parsing {}: {e}", path.display()))
}

fn write_json(path: &Path, value: &serde_json::Value) -> Result<(), String> {
    let mut json = serde_json::to_vec_pretty(value)
        .map_err(|e| format!("serializing {}: {e}", path.display()))?;
    json.extend_from_slice(b"\r\n");
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("replacing {}: {e}", path.display()))
}

#[cfg(windows)]
pub use http::HttpRangeSource;

#[cfg(windows)]
mod http {
    //! The wheel over HTTPS, through Windows' TLS stack and proxy settings.

    use std::io::Read;

    use super::RangeSource;

    /// A file on an HTTPS server that honours byte ranges.
    pub struct HttpRangeSource {
        agent: ureq::Agent,
        url: String,
    }

    impl HttpRangeSource {
        /// An HTTPS source using `SChannel` with the Windows certificate store
        /// (so an office's own root certificates are trusted, as in the
        /// browser) and the proxy from the environment or Windows' settings.
        pub fn new(url: &str) -> Self {
            Self {
                agent: crate::download_agent(),
                url: url.to_owned(),
            }
        }

        fn get_range(
            &self,
            start: u64,
            len: u64,
        ) -> Result<ureq::http::Response<ureq::Body>, String> {
            let end = start + len - 1;
            let response = self
                .agent
                .get(&self.url)
                .header("Range", &format!("bytes={start}-{end}"))
                .call()
                .map_err(|error| format!("downloading from {}: {error}", self.url))?;
            if response.status().as_u16() != 206 {
                return Err(format!(
                    "{} did not honour a byte-range request (HTTP {})",
                    self.url,
                    response.status()
                ));
            }
            Ok(response)
        }
    }

    impl RangeSource for HttpRangeSource {
        fn total_len(&self) -> Result<u64, String> {
            // "Content-Range: bytes 0-0/<total>" from a one-byte request; it
            // also proves the server serves ranges before anything is fetched.
            let response = self.get_range(0, 1)?;
            response
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.rsplit('/').next())
                .and_then(|total| total.trim().parse().ok())
                .ok_or_else(|| format!("{} sent no Content-Range total", self.url))
        }

        fn open_range(&self, start: u64, len: u64) -> Result<Box<dyn Read + '_>, String> {
            let response = self.get_range(start, len)?;
            Ok(Box::new(response.into_body().into_reader().take(len)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use gideon::TensorRtRuntimeSource;

    /// A file in memory, read by range like the wheel.
    struct Memory(Vec<u8>);

    impl RangeSource for Memory {
        fn total_len(&self) -> Result<u64, String> {
            Ok(self.0.len() as u64)
        }
        fn open_range(&self, start: u64, len: u64) -> Result<Box<dyn Read + '_>, String> {
            let start = usize::try_from(start).unwrap();
            let end = start + usize::try_from(len).unwrap();
            Ok(Box::new(&self.0[start..end]))
        }
    }

    /// A minimal zip of deflated members, as a wheel is built.
    #[allow(clippy::cast_possible_truncation)] // test data is far below 4 GiB
    fn zip_of(members: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in members {
            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
            encoder.write_all(data).unwrap();
            let compressed = encoder.finish().unwrap();
            let offset = out.len() as u32;
            let crc = 0u32; // not checked by the reader; SHA-256 is.
            let common = |buf: &mut Vec<u8>| {
                buf.extend_from_slice(&20u16.to_le_bytes()); // version needed
                buf.extend_from_slice(&0u16.to_le_bytes()); // flags
                buf.extend_from_slice(&8u16.to_le_bytes()); // deflate
                buf.extend_from_slice(&0u32.to_le_bytes()); // time, date
                buf.extend_from_slice(&crc.to_le_bytes());
                buf.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
                buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
                buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
                buf.extend_from_slice(&0u16.to_le_bytes()); // extra length
            };
            out.extend_from_slice(&LOCAL_SIGNATURE.to_le_bytes());
            common(&mut out);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&compressed);

            central.extend_from_slice(&CENTRAL_SIGNATURE.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            common(&mut central);
            central.extend_from_slice(&[0u8; 6]); // comment len, disk, internal attrs
            central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIGNATURE.to_le_bytes());
        out.extend_from_slice(&[0u8; 4]); // disk numbers
        let count = (members.len() as u16).to_le_bytes();
        out.extend_from_slice(&count);
        out.extend_from_slice(&count);
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // comment length
        out
    }

    fn sha256(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    #[allow(clippy::cast_possible_truncation)]
    fn pinned(member: &str, data: &[u8], architecture: Option<&str>) -> TensorRtRuntimeFile {
        TensorRtRuntimeFile {
            member: format!("tensorrt_libs/{member}"),
            path: format!("models/turbo-ocr/runtime/{member}"),
            size: data.len() as u64,
            compressed_size: data.len() as u64,
            sha256: sha256(data),
            architecture: architecture.map(str::to_owned),
        }
    }

    fn lock_for(wheel: &[u8], files: Vec<TensorRtRuntimeFile>) -> TensorRtRuntimeLock {
        TensorRtRuntimeLock {
            schema_version: 1,
            tensorrt_version: "11.5.0.63".to_owned(),
            cuda_major: 13,
            minimum_driver_major: 580,
            source: TensorRtRuntimeSource {
                url: "https://pypi.nvidia.com/x.whl".to_owned(),
                size: wheel.len() as u64,
                sha256: sha256(wheel),
            },
            pack: "models/turbo-ocr".to_owned(),
            license_url: "https://docs.nvidia.com/".to_owned(),
            files,
        }
    }

    fn install_root_with_manifests() -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("models").join("turbo-ocr");
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("manifest.json"),
            r#"{"id":"turbo-ocr","artifacts":[{"role":"worker","path":"bin/w.exe","sha256":"aa"}]}"#,
        )
        .unwrap();
        fs::write(
            root.path().join("package-manifest.json"),
            "\u{feff}{\"files\":[{\"path\":\"models/turbo-ocr/manifest.json\",\"bytes\":1,\"sha256\":\"bb\"}]}",
        )
        .unwrap();
        root
    }

    #[test]
    fn only_the_chosen_members_are_fetched_and_each_is_verified() {
        let runtime = b"nvinfer runtime bytes ".repeat(500);
        let sm89 = b"ada builder".repeat(300);
        let sm75 = b"turing builder".repeat(300);
        let wheel = zip_of(&[
            ("tensorrt_libs/nvinfer_11.dll", &runtime),
            ("tensorrt_libs/builder_sm75.dll", &sm75),
            ("tensorrt_libs/builder_sm89.dll", &sm89),
        ]);
        let lock = lock_for(
            &wheel,
            vec![
                pinned("nvinfer_11.dll", &runtime, None),
                pinned("builder_sm75.dll", &sm75, Some("sm75")),
                pinned("builder_sm89.dll", &sm89, Some("sm89")),
            ],
        );
        let root = install_root_with_manifests();
        let files = lock.files_for(&["8.9".to_owned()]).unwrap();
        let mut progress = Vec::new();
        fetch_runtime(
            &Memory(wheel),
            &lock,
            &files,
            root.path(),
            &mut |p| progress.push(p.done_bytes),
            &mut |_| {},
        )
        .unwrap();

        let runtime_dir = root.path().join("models/turbo-ocr/runtime");
        assert_eq!(
            fs::read(runtime_dir.join("nvinfer_11.dll")).unwrap(),
            runtime
        );
        assert_eq!(
            fs::read(runtime_dir.join("builder_sm89.dll")).unwrap(),
            sm89
        );
        assert!(!runtime_dir.join("builder_sm75.dll").exists());
        assert!(progress.windows(2).all(|w| w[0] <= w[1]));

        record_fetched_files(root.path(), &lock, &files).unwrap();
        let pack: serde_json::Value =
            read_json(&root.path().join("models/turbo-ocr/manifest.json")).unwrap();
        let paths: Vec<&str> = pack["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "bin/w.exe",
                "runtime/nvinfer_11.dll",
                "runtime/builder_sm89.dll"
            ]
        );
        let package: serde_json::Value =
            read_json(&root.path().join("package-manifest.json")).unwrap();
        let listed = package["files"].as_array().unwrap();
        assert_eq!(listed.len(), 3);
        let manifest_entry = listed
            .iter()
            .find(|e| e["path"] == "models/turbo-ocr/manifest.json")
            .unwrap();
        assert_eq!(
            manifest_entry["sha256"].as_str().unwrap(),
            sha256_of_file(&root.path().join("models/turbo-ocr/manifest.json")).unwrap()
        );
    }

    #[test]
    fn a_member_that_does_not_match_its_pin_is_never_installed() {
        let runtime = b"genuine".repeat(100);
        let tampered = b"tampered".repeat(100);
        let wheel = zip_of(&[("tensorrt_libs/nvinfer_11.dll", &tampered)]);
        let mut file = pinned("nvinfer_11.dll", &runtime, None);
        file.size = tampered.len() as u64; // same size, different bytes
        let lock = lock_for(&wheel, vec![file]);
        let root = install_root_with_manifests();
        let files = lock
            .files_for(&["8.9".to_owned()])
            .unwrap_or_else(|_| lock.files.iter().collect());
        let error = fetch_runtime(
            &Memory(wheel),
            &lock,
            &files,
            root.path(),
            &mut |_| {},
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("does not match"), "{error}");
        let runtime_dir = root.path().join("models/turbo-ocr/runtime");
        assert!(!runtime_dir.join("nvinfer_11.dll").exists());
        assert!(!runtime_dir.join("nvinfer_11.part").exists());
    }

    /// Against NVIDIA's real wheel over HTTPS: the smallest member Gideon uses.
    /// Needs the network, so it runs only on request:
    /// `cargo test -p gideon-installer --lib -- --ignored`.
    #[cfg(windows)]
    #[test]
    #[ignore = "downloads from pypi.nvidia.com"]
    fn the_real_wheel_serves_a_pinned_member_by_range() {
        const URL: &str = "https://pypi.nvidia.com/tensorrt-cu13-libs/tensorrt_cu13_libs-11.5.0.63-py3-none-win_amd64.whl";
        let file = TensorRtRuntimeFile {
            member: "tensorrt_libs/nvonnxparser_11.dll".to_owned(),
            path: "models/turbo-ocr/runtime/nvonnxparser_11.dll".to_owned(),
            size: 2_253_424,
            compressed_size: 929_548,
            sha256: "a7a835a7212a87d79ddd391921a59bc00332adbbec45d0d8cf2f788007823756".to_owned(),
            architecture: None,
        };
        let mut lock = lock_for(&[], vec![file]);
        lock.source.size = 1_958_038_086;
        let root = install_root_with_manifests();
        let files: Vec<&TensorRtRuntimeFile> = lock.files.iter().collect();
        let mut log = Vec::new();
        fetch_runtime(
            &HttpRangeSource::new(URL),
            &lock,
            &files,
            root.path(),
            &mut |_| {},
            &mut |line| log.push(line),
        )
        .unwrap_or_else(|error| panic!("{error}\n{}", log.join("\n")));
        assert!(
            root.path()
                .join("models/turbo-ocr/runtime/nvonnxparser_11.dll")
                .is_file()
        );
    }

    #[test]
    fn a_replaced_wheel_is_refused_before_anything_is_fetched() {
        let runtime = b"runtime".repeat(10);
        let wheel = zip_of(&[("tensorrt_libs/nvinfer_11.dll", &runtime)]);
        let mut lock = lock_for(&wheel, vec![pinned("nvinfer_11.dll", &runtime, None)]);
        lock.source.size += 1;
        let root = install_root_with_manifests();
        let files: Vec<&TensorRtRuntimeFile> = lock.files.iter().collect();
        let error = fetch_runtime(
            &Memory(wheel),
            &lock,
            &files,
            root.path(),
            &mut |_| {},
            &mut |_| {},
        )
        .unwrap_err();
        assert!(error.contains("replaced"), "{error}");
    }
}
