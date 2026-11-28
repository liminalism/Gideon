//! Command-line shell for the audio intake adapter.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use evidence_adapter_protocol::{
    ADAPTER_PROTOCOL_VERSION, AcousticTarget, AdapterArtifact, AdapterEvent, AdapterEventKind,
    AdapterJobRequest, AdapterProfile, AdapterResultManifest, AdapterSourceLocation,
    DEFAULT_DIARIZATION_MODEL, DEFAULT_SPEECH_MODEL, DiarizeTarget, ModelRef, TemporalRelationArg,
};
use evidence_audio::{
    DiarizationBackend, IntakeRequest, JsonFileDiarizeBackend, TrtAcousticBackend,
    TrtDiarizeBackend, TrtSpeechBackend, build_additive_acoustic_events_batch,
    build_additive_diarization_batch, map_json_file_with_diarization, open_media,
    prepare_working_copy, transcribe_with_diarization, write_wav,
};
use gideon::{CaseId, TemporalRelation};
use sha2::{Digest, Sha256};

#[derive(Debug, Parser)]
#[command(
    version,
    about = "Transcribe a discovery recording into a NormalizedBatch"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
#[allow(
    clippy::large_enum_variant,
    reason = "command line is parsed once and specialist flags remain source-compatible"
)]
enum Command {
    /// Run one persistent GUI intake job and atomically publish its result manifest.
    Job {
        /// Adapter job request JSON.
        #[arg(long)]
        request: PathBuf,
    },
    /// Decode, clean, transcribe, and write a NormalizedBatch JSON document.
    Transcribe {
        /// Existing case identifier.
        #[arg(long)]
        case: String,
        /// Existing production that will own the source.
        #[arg(long)]
        production: String,
        /// Adapter-assigned source identifier.
        #[arg(long)]
        source_id: String,
        /// Path to the untouched original recording.
        #[arg(long)]
        file: PathBuf,
        /// Where to write the batch. `-` writes stdout.
        #[arg(long)]
        out: PathBuf,
        /// How the recording relates to the event. Defaults to unknown.
        #[arg(long, value_enum, default_value_t = TemporalArg::Unknown)]
        temporal: TemporalArg,
        /// Band-limit the working copy to the telephone band.
        #[arg(long)]
        phone_band: bool,
        /// Emit near/far level observations. Off because AGC flattens 911 audio.
        #[arg(long)]
        level_split: bool,
        /// Already-produced reference transcript JSON. Skips live inference.
        #[arg(long)]
        from_json: Option<PathBuf>,
        /// Current-user inference broker endpoint.
        #[arg(long, default_value = "evidence-trt")]
        trt_endpoint: String,
        /// Installed speech model pack. `parakeet-tdt-0.6b-v3` is the default.
        #[arg(long, default_value = DEFAULT_SPEECH_MODEL)]
        trt_model: String,
        /// Immutable model/export revision stamped on statements.
        #[arg(long)]
        trt_revision: Option<String>,
        /// Language hint passed to the speech worker (`auto` detects across 25 languages).
        #[arg(long, default_value = "auto")]
        language: String,
        /// Minimum hole, in milliseconds, that becomes a recording_gap.
        #[arg(long, default_value_t = 2_000)]
        gap_ms: u64,
        /// Run anonymous speaker diarization (`SPEAKER_nn`) through the local broker.
        #[arg(long)]
        diarize: bool,
        /// Checksum-pinned diarization model-pack identifier.
        #[arg(long, default_value = DEFAULT_DIARIZATION_MODEL)]
        diarize_model: String,
        /// Immutable diarization model/export revision.
        #[arg(long)]
        diarize_revision: Option<String>,
        /// Already-produced anonymous turns JSON. Skips live diarization inference.
        #[arg(long)]
        turns_json: Option<PathBuf>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum TemporalArg {
    Contemporaneous,
    AfterEvent,
    Mixed,
    Unknown,
}

impl From<TemporalArg> for TemporalRelation {
    fn from(value: TemporalArg) -> Self {
        match value {
            TemporalArg::Contemporaneous => Self::Contemporaneous,
            TemporalArg::AfterEvent => Self::AfterEvent,
            TemporalArg::Mixed => Self::Mixed,
            TemporalArg::Unknown => Self::Unknown,
        }
    }
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    match cli.command {
        Command::Job { request } => run_job(&request)?,
        Command::Transcribe {
            case,
            production,
            source_id,
            file,
            out,
            temporal,
            phone_band,
            level_split,
            from_json,
            trt_endpoint,
            trt_model,
            trt_revision,
            language,
            gap_ms,
            diarize,
            diarize_model,
            diarize_revision,
            turns_json,
        } => {
            let request = IntakeRequest {
                case_id: CaseId(case),
                production_id: production,
                source_id,
                path: file,
                logical_name: None,
                temporal_relation: TemporalRelation::from(temporal),
                phone_band,
                level_split,
                gap_ms,
            };
            let json_diarizer = turns_json.map(|path| JsonFileDiarizeBackend {
                path,
                version: "turns@from-json".to_owned(),
            });
            let trt_diarizer = (diarize && json_diarizer.is_none())
                .then(
                    || -> Result<TrtDiarizeBackend, Box<dyn std::error::Error>> {
                        let revision = diarize_revision.ok_or(
                        "--diarize-revision is required when live broker diarization is enabled",
                    )?;
                        Ok(TrtDiarizeBackend {
                            endpoint: trt_endpoint.clone(),
                            model: diarize_model,
                            revision,
                        })
                    },
                )
                .transpose()?;
            let diarize_ref: Option<&dyn DiarizationBackend> =
                if let Some(backend) = json_diarizer.as_ref() {
                    Some(backend)
                } else {
                    trt_diarizer
                        .as_ref()
                        .map(|backend| backend as &dyn DiarizationBackend)
                };
            let batch = if let Some(json) = from_json {
                map_json_file_with_diarization(&request, &json, "reference@from-json", diarize_ref)?
            } else {
                let trt_revision = trt_revision.ok_or(
                    "--trt-revision is required when live broker transcription is enabled",
                )?;
                transcribe_with_diarization(
                    &request,
                    &TrtSpeechBackend {
                        endpoint: trt_endpoint,
                        model: trt_model,
                        revision: trt_revision,
                        language: Some(language),
                    },
                    diarize_ref,
                )?
            };
            let json = serde_json::to_string_pretty(&batch)?;
            if out.as_os_str() == "-" {
                let stdout = io::stdout();
                let mut lock = stdout.lock();
                lock.write_all(json.as_bytes())?;
                lock.write_all(b"\n")?;
            } else {
                fs::write(&out, format!("{json}\n"))?;
            }
        }
    }
    Ok(())
}

fn run_job(path: &PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let request: AdapterJobRequest = serde_json::from_slice(&fs::read(path)?)?;
    request.validate()?;
    match &request.profile {
        AdapterProfile::Audio {
            broker_endpoint,
            speech,
            diarization,
            language,
            phone_band,
            level_split,
            gap_ms,
        } => run_audio_transcribe_job(
            &request,
            broker_endpoint,
            speech,
            diarization.as_ref(),
            language,
            *phone_band,
            *level_split,
            *gap_ms,
        ),
        AdapterProfile::AudioDiarize {
            broker_endpoint,
            diarization,
            targets,
        } => run_audio_diarize_job(&request, broker_endpoint, diarization, targets),
        AdapterProfile::AudioEvents {
            broker_endpoint,
            acoustic,
            targets,
            min_confidence,
        } => run_audio_events_job(
            &request,
            broker_endpoint,
            acoustic,
            targets,
            *min_confidence,
        ),
        _ => Err("audio adapter received a non-audio profile".into()),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_audio_transcribe_job(
    request: &AdapterJobRequest,
    broker_endpoint: &str,
    speech: &ModelRef,
    diarization: Option<&ModelRef>,
    language: &str,
    phone_band: bool,
    level_split: bool,
    gap_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    verify_original(request)?;
    fs::create_dir_all(&request.artifacts_dir)?;
    let start_msg = if diarization.is_some() {
        "Transcribing and diarizing referenced audio"
    } else {
        "Transcribing referenced audio (no diarization pack requested)"
    };
    emit(
        request,
        "transcription",
        AdapterEventKind::Started,
        None,
        None,
        start_msg,
    )?;
    let intake = IntakeRequest {
        case_id: CaseId(request.case_id.clone()),
        production_id: request.production_id.clone(),
        source_id: request.source_id.clone(),
        path: request.original_path.clone(),
        logical_name: Some(request.logical_name.clone()),
        temporal_relation: temporal(request.temporal_relation),
        phone_band,
        level_split,
        gap_ms,
    };
    let diarize_backend = diarization.map(|model| TrtDiarizeBackend {
        endpoint: broker_endpoint.to_owned(),
        model: model.id.clone(),
        revision: model.revision.clone(),
    });
    let batch = transcribe_with_diarization(
        &intake,
        &TrtSpeechBackend {
            endpoint: broker_endpoint.to_owned(),
            model: speech.id.clone(),
            revision: speech.revision.clone(),
            language: Some(language.to_owned()),
        },
        diarize_backend
            .as_ref()
            .map(|backend| backend as &dyn DiarizationBackend),
    )?;
    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    fs::write(&batch_path, serde_json::to_vec_pretty(&batch)?)?;
    let (batch_hash, _) = file_identity(&batch_path)?;
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: vec![AdapterSourceLocation {
            source_id: request.source_id.clone(),
            path: request.original_path.clone(),
            sha256: request.original_sha256.clone(),
            byte_length: request.original_byte_length,
        }],
        artifacts: vec![AdapterArtifact {
            kind: "normalized_batch".to_owned(),
            path: batch_path,
            sha256: Some(batch_hash),
        }],
    };
    manifest.write_atomic(&request.artifacts_dir.join("result.json"))?;
    emit(
        request,
        "completed",
        AdapterEventKind::Completed,
        Some(1),
        Some(1),
        "Audio result is ready to import",
    )?;
    Ok(())
}

fn run_audio_diarize_job(
    request: &AdapterJobRequest,
    broker_endpoint: &str,
    diarization: &ModelRef,
    targets: &[DiarizeTarget],
) -> Result<(), Box<dyn std::error::Error>> {
    fs::create_dir_all(&request.artifacts_dir)?;
    let total = targets.len() as u64;
    emit(
        request,
        "diarize",
        AdapterEventKind::Started,
        Some(0),
        Some(total),
        &format!(
            "Diarizing {total} recording(s) with {} (anonymous SPEAKER_nn turns)",
            diarization.id
        ),
    )?;

    let backend = TrtDiarizeBackend {
        endpoint: broker_endpoint.to_owned(),
        model: diarization.id.clone(),
        revision: diarization.revision.clone(),
    };
    let mut turns_by_source = HashMap::with_capacity(targets.len());
    for (idx, target) in targets.iter().enumerate() {
        let (actual_hash, actual_len) = file_identity(&target.path)?;
        if !actual_hash.eq_ignore_ascii_case(&target.sha256) || actual_len != target.byte_length {
            return Err(format!(
                "recording `{}` changed on disk before diarization",
                target.logical_name
            )
            .into());
        }
        let opened = open_media(&target.path)?;
        let working = prepare_working_copy(&opened.audio, false)?;
        let working_file = tempfile::Builder::new()
            .prefix("evidence-diarize-")
            .suffix(".wav")
            .tempfile()?;
        write_wav(working_file.path(), &working)?;
        let turns = backend.turns(working_file.path())?;
        turns_by_source.insert(target.source_id.clone(), turns);

        let completed = (idx + 1) as u64;
        emit(
            request,
            "diarize",
            AdapterEventKind::Progress,
            Some(completed),
            Some(total),
            &format!("Diarized {completed}/{total}: {}", target.logical_name),
        )?;
    }

    let batch = build_additive_diarization_batch(
        &CaseId(request.case_id.clone()),
        targets,
        &turns_by_source,
        &backend.version(),
    )?;
    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    fs::write(&batch_path, serde_json::to_vec_pretty(&batch)?)?;
    let (batch_hash, _) = file_identity(&batch_path)?;
    let manifest = AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: Vec::new(),
        artifacts: vec![AdapterArtifact {
            kind: "normalized_batch".to_owned(),
            path: batch_path,
            sha256: Some(batch_hash),
        }],
    };
    manifest.write_atomic(&request.artifacts_dir.join("result.json"))?;
    emit(
        request,
        "completed",
        AdapterEventKind::Completed,
        Some(total),
        Some(total),
        &format!(
            "Aligned {} speaker candidate(s) across {total} recording(s)",
            batch.edges.len()
        ),
    )?;
    Ok(())
}

fn run_audio_events_job(
    request: &AdapterJobRequest,
    broker_endpoint: &str,
    acoustic: &ModelRef,
    targets: &[AcousticTarget],
    min_confidence: f64,
) -> Result<(), Box<dyn std::error::Error>> {
    verify_original(request)?;
    fs::create_dir_all(&request.artifacts_dir)?;
    let total = targets.len() as u64;
    emit(
        request,
        "audio_events",
        AdapterEventKind::Started,
        Some(0),
        Some(total),
        &format!(
            "Scanning {total} recording(s) for non-speech acoustic events with {}",
            acoustic.id
        ),
    )?;
    let backend = TrtAcousticBackend {
        endpoint: broker_endpoint.to_owned(),
        model: acoustic.id.clone(),
        revision: acoustic.revision.clone(),
        min_confidence,
    };
    let mut events_by_source = HashMap::with_capacity(targets.len());
    let mut total_events = 0usize;
    for (idx, target) in targets.iter().enumerate() {
        let (actual_hash, actual_len) = file_identity(&target.path)?;
        if !actual_hash.eq_ignore_ascii_case(&target.sha256) || actual_len != target.byte_length {
            return Err(format!(
                "recording `{}` changed on disk before acoustic event tagging",
                target.logical_name
            )
            .into());
        }
        let opened = open_media(&target.path)?;
        let working = prepare_working_copy(&opened.audio, false)?;
        let working_file = tempfile::Builder::new()
            .prefix("evidence-acoustic-")
            .suffix(".wav")
            .tempfile()?;
        write_wav(working_file.path(), &working)?;
        let hits = backend.detect(working_file.path())?;
        total_events += hits.len();
        events_by_source.insert(target.source_id.clone(), hits);

        let completed = (idx + 1) as u64;
        emit(
            request,
            "audio_events",
            AdapterEventKind::Progress,
            Some(completed),
            Some(total),
            &format!("Scanned {completed}/{total}: {}", target.logical_name),
        )?;
    }

    let batch = build_additive_acoustic_events_batch(
        &CaseId(request.case_id.clone()),
        targets,
        &events_by_source,
        &backend.version(),
    );
    let batch_path = request.artifacts_dir.join("normalized-batch.json");
    fs::write(&batch_path, serde_json::to_vec_pretty(&batch)?)?;
    let (batch_hash, _) = file_identity(&batch_path)?;
    AdapterResultManifest {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        batch_path: batch_path.clone(),
        keyframe_index_path: None,
        source_locations: Vec::new(),
        artifacts: vec![AdapterArtifact {
            kind: "normalized_batch".to_owned(),
            path: batch_path,
            sha256: Some(batch_hash),
        }],
    }
    .write_atomic(&request.artifacts_dir.join("result.json"))?;
    emit(
        request,
        "completed",
        AdapterEventKind::Completed,
        Some(total),
        Some(total),
        &format!("Tagged {total_events} acoustic event(s) across {total} recording(s)"),
    )?;
    Ok(())
}

fn emit(
    request: &AdapterJobRequest,
    stage: &str,
    kind: AdapterEventKind,
    completed: Option<u64>,
    total: Option<u64>,
    message: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let event = AdapterEvent {
        schema_version: ADAPTER_PROTOCOL_VERSION,
        job_id: request.job_id.clone(),
        stage: stage.to_owned(),
        kind,
        completed,
        total,
        message: message.to_owned(),
    };
    let mut stdout = io::stdout().lock();
    serde_json::to_writer(&mut stdout, &event)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

fn verify_original(request: &AdapterJobRequest) -> Result<(), Box<dyn std::error::Error>> {
    let (hash, length) = file_identity(&request.original_path)?;
    if length != request.original_byte_length
        || !hash.eq_ignore_ascii_case(&request.original_sha256)
    {
        return Err("referenced original changed after the job was queued".into());
    }
    Ok(())
}

fn file_identity(path: &PathBuf) -> Result<(String, u64), Box<dyn std::error::Error>> {
    use std::io::Read;

    let mut file = fs::File::open(path)?;
    let length = file.metadata()?.len();
    let mut digest = Sha256::new();
    let mut buffer = vec![0_u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    Ok((format!("{:x}", digest.finalize()), length))
}

fn temporal(value: TemporalRelationArg) -> TemporalRelation {
    match value {
        TemporalRelationArg::Contemporaneous => TemporalRelation::Contemporaneous,
        TemporalRelationArg::AfterEvent => TemporalRelation::AfterEvent,
        TemporalRelationArg::Mixed => TemporalRelation::Mixed,
        TemporalRelationArg::Unknown => TemporalRelation::Unknown,
    }
}
