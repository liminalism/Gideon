//! Integration tests for `evidence-trt-diarize-worker` behind `Broker`.

use std::path::{Path, PathBuf};

use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    Broker, InputMetadata, ModelManifest, Operation, Request, RequestEnvelope, Response,
    ResultBody, RuntimeKind, SpeakerTurn,
};
use sha2::{Digest, Sha256};

fn sha256(path: &Path) -> String {
    let bytes = std::fs::read(path).expect("read artifact");
    format!("{:x}", Sha256::digest(&bytes))
}

fn build_fixture_diarize_pack(models_root: &Path) -> (String, String) {
    let worker_src = PathBuf::from(env!("CARGO_BIN_EXE_evidence-trt-diarize-worker"));
    let pack = models_root.join("speaker-turns");
    let bin = pack.join("bin");
    let models = pack.join("models");
    std::fs::create_dir_all(&bin).expect("mkdir bin");
    std::fs::create_dir_all(&models).expect("mkdir models");

    let worker_name = worker_src.file_name().expect("worker name");
    let worker_dst = bin.join(worker_name);
    std::fs::copy(&worker_src, &worker_dst).expect("copy worker");

    let seg = models.join("segmentation.onnx");
    let emb = models.join("embedding.onnx");
    std::fs::write(&seg, b"fixture-segmentation").expect("write seg");
    std::fs::write(&emb, b"fixture-embedding").expect("write emb");

    let worker_rel = format!("bin/{}", worker_name.to_string_lossy());
    let revision = "rev-diarize-fixture".to_owned();
    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: "speaker-turns".to_owned(),
        revision: revision.clone(),
        provider: "sherpa-onnx/pyannote+wespeaker".to_owned(),
        license: "MIT / Apache-2.0 / CC-BY-4.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        worker: PathBuf::from(&worker_rel),
        worker_args: vec![
            "serve".to_owned(),
            "--engine".to_owned(),
            worker_rel.clone(),
            "--engine-arg".to_owned(),
            "diarize-fixture".to_owned(),
            "--segmentation".to_owned(),
            "models/segmentation.onnx".to_owned(),
            "--embedding".to_owned(),
            "models/embedding.onnx".to_owned(),
        ],
        operations: vec![Operation::DiarizeAudio],
        estimated_vram_bytes: 1024 * 1024 * 1024,
        artifacts: vec![
            Artifact {
                role: "worker".to_owned(),
                path: PathBuf::from(&worker_rel),
                sha256: sha256(&worker_dst),
            },
            Artifact {
                role: "segmentation".to_owned(),
                path: PathBuf::from("models/segmentation.onnx"),
                sha256: sha256(&seg),
            },
            Artifact {
                role: "embedding".to_owned(),
                path: PathBuf::from("models/embedding.onnx"),
                sha256: sha256(&emb),
            },
        ],
    };
    std::fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    ("speaker-turns".to_owned(), revision)
}

#[test]
fn diarize_pack_runs_on_cpu_only_broker_and_renumbers_deterministically() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (model_id, revision) = build_fixture_diarize_pack(temp.path());

    let mut broker = Broker::discover(temp.path(), 0, "none", "none", None).expect("broker");
    let load_resp = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Load {
                model: model_id.clone(),
            },
        ),
        &[],
    );
    assert!(matches!(
        load_resp.response,
        Response::Ok {
            result: ResultBody::Loaded { .. }
        }
    ));

    // 3 seconds of 16 kHz mono f32le PCM.
    let pcm: Vec<u8> = (0..48_000_usize)
        .flat_map(|_| 0.0_f32.to_le_bytes())
        .collect();
    let req = RequestEnvelope::new(
        7,
        Request::Infer {
            model: model_id.clone(),
            revision: revision.clone(),
            operation: Operation::DiarizeAudio,
            input: InputMetadata {
                media_type: Some("audio/x-f32le".to_owned()),
                sample_rate: Some(16_000),
                ..InputMetadata::default()
            },
        },
    );
    let resp = broker.handle(&req, &pcm);
    let Response::Ok {
        result: ResultBody::SpeakerTurns { turns },
    } = resp.response
    else {
        panic!("expected SpeakerTurns, got {:?}", resp.response);
    };
    assert_eq!(
        turns,
        vec![
            SpeakerTurn {
                start_ms: 200,
                end_ms: 1_800,
                speaker: "SPEAKER_00".to_owned(),
            },
            SpeakerTurn {
                start_ms: 2_000,
                end_ms: 3_000,
                speaker: "SPEAKER_01".to_owned(),
            },
        ]
    );

    // Wrong sample rate fails closed.
    let bad = RequestEnvelope::new(
        8,
        Request::Infer {
            model: model_id,
            revision,
            operation: Operation::DiarizeAudio,
            input: InputMetadata {
                media_type: Some("audio/x-f32le".to_owned()),
                sample_rate: Some(48_000),
                ..InputMetadata::default()
            },
        },
    );
    assert!(matches!(
        broker.handle(&bad, &pcm).response,
        Response::Error { message, .. } if message.contains("16000 Hz")
    ));
}
