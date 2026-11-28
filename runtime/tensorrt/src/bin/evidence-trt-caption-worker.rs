//! Evidence protocol worker for bounded VLM scene skim captioning.
//!
//! Serves `Operation::CaptionImage` by supervising a persistent, load-once local
//! `llama-server` (`llama.cpp` multimodal runtime) loaded with a pinned
//! `Qwen2.5-VL-3B-Instruct` Q4_K_M GGUF + `mmproj` GGUF pack.
//!
//! - Zero Python runtime dependencies (`unsafe_code = "forbid"`).
//! - Binds strictly to `127.0.0.1` on an ephemeral port with `--no-webui`.
//! - Uses CUDA GPU offload when available (`--n-gpu-layers`), falling back to
//!   CPU threads when running on CPU-only installations.
//! - Applies deterministic `temperature = 0.0` decoding and maps `"ABSTAIN"` or
//!   empty outputs to `ResultBody::Caption { text: None }`.

use std::io::{BufWriter, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use evidence_trt::frame::{read_frame, write_frame};
use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    ModelManifest, Operation, Request, RequestEnvelope, Response, ResponseEnvelope, ResultBody,
    RuntimeKind,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Installed pack identifier frontends prefer for bounded VLM scene captioning.
pub const DEFAULT_CAPTION_MODEL_ID: &str = "vlm-scene";
/// Conservative resident-memory estimate (4.2 GiB) for VRAM/RAM admission.
const DEFAULT_RESIDENT_BYTES: u64 = 4_509_715_660;
/// Maximum startup wait time for `llama-server` to finish loading GGUF weights.
const SERVER_STARTUP_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: WorkerCommand,
}

#[derive(Debug, Subcommand)]
enum WorkerCommand {
    /// Serve `CaptionImage` over the Evidence framed stdio protocol via local `llama-server`.
    Serve {
        /// Pack-local `llama-server` executable (`bin/llama-server.exe`), relative to pack root.
        #[arg(long)]
        server: PathBuf,
        /// Quantized VLM GGUF weights (`model/qwen2.5-vl-3b-instruct-q4_k_m.gguf`).
        #[arg(long)]
        model: PathBuf,
        /// Multimodal vision projector GGUF (`model/mmproj-f16.gguf`).
        #[arg(long)]
        mmproj: PathBuf,
        /// App-local runtime directories prepended to child PATH.
        #[arg(long)]
        runtime_dir: Vec<PathBuf>,
        /// GPU layers to offload (`99` offloads all layers when CUDA is present; `0` forces CPU).
        #[arg(long, default_value_t = 99)]
        gpu_layers: u32,
        /// Context size in tokens (kept modest to stay within 8 GB VRAM).
        #[arg(long, default_value_t = 2048)]
        ctx_size: u32,
        /// CPU threads; defaults to `min(cpus, 8)`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Assemble a checksummed `vlm-scene` model pack.
    Pack {
        /// Prebuilt `llama-server` executable.
        #[arg(long)]
        server: PathBuf,
        /// Quantized VLM GGUF file.
        #[arg(long)]
        model: PathBuf,
        /// Vision projector `mmproj` GGUF file.
        #[arg(long)]
        mmproj: PathBuf,
        /// Runtime DLLs to ship alongside `llama-server` inside `bin/`.
        #[arg(long)]
        runtime_dll: Vec<PathBuf>,
        /// Pack directory to create.
        #[arg(long)]
        out: PathBuf,
        /// Stable model identifier.
        #[arg(long, default_value = DEFAULT_CAPTION_MODEL_ID)]
        id: String,
        /// Upstream revision tag stamped onto the pack.
        #[arg(long, default_value = "qwen2.5-vl-3b-instruct-q4_k_m")]
        revision: String,
        /// Estimated resident bytes.
        #[arg(long, default_value_t = DEFAULT_RESIDENT_BYTES)]
        estimated_bytes: u64,
        /// GPU layers pinned in `worker_args`.
        #[arg(long, default_value_t = 99)]
        gpu_layers: u32,
        /// Context size pinned in `worker_args`.
        #[arg(long, default_value_t = 2048)]
        ctx_size: u32,
        /// Optional thread count pinned in `worker_args`.
        #[arg(long)]
        threads: Option<usize>,
    },
    /// Deterministic fixture worker for model-free broker integration tests.
    #[command(hide = true)]
    Fixture,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("evidence-trt-caption-worker: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        WorkerCommand::Serve {
            server,
            model,
            mmproj,
            runtime_dir,
            gpu_layers,
            ctx_size,
            threads,
        } => serve(
            &server,
            &model,
            &mmproj,
            &runtime_dir,
            gpu_layers,
            ctx_size,
            threads,
        ),
        WorkerCommand::Pack {
            server,
            model,
            mmproj,
            runtime_dll,
            out,
            id,
            revision,
            estimated_bytes,
            gpu_layers,
            ctx_size,
            threads,
        } => pack(
            &server,
            &model,
            &mmproj,
            &runtime_dll,
            &out,
            &id,
            &revision,
            estimated_bytes,
            gpu_layers,
            ctx_size,
            threads,
        ),
        WorkerCommand::Fixture => serve_fixture(),
    }
}

