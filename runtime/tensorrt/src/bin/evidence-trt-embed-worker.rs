//! Evidence protocol worker for native `siglip2-base-patch16-384` visual & text embeddings.
//!
//! Serves `Operation::EmbedImage` and `Operation::EmbedText` on CPU (and any
//! future ONNX Runtime execution provider) by dynamically loading the pack-local
//! `onnxruntime.dll` through the safe-Rust `ort` crate (`load-dynamic`).
//!
//! Vision (`vision_model_int8.onnx`, ~96 MB) and text (`text_model_int8.onnx`,
//! ~283 MB + `tokenizer.json`) sessions are initialized lazily on first use so
//! overnight keyframe indexing only holds the vision graph in RAM, while
//! interactive desktop queries load the text graph on demand.

use std::io::{BufRead, BufReader, BufWriter};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use evidence_trt::frame::{read_frame, write_frame};
use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    ModelManifest, Operation, Request, RequestEnvelope, Response, ResponseEnvelope, ResultBody,
    RuntimeKind,
};
use image::imageops::FilterType;
use ort::environment::Environment;
use ort::session::Session;
use ort::session::builder::GraphOptimizationLevel;
use ort::value::Tensor;
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;

/// Installed pack identifier frontends prefer for visual finder embeddings.
pub const DEFAULT_EMBED_MODEL_ID: &str = "siglip2-base-patch16-384";
/// Conservative resident-memory estimate (1.5 GiB) used for CPU RAM admission.
const DEFAULT_RESIDENT_BYTES: u64 = 1_536 * 1024 * 1024;
/// Input image resolution for `siglip2-base-patch16-384`.
const SIGLIP_IMAGE_SIZE: u32 = 384;
/// Fixed text sequence length used during SigLIP 2 training (`max_length = 64`).
const SIGLIP_TEXT_MAX_LEN: usize = 64;
/// Default Gemma `<pad>` token id when not overridden by the tokenizer vocabulary.
const DEFAULT_PAD_TOKEN_ID: i64 = 0;
/// Default Gemma `<eos>` token id when not overridden by the tokenizer vocabulary.
const DEFAULT_EOS_TOKEN_ID: i64 = 1;

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: WorkerCommand,
}

