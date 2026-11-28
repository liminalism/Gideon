//! Fetching the pinned `parakeet-tdt-0.6b-v3` speech weights at install time.
//!
//! Each model file (`encoder.int8.onnx`, `decoder.int8.onnx`, `joiner.int8.onnx`)
//! is streamed directly over HTTPS into `<target>.part`, checked against the
//! exact byte length and SHA-256 pinned in `gideon::SpeechRuntimeLock`, moved
//! into place atomically, and recorded in `models/parakeet-tdt-0.6b-v3/manifest.json`
//! and `package-manifest.json` so the broker verifies them again before loading.

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use gideon::{SpeechRuntimeFile, SpeechRuntimeLock};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::tensorrt_fetch::FetchProgress;

const ATTEMPTS: usize = 3;

/// Direct URL reader: HTTPS in production, in-memory map in tests.
pub trait FileSource {
    /// Opens a stream reading the full body at `url`.
    fn open_url(&self, url: &str) -> Result<Box<dyn Read>, String>;
}

fn sha256_of_file(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut file = File::open(path)?;
    io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn already_present(path: &Path, file: &SpeechRuntimeFile) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.len() == file.size)
        && sha256_of_file(path).is_ok_and(|hash| hash.eq_ignore_ascii_case(&file.sha256))
}

