//! Native CPU `sherpa-onnx` (`parakeet-tdt-0.6b-v3`) speech pack integration tests.

#![allow(missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};

use evidence_trt::{
    Broker, InputMetadata, ModelManifest, Operation, Request, RequestEnvelope, Response,
    ResultBody, RuntimeKind,
};
use serde_json::json;
use sha2::{Digest, Sha256};

const RATE: u32 = 16_000;

fn worker_name() -> &'static str {
    if cfg!(windows) {
        "evidence-trt-speech-worker.exe"
    } else {
        "evidence-trt-speech-worker"
    }
}

fn hash(path: &Path) -> String {
    hex::encode(Sha256::digest(fs::read(path).unwrap()))
}

fn install_fixture_pack(models: &Path) {
    let pack = models.join("parakeet-tdt-0.6b-v3");
    fs::create_dir_all(pack.join("bin")).unwrap();
    fs::create_dir_all(pack.join("models")).unwrap();
    fs::create_dir_all(pack.join("runtime")).unwrap();

    for name in [
        "encoder.int8.onnx",
        "decoder.int8.onnx",
        "joiner.int8.onnx",
        "tokens.txt",
    ] {
        fs::write(pack.join("models").join(name), name.as_bytes()).unwrap();
    }

    let worker = Path::new("bin").join(worker_name());
    let engine = Path::new("bin").join(if cfg!(windows) {
        "sherpa-fixture.exe"
    } else {
        "sherpa-fixture"
    });
    for relative in [&worker, &engine] {
        fs::copy(
            env!("CARGO_BIN_EXE_evidence-trt-speech-worker"),
            pack.join(relative),
        )
        .unwrap();
    }
    let artifacts = [
        (worker.clone(), "worker"),
        (engine.clone(), "native_worker"),
        (PathBuf::from("models/encoder.int8.onnx"), "encoder"),
        (PathBuf::from("models/decoder.int8.onnx"), "decoder"),
        (PathBuf::from("models/joiner.int8.onnx"), "joiner"),
        (PathBuf::from("models/tokens.txt"), "tokens"),
    ]
    .into_iter()
    .map(|(path, role)| {
        json!({
            "role": role,
            "path": path.to_string_lossy().replace('\\', "/"),
            "sha256": hash(&pack.join(&path))
        })
    })
    .collect::<Vec<_>>();

    fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "parakeet-tdt-0.6b-v3",
            "revision": "fixture-rev",
            "provider": "NVIDIA/sherpa-onnx",
            "license": "CC-BY-4.0 / Apache-2.0",
            "runtime": "native_cpu",
            "worker": worker.to_string_lossy().replace('\\', "/"),
            "worker_args": [
                "serve",
                "--engine", engine.to_string_lossy().replace('\\', "/"),
                "--engine-arg", "speech-fixture",
                "--encoder", "models/encoder.int8.onnx",
                "--decoder", "models/decoder.int8.onnx",
                "--joiner", "models/joiner.int8.onnx",
                "--tokens", "models/tokens.txt",
                "--runtime-dir", "runtime"
            ],
            "operations": ["transcribe_audio"],
            "estimated_vram_bytes": 1024,
            "artifacts": artifacts
        }))
        .unwrap(),
    )
    .unwrap();
}