#[derive(Debug, Subcommand)]
enum WorkerCommand {
    /// Serve `EmbedImage` and `EmbedText` over the Evidence framed stdio protocol.
    Serve {
        /// Vision encoder ONNX graph (`vision_model_int8.onnx`), relative to pack root.
        #[arg(long)]
        vision: PathBuf,
        /// Text encoder ONNX graph (`text_model_int8.onnx`), relative to pack root.
        #[arg(long)]
        text: PathBuf,
        /// Hugging Face tokenizer JSON (`tokenizer.json`), relative to pack root.
        #[arg(long)]
        tokenizer: PathBuf,
        /// Pack-local ONNX Runtime dynamic library (`bin/onnxruntime.dll`).
        #[arg(long)]
        ort_dll: PathBuf,
        /// Intra-op CPU threads; defaults to `min(cpus, 8)`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Assemble a checksummed `siglip2-base-patch16-384` model pack.
    Pack {
        /// Directory holding `onnx/vision_model_int8.onnx`, `onnx/text_model_int8.onnx`, `tokenizer.json`.
        #[arg(long)]
        model_dir: PathBuf,
        /// Runtime DLLs to ship inside `bin/` (must include `onnxruntime.dll`).
        #[arg(long)]
        runtime_dll: Vec<PathBuf>,
        /// Pack directory to create.
        #[arg(long)]
        out: PathBuf,
        /// Stable model identifier.
        #[arg(long, default_value = DEFAULT_EMBED_MODEL_ID)]
        id: String,
        /// Upstream revision tag stamped onto the pack.
        #[arg(long, default_value = "99f5d40afb5331b81eecee4bb02c360fbb9cdf8a")]
        revision: String,
        /// CPU RAM admission estimate in bytes.
        #[arg(long, default_value_t = DEFAULT_RESIDENT_BYTES)]
        estimated_bytes: u64,
        /// Optional thread count pinned in `worker_args`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Deterministic fixture worker for model-free broker integration tests.
    #[command(hide = true)]
    Fixture {
        /// Embedding vector dimension emitted by the fixture.
        #[arg(long, default_value_t = 16)]
        dim: usize,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("evidence-trt-embed-worker: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        WorkerCommand::Serve {
            vision,
            text,
            tokenizer,
            ort_dll,
            threads,
        } => serve(&vision, &text, &tokenizer, &ort_dll, threads),
        WorkerCommand::Pack {
            model_dir,
            runtime_dll,
            out,
            id,
            revision,
            estimated_bytes,
            threads,
        } => pack_model(
            &model_dir,
            &runtime_dll,
            &out,
            &id,
            &revision,
            estimated_bytes,
            threads,
        ),
        WorkerCommand::Fixture { dim } => serve_fixture(dim),
    }
}

struct LazySiglipEngine {
    env: Environment,
    vision_path: PathBuf,
    text_path: PathBuf,
    tokenizer_path: PathBuf,
    threads: usize,
    vision: Option<Session>,
    text: Option<Session>,
    tokenizer: Option<Tokenizer>,
    pad_id: i64,
    eos_id: i64,
}

impl LazySiglipEngine {
    fn new(
        vision_path: PathBuf,
        text_path: PathBuf,
        tokenizer_path: PathBuf,
        ort_dll: &Path,
        threads: usize,
    ) -> Result<Self, String> {
        for (label, path) in [
            ("vision model", vision_path.as_path()),
            ("text model", text_path.as_path()),
            ("tokenizer", tokenizer_path.as_path()),
            ("onnxruntime library", ort_dll),
        ] {
            if !path.is_file() {
                return Err(format!("missing {label}: {}", path.display()));
            }
        }
        let ort_dll_abs = ort_dll
            .canonicalize()
            .unwrap_or_else(|_| ort_dll.to_path_buf());
        let ort_dll_clean = strip_windows_verbatim(&ort_dll_abs);
        let env = ort::init_from(&ort_dll_clean)
            .map_err(|error| {
                format!(
                    "loading onnxruntime from {}: {error}",
                    ort_dll_clean.display()
                )
            })?
            .build()
            .map_err(|error| format!("building onnxruntime environment: {error}"))?;

        Ok(Self {
            env,
            vision_path,
            text_path,
            tokenizer_path,
            threads: threads.max(1),
            vision: None,
            text: None,
            tokenizer: None,
            pad_id: DEFAULT_PAD_TOKEN_ID,
            eos_id: DEFAULT_EOS_TOKEN_ID,
        })
    }

    fn ensure_vision(&mut self) -> Result<&mut Session, String> {
        if self.vision.is_none() {
            let session = build_session(&self.env, &self.vision_path, self.threads)?;
            self.vision = Some(session);
        }
        self.vision
            .as_mut()
            .ok_or_else(|| "vision session failed to initialize".to_owned())
    }

    fn ensure_text_and_tokenizer(
        &mut self,
    ) -> Result<(&mut Session, &Tokenizer, i64, i64), String> {
        if self.tokenizer.is_none() {
            let tokenizer = Tokenizer::from_file(&self.tokenizer_path).map_err(|error| {
                format!(
                    "loading tokenizer {}: {error}",
                    self.tokenizer_path.display()
                )
            })?;
            self.pad_id = tokenizer
                .token_to_id("<pad>")
                .map_or(DEFAULT_PAD_TOKEN_ID, i64::from);
            self.eos_id = tokenizer
                .token_to_id("<eos>")
                .map_or(DEFAULT_EOS_TOKEN_ID, i64::from);
            self.tokenizer = Some(tokenizer);
        }
        if self.text.is_none() {
            let session = build_session(&self.env, &self.text_path, self.threads)?;
            self.text = Some(session);
        }
        let session = self
            .text
            .as_mut()
            .ok_or_else(|| "text session failed to initialize".to_owned())?;
        let tokenizer = self
            .tokenizer
            .as_ref()
            .ok_or_else(|| "tokenizer failed to initialize".to_owned())?;
        Ok((session, tokenizer, self.pad_id, self.eos_id))
    }

    fn probe(&mut self) -> Result<(), String> {
        // Verify both ONNX graphs and tokenizer load cleanly during `doctor` / `Load`.
        let _ = self.ensure_vision()?;
        let _ = self.ensure_text_and_tokenizer()?;
        Ok(())
    }

    fn embed_image(&mut self, bytes: &[u8]) -> Result<Vec<f32>, String> {
        if bytes.is_empty() {
            return Err("image payload is empty".to_owned());
        }
        let pixels = preprocess_siglip_image(bytes)?;
        let input_tensor = Tensor::from_array((
            [
                1_usize,
                3,
                SIGLIP_IMAGE_SIZE as usize,
                SIGLIP_IMAGE_SIZE as usize,
            ],
            pixels,
        ))
        .map_err(|error| format!("building image input tensor: {error}"))?;
        let session = self.ensure_vision()?;
        let input_name = session
            .inputs()
            .first()
            .map_or("pixel_values", ort::value::Outlet::name)
            .to_owned();
        let outputs = session
            .run(ort::inputs![input_name.as_str() => input_tensor])
            .map_err(|error| format!("running vision encoder: {error}"))?;
        let vector = extract_embedding_output(&outputs, &["pooler_output", "image_embeds"])?;
        l2_normalize(vector)
    }

    fn embed_text(&mut self, bytes: &[u8]) -> Result<Vec<f32>, String> {
        let raw = std::str::from_utf8(bytes)
            .map_err(|error| format!("query text is not valid UTF-8: {error}"))?;
        let cleaned = raw.trim();
        if cleaned.is_empty() {
            return Err("query text is empty".to_owned());
        }
        let (session, tokenizer, pad_id, eos_id) = self.ensure_text_and_tokenizer()?;
        let token_ids = tokenize_siglip_text(tokenizer, cleaned, pad_id, eos_id)?;
        let input_tensor = Tensor::from_array(([1_usize, SIGLIP_TEXT_MAX_LEN], token_ids))
            .map_err(|error| format!("building text input tensor: {error}"))?;
        let input_name = session
            .inputs()
            .first()
            .map_or("input_ids", ort::value::Outlet::name)
            .to_owned();
        let outputs = session
            .run(ort::inputs![input_name.as_str() => input_tensor])
            .map_err(|error| format!("running text encoder: {error}"))?;
        let vector = extract_embedding_output(&outputs, &["pooler_output", "text_embeds"])?;
        l2_normalize(vector)
    }
}

fn build_session(env: &Environment, model_path: &Path, threads: usize) -> Result<Session, String> {
    let clean = strip_windows_verbatim(
        &model_path
            .canonicalize()
            .unwrap_or_else(|_| model_path.to_path_buf()),
    );
    Session::builder(env)
        .map_err(|error| format!("creating ORT session builder: {error}"))?
        .with_optimization_level(GraphOptimizationLevel::Level3)
        .map_err(|error| format!("setting ORT optimization level: {error}"))?
        .with_intra_threads(threads)
        .map_err(|error| format!("setting ORT intra threads: {error}"))?
        .with_inter_threads(1)
        .map_err(|error| format!("setting ORT inter threads: {error}"))?
        .commit_from_file(&clean)
        .map_err(|error| format!("loading ONNX graph {}: {error}", clean.display()))
}

fn extract_embedding_output(
    outputs: &ort::session::SessionOutputs<'_>,
    preferred_names: &[&str],
) -> Result<Vec<f32>, String> {
    for name in preferred_names {
        if let Some(value) = outputs.get(*name) {
            let (_shape, slice) = value
                .try_extract_tensor::<f32>()
                .map_err(|error| format!("extracting `{name}` f32 tensor: {error}"))?;
            if !slice.is_empty() {
                return Ok(slice.to_vec());
            }
        }
    }
    // Fallback: pick the first 2-D `[1, D]` output (pooled representation),
    // otherwise the final output tensor.
    for (_name, value) in outputs {
        if let Ok((shape, slice)) = value.try_extract_tensor::<f32>()
            && shape.len() == 2
            && shape[0] == 1
            && !slice.is_empty()
        {
            return Ok(slice.to_vec());
        }
    }
    let last = outputs
        .iter()
        .last()
        .ok_or_else(|| "ONNX model returned no outputs".to_owned())?;
    let (_shape, slice) = last
        .1
        .try_extract_tensor::<f32>()
        .map_err(|error| format!("extracting output f32 tensor: {error}"))?;
    Ok(slice.to_vec())
}

/// Decodes JPEG/PNG bytes and applies exact `SiglipImageProcessor` preprocessing:
/// RGB8 -> 384x384 bilinear (`FilterType::Triangle`) -> `(px / 255.0 - 0.5) / 0.5` -> NCHW.
fn preprocess_siglip_image(bytes: &[u8]) -> Result<Vec<f32>, String> {
    let decoded = image::load_from_memory(bytes)
        .map_err(|error| format!("decoding image payload: {error}"))?;
    let resized = decoded
        .resize_exact(SIGLIP_IMAGE_SIZE, SIGLIP_IMAGE_SIZE, FilterType::Triangle)
        .to_rgb8();
    let area = (SIGLIP_IMAGE_SIZE * SIGLIP_IMAGE_SIZE) as usize;
    let mut nchw = vec![0.0_f32; 3 * area];
    for (idx, pixel) in resized.pixels().enumerate() {
        nchw[idx] = f32::from(pixel[0]) / 127.5 - 1.0;
        nchw[area + idx] = f32::from(pixel[1]) / 127.5 - 1.0;
        nchw[2 * area + idx] = f32::from(pixel[2]) / 127.5 - 1.0;
    }
    Ok(nchw)
}

/// Tokenizes query text matching SigLIP 2's GemmaTokenizer configuration:
/// `do_lower_case = true`, `add_bos_token = false`, `add_eos_token = true`,
/// truncated/padded to fixed length 64.
fn tokenize_siglip_text(
    tokenizer: &Tokenizer,
    text: &str,
    pad_id: i64,
    eos_id: i64,
) -> Result<Vec<i64>, String> {
    let lowered = text.to_lowercase();
    let encoding = tokenizer
        .encode(lowered, false)
        .map_err(|error| format!("tokenizing query text: {error}"))?;
    let mut ids = vec![pad_id; SIGLIP_TEXT_MAX_LEN];
    let max_content = SIGLIP_TEXT_MAX_LEN - 1;
    let mut count = 0_usize;
    for &id in encoding.get_ids() {
        let id = i64::from(id);
        if id == eos_id {
            break;
        }
        if count >= max_content {
            break;
        }
        ids[count] = id;
        count += 1;
    }
    ids[count] = eos_id;
    Ok(ids)
}

fn l2_normalize(mut vector: Vec<f32>) -> Result<Vec<f32>, String> {
    if vector.is_empty() {
        return Err("embedding vector is empty".to_owned());
    }
    let mut sum_sq = 0.0_f64;
    for &v in &vector {
        if !v.is_finite() {
            return Err("embedding vector contains non-finite values".to_owned());
        }
        let d = f64::from(v);
        sum_sq += d * d;
    }
    let norm = sum_sq.sqrt();
    if !norm.is_finite() || norm <= 1e-12 {
        return Err("embedding vector has zero norm".to_owned());
    }
    for v in &mut vector {
        *v = (f64::from(*v) / norm) as f32;
    }
    Ok(vector)
}

fn serve(
    vision: &Path,
    text: &Path,
    tokenizer: &Path,
    ort_dll: &Path,
    threads: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let pack_root = std::env::current_dir()?;
    let vision_path = resolve_in_pack(&pack_root, vision)?;
    let text_path = resolve_in_pack(&pack_root, text)?;
    let tokenizer_path = resolve_in_pack(&pack_root, tokenizer)?;
    let ort_dll_path = resolve_in_pack(&pack_root, ort_dll)?;
    let thread_count = threads
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get().min(8)));