fn fetch_one(
    source: &dyn FileSource,
    file: &SpeechRuntimeFile,
    target: &Path,
    on_bytes: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let mut reader = source.open_url(&file.url)?;
    let part = target.with_extension("part");
    let result = (|| {
        let mut out = BufWriter::new(
            File::create(&part).map_err(|e| format!("creating {}: {e}", part.display()))?,
        );
        let mut hasher = Sha256::new();
        let mut buffer = vec![0_u8; 1 << 20];
        let mut written = 0_u64;
        loop {
            let n = reader
                .read(&mut buffer)
                .map_err(|e| format!("downloading {}: {e}", file.path))?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
            out.write_all(&buffer[..n])
                .map_err(|e| format!("writing {}: {e}", part.display()))?;
            written += n as u64;
            on_bytes(n as u64);
            if written > file.size {
                return Err(format!(
                    "{} is larger than pinned ({} bytes)",
                    file.path, file.size
                ));
            }
        }
        out.flush()
            .map_err(|e| format!("writing {}: {e}", part.display()))?;
        drop(out);
        let actual = format!("{:x}", hasher.finalize());
        if written != file.size || !actual.eq_ignore_ascii_case(&file.sha256) {
            return Err(format!(
                "{} does not match the pinned file ({written} bytes, SHA-256 {actual}; expected {} bytes, {})",
                file.path, file.size, file.sha256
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

/// Fetches every file pinned in `lock` into `install_root`, verifying size and
/// SHA-256 before moving each file into place. Already-verified files are kept.
pub fn fetch_speech_weights(
    source: &dyn FileSource,
    lock: &SpeechRuntimeLock,
    install_root: &Path,
    on_progress: &mut dyn FnMut(&FetchProgress),
    on_log: &mut dyn FnMut(String),
) -> Result<Vec<PathBuf>, String> {
    lock.validate()?;
    let targets: Vec<PathBuf> = lock
        .files
        .iter()
        .map(|file| install_root.join(&file.path))
        .collect();
    let pending: Vec<usize> = (0..lock.files.len())
        .filter(|&i| {
            let present = already_present(&targets[i], &lock.files[i]);
            if present {
                on_log(format!(
                    "{} is already downloaded and verified.",
                    lock.files[i].path
                ));
            }
            !present
        })
        .collect();
    if pending.is_empty() {
        return Ok(targets);
    }

    let total_bytes: u64 = pending.iter().map(|&i| lock.files[i].size).sum();
    let mut done_bytes = 0_u64;
    for &i in &pending {
        let file = &lock.files[i];
        let target = &targets[i];
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("creating {}: {e}", parent.display()))?;
        }
        on_log(format!(
            "Downloading {} ({} MB)...",
            file.path,
            (file.size / (1024 * 1024)).max(1)
        ));
        let mut last_error = String::new();
        let mut succeeded = false;
        for attempt in 1..=ATTEMPTS {
            let base = done_bytes;
            on_progress(&FetchProgress {
                file: file.path.clone(),
                attempt,
                receiving: false,
                done_bytes: base,
                total_bytes,
            });
            let mut received = 0_u64;
            let outcome = fetch_one(source, file, target, &mut |n| {
                received += n;
                on_progress(&FetchProgress {
                    file: file.path.clone(),
                    attempt,
                    receiving: true,
                    done_bytes: base + received,
                    total_bytes,
                });
            });
            match outcome {
                Ok(()) => {
                    done_bytes = base + file.size;
                    succeeded = true;
                    break;
                }
                Err(error) => {
                    last_error = error;
                    if attempt < ATTEMPTS {
                        on_log(format!(
                            "Retry {attempt}/{ATTEMPTS} for {} ({last_error})",
                            file.path
                        ));
                    }
                }
            }
        }
        if !succeeded {
            return Err(last_error);
        }
    }
    Ok(targets)
}

/// Adds the fetched speech model files to the pack's checksummed `manifest.json`
/// and updates `package-manifest.json` so verification and uninstall stay exact.
pub fn record_fetched_speech_files(
    install_root: &Path,
    lock: &SpeechRuntimeLock,
) -> Result<(), String> {
    let pack_prefix = format!("{}/", lock.pack.trim_end_matches('/'));
    let pack_manifest_path = install_root.join(&lock.pack).join("manifest.json");
    let mut pack_manifest = read_json(&pack_manifest_path)?;
    let artifacts = pack_manifest
        .get_mut("artifacts")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| format!("{} has no artifacts array", pack_manifest_path.display()))?;
    for file in &lock.files {
        let relative = file
            .path
            .strip_prefix(&pack_prefix)
            .ok_or_else(|| format!("locked speech path {} is outside {}", file.path, lock.pack))?;
        let entry = json!({
            "role": file.role,
            "path": relative,
            "sha256": file.sha256,
        });
        if let Some(existing) = artifacts
            .iter_mut()
            .find(|item| item.get("path").and_then(Value::as_str) == Some(relative))
        {
            *existing = entry;
        } else {
            artifacts.push(entry);
        }
    }
    artifacts.sort_by(|left, right| {
        left.get("path")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .cmp(
                right
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
            )
    });
    write_json_atomic(&pack_manifest_path, &pack_manifest)?;

    let package_manifest_path = install_root.join("package-manifest.json");
    if package_manifest_path.is_file() {
        let mut package_manifest = read_json(&package_manifest_path)?;
        if let Some(files) = package_manifest
            .get_mut("files")
            .and_then(Value::as_array_mut)
        {
            let manifest_rel = format!("{pack_prefix}manifest.json");
            let manifest_bytes = fs::metadata(&pack_manifest_path)
                .map_err(|e| format!("stating {}: {e}", pack_manifest_path.display()))?
                .len();
            let manifest_hash = sha256_of_file(&pack_manifest_path)
                .map_err(|e| format!("hashing {}: {e}", pack_manifest_path.display()))?;
            upsert_package_file(files, &manifest_rel, manifest_bytes, &manifest_hash);
            for file in &lock.files {
                upsert_package_file(files, &file.path, file.size, &file.sha256);
            }
            files.sort_by(|left, right| {
                left.get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .cmp(
                        right
                            .get("path")
                            .and_then(Value::as_str)
                            .unwrap_or_default(),
                    )
            });
        }
        write_json_atomic(&package_manifest_path, &package_manifest)?;
    }
    Ok(())
}

fn upsert_package_file(files: &mut Vec<Value>, path: &str, bytes: u64, sha256: &str) {
    let entry = json!({
        "path": path,
        "bytes": bytes,
        "sha256": sha256,
    });
    if let Some(existing) = files
        .iter_mut()
        .find(|item| item.get("path").and_then(Value::as_str) == Some(path))
    {
        *existing = entry;
    } else {
        files.push(entry);
    }
}

fn read_json(path: &Path) -> Result<Value, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    serde_json::from_str(trimmed).map_err(|e| format!("parsing {}: {e}", path.display()))
}

fn write_json_atomic(path: &Path, value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(value)
        .map_err(|e| format!("serializing {}: {e}", path.display()))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes).map_err(|e| format!("writing {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("replacing {}: {e}", path.display()))
}

#[cfg(windows)]
pub use windows_http::HttpFileSource;

#[cfg(windows)]
mod windows_http {
    use std::io::Read;

    use super::FileSource;

    /// Downloads pinned files over HTTPS using Windows' own TLS and proxy settings.
    pub struct HttpFileSource {
        agent: ureq::Agent,
    }

    impl HttpFileSource {
        /// Creates a new HTTPS downloader.
        pub fn new() -> Self {
            Self {
                agent: crate::download_agent(),
            }
        }
    }

    impl Default for HttpFileSource {
        fn default() -> Self {
            Self::new()
        }
    }

    impl FileSource for HttpFileSource {
        fn open_url(&self, url: &str) -> Result<Box<dyn Read>, String> {
            let response = self
                .agent
                .get(url)
                .call()
                .map_err(|error| format!("downloading {url}: {error}"))?;
            if !response.status().is_success() {
                return Err(format!(
                    "{url} returned HTTP {}",
                    response.status().as_u16()
                ));
            }
            Ok(Box::new(response.into_body().into_reader()))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Cursor;

    use super::*;

    struct MapSource(HashMap<String, Vec<u8>>);

    impl FileSource for MapSource {
        fn open_url(&self, url: &str) -> Result<Box<dyn Read>, String> {
            self.0
                .get(url)
                .cloned()
                .map(|bytes| Box::new(Cursor::new(bytes)) as Box<dyn Read>)
                .ok_or_else(|| format!("missing test URL {url}"))
        }
    }

    fn sha256(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    fn make_lock(enc: &[u8], dec: &[u8]) -> SpeechRuntimeLock {
        SpeechRuntimeLock {
            schema_version: 1,
            model_id: "parakeet-tdt-0.6b-v3".to_owned(),
            revision: "rev-test".to_owned(),
            pack: "models/parakeet-tdt-0.6b-v3".to_owned(),
            license: "CC-BY-4.0".to_owned(),
            license_url: "https://creativecommons.org/licenses/by/4.0/".to_owned(),
            files: vec![
                SpeechRuntimeFile {
                    role: "encoder".to_owned(),
                    url: "https://example.invalid/encoder.int8.onnx".to_owned(),
                    path: "models/parakeet-tdt-0.6b-v3/models/encoder.int8.onnx".to_owned(),
                    size: enc.len() as u64,
                    sha256: sha256(enc),
                },
                SpeechRuntimeFile {
                    role: "decoder".to_owned(),
                    url: "https://example.invalid/decoder.int8.onnx".to_owned(),
                    path: "models/parakeet-tdt-0.6b-v3/models/decoder.int8.onnx".to_owned(),
                    size: dec.len() as u64,
                    sha256: sha256(dec),
                },
            ],
        }
    }

    #[test]
    fn speech_weights_are_verified_and_recorded_in_manifests() {
        let enc = b"encoder weights".repeat(400);
        let dec = b"decoder weights".repeat(200);
        let lock = make_lock(&enc, &dec);
        let source = MapSource(HashMap::from([
            (lock.files[0].url.clone(), enc.clone()),
            (lock.files[1].url.clone(), dec.clone()),
        ]));

        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("models/parakeet-tdt-0.6b-v3");
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("manifest.json"),
            r#"{"id":"parakeet-tdt-0.6b-v3","artifacts":[{"role":"worker","path":"bin/w.exe","sha256":"aa"}]}"#,
        )
        .unwrap();
        fs::write(
            root.path().join("package-manifest.json"),
            r#"{"files":[{"path":"models/parakeet-tdt-0.6b-v3/manifest.json","bytes":1,"sha256":"bb"}]}"#,
        )
        .unwrap();

        let mut progress = Vec::new();
        fetch_speech_weights(
            &source,
            &lock,
            root.path(),
            &mut |p| progress.push(p.done_bytes),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            fs::read(root.path().join(&lock.files[0].path)).unwrap(),
            enc
        );
        assert_eq!(
            fs::read(root.path().join(&lock.files[1].path)).unwrap(),
            dec
        );
        assert!(progress.windows(2).all(|w| w[0] <= w[1]));

        record_fetched_speech_files(root.path(), &lock).unwrap();
        let manifest = read_json(&pack.join("manifest.json")).unwrap();
        let paths: Vec<&str> = manifest["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "bin/w.exe",
                "models/decoder.int8.onnx",
                "models/encoder.int8.onnx"
            ]
        );
    }

    #[test]
    fn tampered_speech_file_is_rejected_without_leaving_partial_output() {
        let genuine = b"genuine".repeat(100);
        let tampered = b"tampere".repeat(100);
        let lock = make_lock(&genuine, b"dec");
        let source = MapSource(HashMap::from([
            (lock.files[0].url.clone(), tampered),
            (lock.files[1].url.clone(), b"dec".to_vec()),
        ]));
        let root = tempfile::tempdir().unwrap();
        let mut attempts = Vec::new();
        let err = fetch_speech_weights(
            &source,
            &lock,
            root.path(),
            &mut |progress| {
                if !progress.receiving {
                    attempts.push((progress.attempt, progress.done_bytes));
                }
            },
            &mut |_| {},
        )
        .unwrap_err();
        assert!(err.contains("does not match"));
        assert_eq!(attempts, [(1, 0), (2, 0), (3, 0)]);
        assert!(!root.path().join(&lock.files[0].path).exists());
        assert!(
            !root
                .path()
                .join(&lock.files[0].path)
                .with_extension("part")
                .exists()
        );
    }

    #[test]
    fn visual_finder_lock_is_verified_and_recorded_in_manifests() {
        let vision = b"vision graph bytes".repeat(250);
        let text = b"text graph bytes".repeat(300);
        let tok = b"{\"version\":\"1.0\"}".to_vec();
        let lock = gideon::VisualRuntimeLock {
            schema_version: 1,
            model_id: "siglip2-base-patch16-384".to_owned(),
            revision: "rev-siglip2".to_owned(),
            pack: "models/siglip2-base-patch16-384".to_owned(),
            license: "Apache-2.0".to_owned(),
            license_url: "https://www.apache.org/licenses/LICENSE-2.0".to_owned(),
            files: vec![
                SpeechRuntimeFile {
                    role: "vision_encoder".to_owned(),
                    url: "https://example.invalid/vision_model_int8.onnx".to_owned(),
                    path: "models/siglip2-base-patch16-384/model/vision_model_int8.onnx".to_owned(),
                    size: vision.len() as u64,
                    sha256: sha256(&vision),
                },
                SpeechRuntimeFile {
                    role: "text_encoder".to_owned(),
                    url: "https://example.invalid/text_model_int8.onnx".to_owned(),
                    path: "models/siglip2-base-patch16-384/model/text_model_int8.onnx".to_owned(),
                    size: text.len() as u64,
                    sha256: sha256(&text),
                },
                SpeechRuntimeFile {
                    role: "tokenizer".to_owned(),
                    url: "https://example.invalid/tokenizer.json".to_owned(),
                    path: "models/siglip2-base-patch16-384/model/tokenizer.json".to_owned(),
                    size: tok.len() as u64,
                    sha256: sha256(&tok),
                },
            ],
        };
        let source = MapSource(HashMap::from([
            (lock.files[0].url.clone(), vision.clone()),
            (lock.files[1].url.clone(), text.clone()),
            (lock.files[2].url.clone(), tok.clone()),
        ]));

        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("models/siglip2-base-patch16-384");
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("manifest.json"),
            r#"{"id":"siglip2-base-patch16-384","artifacts":[{"role":"worker","path":"bin/evidence-trt-embed-worker.exe","sha256":"aa"}]}"#,
        )
        .unwrap();
        fs::write(
            root.path().join("package-manifest.json"),
            r#"{"files":[{"path":"models/siglip2-base-patch16-384/manifest.json","bytes":1,"sha256":"bb"}]}"#,
        )
        .unwrap();

        fetch_speech_weights(&source, &lock, root.path(), &mut |_| {}, &mut |_| {}).unwrap();
        record_fetched_speech_files(root.path(), &lock).unwrap();
        let manifest = read_json(&pack.join("manifest.json")).unwrap();
        let paths: Vec<&str> = manifest["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "bin/evidence-trt-embed-worker.exe",
                "model/text_model_int8.onnx",
                "model/tokenizer.json",
                "model/vision_model_int8.onnx"
            ]
        );
    }

    #[test]
    fn diarization_lock_is_verified_and_recorded_in_manifests() {
        let seg = b"pyannote segmentation".repeat(200);
        let emb = b"wespeaker embedding".repeat(300);
        let lock = gideon::DiarizationRuntimeLock {
            schema_version: 1,
            model_id: "speaker-turns".to_owned(),
            revision: "rev-diarize".to_owned(),
            pack: "models/speaker-turns".to_owned(),
            license: "MIT / Apache-2.0 / CC-BY-4.0".to_owned(),
            license_url: "https://creativecommons.org/licenses/by/4.0/".to_owned(),
            files: vec![
                SpeechRuntimeFile {
                    role: "segmentation".to_owned(),
                    url: "https://example.invalid/segmentation.onnx".to_owned(),
                    path: "models/speaker-turns/models/segmentation.onnx".to_owned(),
                    size: seg.len() as u64,
                    sha256: sha256(&seg),
                },
                SpeechRuntimeFile {
                    role: "embedding".to_owned(),
                    url: "https://example.invalid/embedding.onnx".to_owned(),
                    path: "models/speaker-turns/models/embedding.onnx".to_owned(),
                    size: emb.len() as u64,
                    sha256: sha256(&emb),
                },
            ],
        };
        let source = MapSource(HashMap::from([
            (lock.files[0].url.clone(), seg.clone()),
            (lock.files[1].url.clone(), emb.clone()),
        ]));

        let root = tempfile::tempdir().unwrap();
        let pack = root.path().join("models/speaker-turns");
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("manifest.json"),
            r#"{"id":"speaker-turns","artifacts":[{"role":"worker","path":"bin/evidence-trt-diarize-worker.exe","sha256":"aa"}]}"#,
        )
        .unwrap();
        fs::write(
            root.path().join("package-manifest.json"),
            r#"{"files":[{"path":"models/speaker-turns/manifest.json","bytes":1,"sha256":"bb"}]}"#,
        )
        .unwrap();

        fetch_speech_weights(&source, &lock, root.path(), &mut |_| {}, &mut |_| {}).unwrap();
        record_fetched_speech_files(root.path(), &lock).unwrap();
        let manifest = read_json(&pack.join("manifest.json")).unwrap();
        let paths: Vec<&str> = manifest["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["path"].as_str().unwrap())
            .collect();
        assert_eq!(
            paths,
            [
                "bin/evidence-trt-diarize-worker.exe",
                "models/embedding.onnx",
                "models/segmentation.onnx"
            ]
        );
    }
}
