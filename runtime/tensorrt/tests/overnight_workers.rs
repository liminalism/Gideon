//! Integration tests for `evidence-trt-acoustic-worker` and
//! `evidence-trt-caption-worker` behind `Broker`.

#![allow(missing_docs)]

use std::path::{Path, PathBuf};

use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    Broker, InputMetadata, ModelManifest, Operation, Request, RequestEnvelope, Response,
    ResultBody, RuntimeKind,
};
use sha2::{Digest, Sha256};

fn sha256(path: &Path) -> String {
    let bytes = std::fs::read(path).expect("read artifact");
    format!("{:x}", Sha256::digest(&bytes))
}

fn write_fixture_pack(
    models_root: &Path,
    id: &str,
    operation: Operation,
    worker_src: &Path,
) -> String {
    let pack = models_root.join(id);
    let bin = pack.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir bin");
    let worker_name = worker_src.file_name().expect("worker name");
    let worker_dst = bin.join(worker_name);
    std::fs::copy(worker_src, &worker_dst).expect("copy worker");
    let worker_rel = format!("bin/{}", worker_name.to_string_lossy());
    let revision = "fixture-rev-1".to_owned();
    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: id.to_owned(),
        revision: revision.clone(),
        provider: "fixture".to_owned(),
        license: "Apache-2.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        operations: vec![operation],
        estimated_vram_bytes: 16 * 1024 * 1024,
        worker: PathBuf::from(&worker_rel),
        worker_args: vec!["fixture".to_owned()],
        artifacts: vec![Artifact {
            role: "worker".to_owned(),
            path: PathBuf::from(&worker_rel),
            sha256: sha256(&worker_dst),
        }],
    };
    std::fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).expect("json"),
    )
    .expect("write manifest");
    revision
}

#[test]
fn broker_serves_acoustic_events_and_vlm_captions_via_fixture_workers() {
    let temp = tempfile::tempdir().expect("temp");
    let ac_rev = write_fixture_pack(
        temp.path(),
        "acoustic-events",
        Operation::TagAudioEvents,
        Path::new(env!("CARGO_BIN_EXE_evidence-trt-acoustic-worker")),
    );
    let cap_rev = write_fixture_pack(
        temp.path(),
        "vlm-scene",
        Operation::CaptionImage,
        Path::new(env!("CARGO_BIN_EXE_evidence-trt-caption-worker")),
    );

    let mut broker = Broker::discover(temp.path(), 0, "none", "none", None).expect("broker");

    // 1 second of 16 kHz PCM with amplitude 0.25 triggers the fixture siren event.
    let pcm: Vec<u8> = vec![0.25_f32; 16_000]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    let ac_resp = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Infer {
                model: "acoustic-events".to_owned(),
                revision: ac_rev,
                operation: Operation::TagAudioEvents,
                input: InputMetadata {
                    media_type: Some("audio/x-f32le".to_owned()),
                    sample_rate: Some(16_000),
                    channels: Some(1),
                    ..InputMetadata::default()
                },
            },
        ),
        &pcm,
    );
    let Response::Ok {
        result: ResultBody::AcousticEvents { events },
    } = ac_resp.response
    else {
        panic!("expected AcousticEvents result, got {:?}", ac_resp.response);
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].label, "siren");

    // Non-empty JPEG bytes produce a bounded caption from the fixture VLM worker.
    let cap_resp = broker.handle(
        &RequestEnvelope::new(
            2,
            Request::Infer {
                model: "vlm-scene".to_owned(),
                revision: cap_rev,
                operation: Operation::CaptionImage,
                input: InputMetadata {
                    media_type: Some("image/jpeg".to_owned()),
                    prompt: Some("Describe visible features.".to_owned()),
                    ..InputMetadata::default()
                },
            },
        ),
        b"synthetic-jpeg-bytes",
    );
    let Response::Ok {
        result: ResultBody::Caption { text },
    } = cap_resp.response
    else {
        panic!("expected Caption result, got {:?}", cap_resp.response);
    };
    assert!(text.as_deref().is_some_and(|t| t.contains("sedan")));
}