    let mut engine = LazySiglipEngine::new(
        vision_path,
        text_path,
        tokenizer_path,
        &ort_dll_path,
        thread_count,
    )
    .map_err(|msg| -> Box<dyn std::error::Error> { msg.into() })?;

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout.lock());

    while let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut reader)? {
        let response = match envelope.validate() {
            Err(error) => Response::Error {
                code: "incompatible_protocol".to_owned(),
                message: error.to_string(),
            },
            Ok(()) => handle_request(&mut engine, envelope.request, &payload),
        };
        write_frame(
            &mut writer,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
    Ok(())
}

fn handle_request(engine: &mut LazySiglipEngine, request: Request, payload: &[u8]) -> Response {
    match request {
        Request::Load { model } => match engine.probe() {
            Ok(()) => Response::Ok {
                result: ResultBody::Loaded { model },
            },
            Err(message) => Response::Error {
                code: "load_failed".to_owned(),
                message,
            },
        },
        Request::Unload { model } => {
            engine.vision = None;
            engine.text = None;
            engine.tokenizer = None;
            Response::Ok {
                result: ResultBody::Unloaded { model },
            }
        }
        Request::Infer {
            operation: Operation::EmbedImage,
            ..
        } => match engine.embed_image(payload) {
            Ok(vector) => Response::Ok {
                result: ResultBody::Embedding { vector },
            },
            Err(message) => Response::Error {
                code: "embed_image_failed".to_owned(),
                message,
            },
        },
        Request::Infer {
            operation: Operation::EmbedText,
            ..
        } => match engine.embed_text(payload) {
            Ok(vector) => Response::Ok {
                result: ResultBody::Embedding { vector },
            },
            Err(message) => Response::Error {
                code: "embed_text_failed".to_owned(),
                message,
            },
        },
        Request::Infer { operation, .. } => Response::Error {
            code: "unsupported_operation".to_owned(),
            message: format!("embed worker does not support operation `{operation}`"),
        },
        Request::Health | Request::Models => Response::Error {
            code: "unsupported_operation".to_owned(),
            message: "worker control requests are handled by the broker".to_owned(),
        },
    }
}

fn serve_fixture(dim: usize) -> Result<(), Box<dyn std::error::Error>> {
    let dim = dim.max(2);
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout.lock());

    while let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut reader)? {
        let response = match envelope.validate() {
            Err(error) => Response::Error {
                code: "incompatible_protocol".to_owned(),
                message: error.to_string(),
            },
            Ok(()) => match envelope.request {
                Request::Load { model } => Response::Ok {
                    result: ResultBody::Loaded { model },
                },
                Request::Unload { model } => Response::Ok {
                    result: ResultBody::Unloaded { model },
                },
                Request::Infer {
                    operation: Operation::EmbedImage,
                    ..
                } => {
                    if payload.is_empty() || image::load_from_memory(&payload).is_err() {
                        Response::Error {
                            code: "embed_image_failed".to_owned(),
                            message: "invalid image bytes".to_owned(),
                        }
                    } else {
                        Response::Ok {
                            result: ResultBody::Embedding {
                                vector: deterministic_unit_vector(&payload, dim),
                            },
                        }
                    }
                }
                Request::Infer {
                    operation: Operation::EmbedText,
                    ..
                } => match std::str::from_utf8(&payload) {
                    Ok(text) if !text.trim().is_empty() => Response::Ok {
                        result: ResultBody::Embedding {
                            vector: deterministic_unit_vector(
                                text.trim().to_lowercase().as_bytes(),
                                dim,
                            ),
                        },
                    },
                    _ => Response::Error {
                        code: "embed_text_failed".to_owned(),
                        message: "query text is empty or invalid UTF-8".to_owned(),
                    },
                },
                Request::Infer { operation, .. } => Response::Error {
                    code: "unsupported_operation".to_owned(),
                    message: format!("embed fixture does not support `{operation}`"),
                },
                Request::Health | Request::Models => Response::Error {
                    code: "unsupported_operation".to_owned(),
                    message: "worker control requests are handled by the broker".to_owned(),
                },
            },
        };
        write_frame(
            &mut writer,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
    Ok(())
}

fn deterministic_unit_vector(bytes: &[u8], dim: usize) -> Vec<f32> {
    let hash = Sha256::digest(bytes);
    let mut vec = Vec::with_capacity(dim);
    for i in 0..dim {
        let byte = hash[i % hash.len()];
        let signed = (f32::from(byte) / 127.5) - 1.0;
        vec.push(if signed.abs() < 0.05 { 0.25 } else { signed });
    }
    l2_normalize(vec).unwrap_or_else(|_| {
        let mut fallback = vec![0.0_f32; dim];
        fallback[0] = 1.0;
        fallback
    })
}

fn pack_model(
    model_dir: &Path,
    runtime_dlls: &[PathBuf],
    out: &Path,
    id: &str,
    revision: &str,
    estimated_bytes: u64,
    threads: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let bin_dir = out.join("bin");
    let model_out = out.join("model");
    std::fs::create_dir_all(&bin_dir)?;
    std::fs::create_dir_all(&model_out)?;

    let current_exe = std::env::current_exe()?;
    let worker_name = current_exe
        .file_name()
        .ok_or("embed worker executable has no filename")?;
    let worker_rel = PathBuf::from("bin").join(worker_name);
    std::fs::copy(&current_exe, out.join(&worker_rel))?;

    let mut artifacts = vec![Artifact {
        role: "worker".to_owned(),
        path: worker_rel.clone(),
        sha256: sha256_file(&out.join(&worker_rel))?,
    }];

    let mut ort_dll_rel: Option<PathBuf> = None;
    for dll in runtime_dlls {
        let name = dll
            .file_name()
            .ok_or_else(|| format!("runtime DLL has no filename: {}", dll.display()))?;
        let rel = PathBuf::from("bin").join(name);
        std::fs::copy(dll, out.join(&rel))?;
        if name.to_str().is_some_and(|n| {
            n.eq_ignore_ascii_case("onnxruntime.dll") || n.starts_with("libonnxruntime.")
        }) {
            ort_dll_rel = Some(rel.clone());
        }
        artifacts.push(Artifact {
            role: "runtime".to_owned(),
            path: rel.clone(),
            sha256: sha256_file(&out.join(&rel))?,
        });
    }
    let ort_dll_rel =
        ort_dll_rel.ok_or("pack requires --runtime-dll pointing to onnxruntime.dll")?;

    let vision_src = find_model_file(
        model_dir,
        &["onnx/vision_model_int8.onnx", "vision_model_int8.onnx"],
    )?;
    let text_src = find_model_file(
        model_dir,
        &["onnx/text_model_int8.onnx", "text_model_int8.onnx"],
    )?;
    let tok_src = find_model_file(model_dir, &["tokenizer.json"])?;

    for (role, src, dest_name) in [
        ("vision_encoder", vision_src, "vision_model_int8.onnx"),
        ("text_encoder", text_src, "text_model_int8.onnx"),
        ("tokenizer", tok_src, "tokenizer.json"),
    ] {
        let rel = PathBuf::from("model").join(dest_name);
        std::fs::copy(&src, out.join(&rel))?;
        artifacts.push(Artifact {
            role: role.to_owned(),
            path: rel.clone(),
            sha256: sha256_file(&out.join(&rel))?,
        });
    }

    let mut worker_args = vec![
        "serve".to_owned(),
        "--vision".to_owned(),
        "model/vision_model_int8.onnx".to_owned(),
        "--text".to_owned(),
        "model/text_model_int8.onnx".to_owned(),
        "--tokenizer".to_owned(),
        "model/tokenizer.json".to_owned(),
        "--ort-dll".to_owned(),
        ort_dll_rel.to_string_lossy().replace('\\', "/"),
    ];
    if let Some(t) = threads {
        worker_args.push("--threads".to_owned());
        worker_args.push(t.to_string());
    }

    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: id.to_owned(),
        revision: revision.to_owned(),
        provider: "google/siglip2-base-patch16-384 (onnx-community int8)".to_owned(),
        license: "Apache-2.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        worker: worker_rel,
        worker_args,
        operations: vec![Operation::EmbedImage, Operation::EmbedText],
        estimated_vram_bytes: estimated_bytes,
        artifacts,
    };
    manifest.verify(out)?;
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    println!("packed {id} ({revision}) into {}", out.display());
    Ok(())
}

