//! `TensorRT` broker service and installation doctor.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use evidence_trt::{Broker, Request, RequestEnvelope, Response, ResultBody};

#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the current user's local inference endpoint.
    Serve {
        /// Namespaced local endpoint; a named pipe on Windows.
        #[arg(long, default_value = "evidence-trt")]
        endpoint: String,
        /// Directory whose children are checksum-pinned model packs.
        #[arg(long)]
        models: PathBuf,
        /// Maximum resident GPU VRAM bytes (`0` on CPU-only hosts).
        #[arg(long)]
        vram_budget: u64,
        /// Maximum resident CPU RAM bytes for `NativeCpu` packs; default 4 GiB,
        /// or the largest installed `NativeCpu` pack when that is larger.
        #[arg(long)]
        cpu_ram_budget: Option<u64>,
        /// GPU name reported by the packaged native probe (`none` on CPU-only hosts).
        #[arg(long)]
        gpu: String,
        /// Packaged `TensorRT` version (`none` on CPU-only hosts).
        #[arg(long)]
        tensorrt_version: String,
        /// Packaged `TensorRT-LLM` version.
        #[arg(long)]
        tensorrt_llm_version: Option<String>,
    },
    /// Verify every pack and execute its worker load/inference probe.
    Doctor {
        /// Directory whose children are checksum-pinned model packs.
        #[arg(long)]
        models: PathBuf,
        /// Maximum resident GPU VRAM bytes (`0` on CPU-only hosts).
        #[arg(long)]
        vram_budget: u64,
        /// Maximum resident CPU RAM bytes for `NativeCpu` packs; default 4 GiB,
        /// or the largest installed `NativeCpu` pack when that is larger.
        #[arg(long)]
        cpu_ram_budget: Option<u64>,
        /// GPU name reported by the packaged native probe (`none` on CPU-only hosts).
        #[arg(long)]
        gpu: String,
        /// Packaged `TensorRT` version (`none` on CPU-only hosts).
        #[arg(long)]
        tensorrt_version: String,
        /// Packaged `TensorRT-LLM` version.
        #[arg(long)]
        tensorrt_llm_version: Option<String>,
        /// Optional model id(s) to probe; probes every installed pack when omitted.
        #[arg(long = "model")]
        only_models: Vec<String>,
    },
    /// Internal framed-protocol fixture used by broker integration tests.
    #[command(hide = true)]
    ProtocolFixture,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("evidence-trt-broker: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Serve {
            endpoint,
            models,
            vram_budget,
            cpu_ram_budget,
            gpu,
            tensorrt_version,
            tensorrt_llm_version,
        } => evidence_trt::server::serve(
            &endpoint,
            broker(
                &models,
                vram_budget,
                cpu_ram_budget,
                gpu,
                tensorrt_version,
                tensorrt_llm_version,
            )?,
        )?,
        Command::Doctor {
            models,
            vram_budget,
            cpu_ram_budget,
            gpu,
            tensorrt_version,
            tensorrt_llm_version,
            only_models,
        } => {
            let mut broker = broker(
                &models,
                vram_budget,
                cpu_ram_budget,
                gpu,
                tensorrt_version,
                tensorrt_llm_version,
            )?;
            let models = broker.handle(&RequestEnvelope::new(1, Request::Models), &[]);
            let Response::Ok {
                result: ResultBody::Models { models },
            } = models.response
            else {
                return Err("could not list verified model packs".into());
            };
            let targets: Vec<String> = if only_models.is_empty() {
                models.iter().map(|m| m.id.clone()).collect()
            } else {
                for requested in &only_models {
                    if !models.iter().any(|m| m.id == *requested) {
                        return Err(
                            format!("requested model `{requested}` is not installed").into()
                        );
                    }
                }
                only_models
            };
            for (offset, model_id) in targets.iter().enumerate() {
                let response = broker.handle(
                    &RequestEnvelope::new(
                        u64::try_from(offset)? + 2,
                        Request::Load {
                            model: model_id.clone(),
                        },
                    ),
                    &[],
                );
                if let Response::Error { code, message } = response.response {
                    return Err(format!(
                        "model {model_id} failed its worker probe ({code}): {message}"
                    )
                    .into());
                }
            }
            println!("verified and probed {} model pack(s)", targets.len());
        }
        Command::ProtocolFixture => protocol_fixture()?,
    }
    Ok(())
}

fn protocol_fixture() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::BufWriter;

    use evidence_trt::frame::{read_frame, write_frame};
    use evidence_trt::{OcrLine, Operation, ResponseEnvelope};

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout.lock());
    while let Some((request, _payload)) = read_frame::<_, RequestEnvelope>(&mut reader)? {
        let response = match request.request {
            Request::Load { model } => Response::Ok {
                result: ResultBody::Loaded { model },
            },
            Request::Infer {
                operation: Operation::EmbedText,
                ..
            } => Response::Ok {
                result: ResultBody::Embedding {
                    vector: vec![1.0, 1.0],
                },
            },
            Request::Infer {
                operation: Operation::PageOcr,
                ..
            } => Response::Ok {
                result: ResultBody::PageOcr {
                    lines: vec![OcrLine {
                        text: "fixture text".to_owned(),
                        confidence: Some(0.9),
                        bounding_box: [1, 2, 3, 4],
                    }],
                },
            },
            _ => Response::Error {
                code: "unsupported".to_owned(),
                message: "fixture does not implement request".to_owned(),
            },
        };
        write_frame(
            &mut writer,
            &ResponseEnvelope::new(request.id, response),
            &[],
        )?;
    }
    Ok(())
}

fn broker(
    models: &std::path::Path,
    vram_budget: u64,
    cpu_ram_budget: Option<u64>,
    gpu: String,
    tensorrt_version: String,
    tensorrt_llm_version: Option<String>,
) -> evidence_trt::Result<Broker> {
    match cpu_ram_budget {
        Some(budget) => Broker::discover_with_cpu_budget(
            models,
            vram_budget,
            budget,
            gpu,
            tensorrt_version,
            tensorrt_llm_version,
        ),
        None => Broker::discover(
            models,
            vram_budget,
            gpu,
            tensorrt_version,
            tensorrt_llm_version,
        ),
    }
}