fn pcm(seconds: u32) -> Vec<u8> {
    (0..RATE * seconds)
        .flat_map(|index| {
            let phase = f64::from(index) / f64::from(RATE);
            #[allow(clippy::cast_possible_truncation, reason = "test tone")]
            let sample = (phase * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.25;
            sample.to_le_bytes()
        })
        .collect()
}

fn infer(language: Option<&str>) -> Request {
    Request::Infer {
        model: "parakeet-tdt-0.6b-v3".to_owned(),
        revision: "fixture-rev".to_owned(),
        operation: Operation::TranscribeAudio,
        input: InputMetadata {
            media_type: Some("audio/x-f32le".to_owned()),
            sample_rate: Some(RATE),
            channels: Some(1),
            language: language.map(str::to_owned),
            ..InputMetadata::default()
        },
    }
}

#[test]
fn speech_pack_runs_on_cpu_only_broker_for_english_and_spanish() {
    let temporary = tempfile::tempdir().unwrap();
    install_fixture_pack(temporary.path());
    let manifest = ModelManifest::read(&temporary.path().join("parakeet-tdt-0.6b-v3")).unwrap();
    assert_eq!(manifest.runtime, RuntimeKind::NativeCpu);
    assert_eq!(manifest.operations, vec![Operation::TranscribeAudio]);

    // vram_budget = 0 proves CPU-only hosts admit and run the speech pack.
    let mut broker = Broker::discover(temporary.path(), 0, "none", "none", None).unwrap();
    for (id, lang) in [(1, Some("en")), (2, Some("es")), (3, Some("auto"))] {
        let response = broker.handle(&RequestEnvelope::new(id, infer(lang)), &pcm(2));
        let Response::Ok {
            result: ResultBody::Transcript { segments },
        } = response.response
        else {
            panic!("unexpected transcription response for {lang:?}: {response:?}");
        };
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Fixture speech.");
        assert_eq!(segments[0].words.len(), 2);
        assert_eq!(segments[0].words[0].text, "Fixture");
        assert_eq!(segments[0].words[1].text, "speech.");
        assert!(segments[0].speaker.is_none());
        assert!(segments[0].confidence.is_none());
    }
}

#[test]
fn unsupported_language_and_wrong_sample_rate_fail_closed() {
    let temporary = tempfile::tempdir().unwrap();
    install_fixture_pack(temporary.path());
    let mut broker = Broker::discover(temporary.path(), 0, "none", "none", None).unwrap();

    let response = broker.handle(&RequestEnvelope::new(1, infer(Some("ja"))), &pcm(1));
    assert!(
        matches!(
            response.response,
            Response::Error { ref code, ref message }
                if code == "worker_failure" && message.contains("unsupported_language")
        ),
        "unexpected response: {response:?}"
    );

    let wrong_rate = Request::Infer {
        model: "parakeet-tdt-0.6b-v3".to_owned(),
        revision: "fixture-rev".to_owned(),
        operation: Operation::TranscribeAudio,
        input: InputMetadata {
            media_type: Some("audio/x-f32le".to_owned()),
            sample_rate: Some(48_000),
            channels: Some(1),
            ..InputMetadata::default()
        },
    };
    let response = broker.handle(&RequestEnvelope::new(2, wrong_rate), &pcm(1));
    assert!(matches!(
        response.response,
        Response::Error { ref message, .. } if message.contains("invalid_input")
    ));
}

#[test]
fn whisper_multilingual_pack_runs_on_cpu_for_non_european_and_spanish() {
    let temporary = tempfile::tempdir().unwrap();
    let pack = temporary.path().join("whisper-multilingual");
    fs::create_dir_all(pack.join("bin")).unwrap();
    fs::create_dir_all(pack.join("models")).unwrap();
    fs::create_dir_all(pack.join("runtime")).unwrap();

    for name in ["encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"] {
        fs::write(pack.join("models").join(name), name.as_bytes()).unwrap();
    }
    let worker = Path::new("bin").join(worker_name());
    let engine = Path::new("bin").join(if cfg!(windows) {
        "sherpa-fixture.exe"
    } else {
        "sherpa-fixture"
    });
    for relative in [&worker, &engine] {
        fs::copy(
            env!("CARGO_BIN_EXE_evidence-trt-speech-worker"),
            pack.join(relative),
        )
        .unwrap();
    }
    let artifacts = [
        (worker.clone(), "worker"),
        (engine.clone(), "native_worker"),
        (PathBuf::from("models/encoder.int8.onnx"), "encoder"),
        (PathBuf::from("models/decoder.int8.onnx"), "decoder"),
        (PathBuf::from("models/tokens.txt"), "tokens"),
    ]
    .into_iter()
    .map(|(path, role)| {
        json!({
            "role": role,
            "path": path.to_string_lossy().replace('\\', "/"),
            "sha256": hash(&pack.join(&path))
        })
    })
    .collect::<Vec<_>>();
    fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "whisper-multilingual",
            "revision": "whisper-fixture-rev",
            "provider": "OpenAI/sherpa-onnx",
            "license": "MIT / Apache-2.0",
            "runtime": "native_cpu",
            "worker": worker.to_string_lossy().replace('\\', "/"),
            "worker_args": [
                "serve",
                "--model-kind", "whisper",
                "--engine", engine.to_string_lossy().replace('\\', "/"),
                "--engine-arg", "speech-fixture",
                "--encoder", "models/encoder.int8.onnx",
                "--decoder", "models/decoder.int8.onnx",
                "--tokens", "models/tokens.txt",
                "--runtime-dir", "runtime"
            ],
            "operations": ["transcribe_audio"],
            "estimated_vram_bytes": 1024,
            "artifacts": artifacts
        }))
        .unwrap(),
    )
    .unwrap();

    let mut broker = Broker::discover(temporary.path(), 0, "none", "none", None).unwrap();
    for (id, lang) in [
        (1, Some("es")),
        (2, Some("zh")),
        (3, Some("ar")),
        (4, Some("vi")),
        (5, Some("auto")),
    ] {
        let req = Request::Infer {
            model: "whisper-multilingual".to_owned(),
            revision: "whisper-fixture-rev".to_owned(),
            operation: Operation::TranscribeAudio,
            input: InputMetadata {
                media_type: Some("audio/x-f32le".to_owned()),
                sample_rate: Some(RATE),
                channels: Some(1),
                language: lang.map(str::to_owned),
                ..InputMetadata::default()
            },
        };
        let response = broker.handle(&RequestEnvelope::new(id, req), &pcm(2));
        let Response::Ok {
            result: ResultBody::Transcript { segments },
        } = response.response
        else {
            panic!("unexpected whisper response for {lang:?}: {response:?}");
        };
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].text, "Fixture speech.");
    }
}