fn find_model_file(root: &Path, candidates: &[&str]) -> Result<PathBuf, String> {
    for rel in candidates {
        let path = root.join(rel);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(format!(
        "could not find any of {:?} inside {}",
        candidates,
        root.display()
    ))
}

fn resolve_in_pack(pack_root: &Path, path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Err(format!("pack path must be relative: {}", path.display()));
    }
    let root = pack_root
        .canonicalize()
        .map_err(|error| format!("canonicalizing pack root: {error}"))?;
    let candidate = pack_root
        .join(path)
        .canonicalize()
        .map_err(|error| format!("resolving {}: {error}", path.display()))?;
    if !candidate.starts_with(&root) {
        return Err(format!("path escapes pack root: {}", path.display()));
    }
    Ok(candidate)
}

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

fn sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = BufReader::new(std::fs::File::open(path)?);
    let mut hasher = Sha256::new();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_preprocessor_produces_exact_384_nchw_range() {
        let img = image::RgbImage::from_fn(64, 48, |x, _| {
            if x < 32 {
                image::Rgb([0, 128, 255])
            } else {
                image::Rgb([255, 0, 0])
            }
        });
        let mut buf = std::io::Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png)
            .expect("encode png");
        let tensor = preprocess_siglip_image(&buf.into_inner()).expect("preprocess");
        assert_eq!(tensor.len(), 3 * 384 * 384);
        assert!(
            tensor
                .iter()
                .all(|v| v.is_finite() && (-1.01..=1.01).contains(v))
        );
    }

    #[test]
    fn l2_normalize_returns_unit_vector_and_rejects_zero_or_nan() {
        let unit = l2_normalize(vec![3.0, 4.0]).expect("unit");
        assert!((unit[0] - 0.6).abs() < 1e-6);
        assert!((unit[1] - 0.8).abs() < 1e-6);
        assert!(l2_normalize(vec![0.0, 0.0]).is_err());
        assert!(l2_normalize(vec![f32::NAN, 1.0]).is_err());
    }
}