struct RunningServer {
    port: u16,
    child: Child,
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct CaptionState {
    server_bin: PathBuf,
    model_path: PathBuf,
    mmproj_path: PathBuf,
    runtime_dirs: Vec<PathBuf>,
    gpu_layers: u32,
    ctx_size: u32,
    threads: usize,
    running: Option<RunningServer>,
}

impl CaptionState {
    fn new(
        server: &Path,
        model: &Path,
        mmproj: &Path,
        runtime_dirs: &[PathBuf],
        gpu_layers: u32,
        ctx_size: u32,
        threads: Option<usize>,
    ) -> Self {
        let default_threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .min(8);
        Self {
            server_bin: server.to_path_buf(),
            model_path: model.to_path_buf(),
            mmproj_path: mmproj.to_path_buf(),
            runtime_dirs: runtime_dirs.to_vec(),
            gpu_layers,
            ctx_size,
            threads: threads.unwrap_or(default_threads).max(1),
            running: None,
        }
    }

    fn ensure_loaded(&mut self) -> Result<u16, String> {
        if let Some(running) = self.running.as_mut() {
            if matches!(running.child.try_wait(), Ok(None)) {
                return Ok(running.port);
            }
            self.running = None;
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("binding ephemeral loopback port: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("reading ephemeral port: {e}"))?
            .port();
        drop(listener);

        let mut command = Command::new(&self.server_bin);
        command
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--model")
            .arg(&self.model_path)
            .arg("--mmproj")
            .arg(&self.mmproj_path)
            .arg("--ctx-size")
            .arg(self.ctx_size.to_string())
            .arg("--n-gpu-layers")
            .arg(self.gpu_layers.to_string())
            .arg("--threads")
            .arg(self.threads.to_string())
            .arg("--no-webui")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if !self.runtime_dirs.is_empty() {
            let mut entries = self.runtime_dirs.clone();
            if let Some(existing) = std::env::var_os("PATH") {
                entries.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(entries) {
                command.env("PATH", joined);
            }
        }
        let mut child = command.spawn().map_err(|e| {
            format!(
                "could not start llama-server {}: {e}",
                self.server_bin.display()
            )
        })?;

        let deadline = Instant::now() + SERVER_STARTUP_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("llama-server exited during startup with {status}"));
            }
            if http_health_ready(port) {
                self.running = Some(RunningServer { port, child });
                return Ok(port);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let _ = child.kill();
        let _ = child.wait();
        Err("timed out waiting for local llama-server to load VLM weights".to_owned())
    }

    fn unload(&mut self) {
        self.running = None;
    }

    fn caption_image(
        &mut self,
        media_type: &str,
        prompt: &str,
        image_bytes: &[u8],
    ) -> Result<Option<String>, String> {
        let port = self.ensure_loaded()?;
        let data_url = format!("data:{media_type};base64,{}", encode_base64(image_bytes));
        let body = json!({
            "temperature": 0.0,
            "max_tokens": 64,
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "image_url", "image_url": { "url": data_url } },
                        { "type": "text", "text": prompt }
                    ]
                }
            ]
        });
        let body_bytes = serde_json::to_vec(&body).map_err(|e| format!("encoding request: {e}"))?;
        let response_body = http_post_json(port, "/v1/chat/completions", &body_bytes)?;
        let parsed: Value = serde_json::from_slice(&response_body)
            .map_err(|e| format!("parsing llama-server JSON: {e}"))?;
        let content = parsed
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(|choice| choice.get("message"))
            .and_then(|msg| msg.get("content"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        if content.is_empty() || content.eq_ignore_ascii_case("ABSTAIN") {
            Ok(None)
        } else {
            Ok(Some(content.to_owned()))
        }
    }
}

fn http_health_ready(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let request =
        format!("GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    if stream.read_to_string(&mut response).is_err() {
        return false;
    }
    response.starts_with("HTTP/1.1 200") || response.starts_with("HTTP/1.0 200")
}

fn http_post_json(port: u16, path: &str, body: &[u8]) -> Result<Vec<u8>, String> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .map_err(|e| format!("connecting to local llama-server: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let header = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|()| stream.write_all(body))
        .map_err(|e| format!("sending request to llama-server: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("reading llama-server response: {e}"))?;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response from llama-server".to_owned())?;
    let status_line = String::from_utf8_lossy(&raw[..split]);
    if !status_line.starts_with("HTTP/1.1 200") && !status_line.starts_with("HTTP/1.0 200") {
        let first_line = status_line.lines().next().unwrap_or("unknown status");
        return Err(format!("llama-server returned {first_line}"));
    }
    Ok(raw[split + 4..].to_vec())
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn serve(
    server: &Path,
    model: &Path,
    mmproj: &Path,
    runtime_dirs: &[PathBuf],
    gpu_layers: u32,
    ctx_size: u32,
    threads: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut state = CaptionState::new(
        server,
        model,
        mmproj,
        runtime_dirs,
        gpu_layers,
        ctx_size,
        threads,
    );
    let mut stdin = std::io::stdin().lock();
    let mut stdout = BufWriter::new(std::io::stdout().lock());

    loop {
        let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut stdin)? else {
            return Ok(());
        };
        envelope.validate()?;
        let response = match envelope.request {
            Request::Health => Response::Ok {
                result: ResultBody::Health(evidence_trt::Health {
                    ready: true,
                    gpu: "llama.cpp".to_owned(),
                    tensorrt_version: "llama.cpp".to_owned(),
                    tensorrt_llm_version: None,
                }),
            },
            Request::Load { model } => match state.ensure_loaded() {
                Ok(_) => Response::Ok {
                    result: ResultBody::Loaded { model },
                },
                Err(message) => Response::Error {
                    code: "worker_load_failed".to_owned(),
                    message,
                },
            },
            Request::Unload { model } => {
                state.unload();
                Response::Ok {
                    result: ResultBody::Unloaded { model },
                }
            }
            Request::Infer {
                operation: Operation::CaptionImage,
                input,
                ..
            } => {
                let media_type = input.media_type.as_deref().unwrap_or("image/jpeg");
                let prompt = input.prompt.as_deref().unwrap_or(
                    "Describe directly visible objects, clothing, and setting in one short sentence, or answer ABSTAIN.",
                );
                if payload.is_empty() {
                    Response::Error {
                        code: "invalid_input".to_owned(),
                        message: "CaptionImage requires non-empty image bytes".to_owned(),
                    }
                } else {
                    match state.caption_image(media_type, prompt, &payload) {
                        Ok(text) => Response::Ok {
                            result: ResultBody::Caption { text },
                        },
                        Err(message) => Response::Error {
                            code: "inference_failed".to_owned(),
                            message,
                        },
                    }
                }
            }
            _ => Response::Error {
                code: "unsupported_operation".to_owned(),
                message: "caption worker only serves CaptionImage".to_owned(),
            },
        };
        write_frame(
            &mut stdout,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
}

fn serve_fixture() -> Result<(), Box<dyn std::error::Error>> {
    let mut stdin = std::io::stdin().lock();
    let mut stdout = BufWriter::new(std::io::stdout().lock());
    loop {
        let Some((envelope, payload)) = read_frame::<_, RequestEnvelope>(&mut stdin)? else {
            return Ok(());
        };
        envelope.validate()?;
        let response = match envelope.request {
            Request::Health => Response::Ok {
                result: ResultBody::Health(evidence_trt::Health {
                    ready: true,
                    gpu: "fixture".to_owned(),
                    tensorrt_version: "fixture".to_owned(),
                    tensorrt_llm_version: None,
                }),
            },
            Request::Load { model } => Response::Ok {
                result: ResultBody::Loaded { model },
            },
            Request::Unload { model } => Response::Ok {
                result: ResultBody::Unloaded { model },
            },
            Request::Infer {
                operation: Operation::CaptionImage,
                ..
            } => {
                let text = if payload.is_empty() {
                    None
                } else {
                    Some("Outdoors at night near a dark sedan and paved roadway.".to_owned())
                };
                Response::Ok {
                    result: ResultBody::Caption { text },
                }
            }
            _ => Response::Error {
                code: "unsupported_operation".to_owned(),
                message: "caption fixture only serves CaptionImage".to_owned(),
            },
        };
        write_frame(
            &mut stdout,
            &ResponseEnvelope::new(envelope.id, response),
            &[],
        )?;
    }
}

#[allow(clippy::too_many_arguments)]
fn pack(
    server: &Path,
    model: &Path,
    mmproj: &Path,
    runtime_dlls: &[PathBuf],
    out: &Path,
    id: &str,
    revision: &str,
    estimated_bytes: u64,
    gpu_layers: u32,
    ctx_size: u32,
    threads: Option<usize>,
) -> Result<(), Box<dyn std::error::Error>> {
    let bin_dir = out.join("bin");
    let model_dir = out.join("model");
    std::fs::create_dir_all(&bin_dir)?;
    std::fs::create_dir_all(&model_dir)?;

    let worker_name = if cfg!(windows) {
        "evidence-trt-caption-worker.exe"
    } else {
        "evidence-trt-caption-worker"
    };
    let current_exe = std::env::current_exe()?;
    std::fs::copy(&current_exe, bin_dir.join(worker_name))?;

    let mut artifacts = Vec::new();
    let server_name = server
        .file_name()
        .ok_or("server path has no filename")?
        .to_string_lossy()
        .into_owned();
    let server_rel = format!("bin/{server_name}");
    std::fs::copy(server, out.join(&server_rel))?;
    artifacts.push(hashed_artifact(
        "server",
        &server_rel,
        &out.join(&server_rel),
    )?);

    let model_name = model
        .file_name()
        .ok_or("model path has no filename")?
        .to_string_lossy()
        .into_owned();
    let model_rel = format!("model/{model_name}");
    std::fs::copy(model, out.join(&model_rel))?;
    artifacts.push(hashed_artifact("model", &model_rel, &out.join(&model_rel))?);

    let mmproj_name = mmproj
        .file_name()
        .ok_or("mmproj path has no filename")?
        .to_string_lossy()
        .into_owned();
    let mmproj_rel = format!("model/{mmproj_name}");
    std::fs::copy(mmproj, out.join(&mmproj_rel))?;
    artifacts.push(hashed_artifact(
        "mmproj",
        &mmproj_rel,
        &out.join(&mmproj_rel),
    )?);

    for dll in runtime_dlls {
        let name = dll
            .file_name()
            .ok_or("runtime DLL has no filename")?
            .to_string_lossy()
            .into_owned();
        let rel = format!("bin/{name}");
        std::fs::copy(dll, out.join(&rel))?;
        artifacts.push(hashed_artifact("runtime", &rel, &out.join(&rel))?);
    }

    let mut worker_args = vec![
        "serve".to_owned(),
        "--server".to_owned(),
        server_rel,
        "--model".to_owned(),
        model_rel,
        "--mmproj".to_owned(),
        mmproj_rel,
        "--runtime-dir".to_owned(),
        "bin".to_owned(),
        "--gpu-layers".to_owned(),
        gpu_layers.to_string(),
        "--ctx-size".to_owned(),
        ctx_size.to_string(),
    ];
    if let Some(count) = threads {
        worker_args.push("--threads".to_owned());
        worker_args.push(count.to_string());
    }

    let worker_rel = format!("bin/{worker_name}");
    artifacts.push(hashed_artifact(
        "worker",
        &worker_rel,
        &out.join(&worker_rel),
    )?);

    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: id.to_owned(),
        revision: revision.to_owned(),
        provider: "llama.cpp/qwen2.5-vl-3b-instruct".to_owned(),
        license: "Apache-2.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        operations: vec![Operation::CaptionImage],
        estimated_vram_bytes: estimated_bytes,
        worker: PathBuf::from(worker_rel),
        worker_args,
        artifacts,
    };
    std::fs::write(
        out.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(())
}

fn hashed_artifact(role: &str, rel: &str, path: &Path) -> Result<Artifact, std::io::Error> {
    let bytes = std::fs::read(path)?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    Ok(Artifact {
        role: role.to_owned(),
        path: PathBuf::from(rel),
        sha256,
    })
}
