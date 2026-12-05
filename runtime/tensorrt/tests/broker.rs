#![allow(missing_docs)]

use std::fs;
use std::path::Path;

use evidence_trt::{
    Broker, InputMetadata, Operation, Request, RequestEnvelope, Response, ResultBody,
};
use serde_json::json;
use sha2::{Digest, Sha256};

fn install_pack(root: &Path, id: &str, vram: u64) {
    install_pack_with_runtime(root, id, vram, "tensor_rt");
}

fn install_pack_with_runtime(root: &Path, id: &str, vram: u64, runtime: &str) {
    let pack = root.join(id);
    fs::create_dir_all(&pack).unwrap();
    fs::write(pack.join("model.bin"), id.as_bytes()).unwrap();
    let hash = hex::encode(Sha256::digest(id.as_bytes()));
    let executable = env!("CARGO_BIN_EXE_evidence-trt-broker");
    let worker_name = if cfg!(windows) {
        "worker.exe"
    } else {
        "worker"
    };
    fs::copy(executable, pack.join(worker_name)).unwrap();
    let worker_hash = hex::encode(Sha256::digest(fs::read(pack.join(worker_name)).unwrap()));
    fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": id,
            "revision": "test-revision",
            "provider": "test",
            "license": "Apache-2.0",
            "runtime": runtime,
            "worker": worker_name,
            "worker_args": ["protocol-fixture"],
            "operations": ["embed_text"],
            "estimated_vram_bytes": vram,
            "artifacts": [
                {"role":"worker", "path":worker_name, "sha256":worker_hash},
                {"role":"model", "path":"model.bin", "sha256":hash}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
}

#[test]
fn broker_loads_workers_evicts_lru_and_forwards_typed_results() {
    let temporary = tempfile::tempdir().unwrap();
    install_pack(temporary.path(), "model-a", 700);
    install_pack(temporary.path(), "model-b", 700);
    let mut broker = Broker::discover(temporary.path(), 1_000, "test-gpu", "10", None).unwrap();

    let response = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Infer {
                model: "model-a".to_owned(),
                revision: "test-revision".to_owned(),
                operation: Operation::EmbedText,
                input: InputMetadata::default(),
            },
        ),
        b"first",
    );
    assert!(
        matches!(
            response.response,
            Response::Ok {
                result: ResultBody::Embedding { .. }
            }
        ),
        "unexpected broker response: {response:?}"
    );

    let response = broker.handle(
        &RequestEnvelope::new(
            2,
            Request::Infer {
                model: "model-b".to_owned(),
                revision: "test-revision".to_owned(),
                operation: Operation::EmbedText,
                input: InputMetadata::default(),
            },
        ),
        b"second",
    );
    assert!(matches!(response.response, Response::Ok { .. }));

    let models = broker.handle(&RequestEnvelope::new(3, Request::Models), &[]);
    let Response::Ok {
        result: ResultBody::Models { models },
    } = models.response
    else {
        panic!("models request failed");
    };
    assert!(!models.iter().find(|m| m.id == "model-a").unwrap().resident);
    assert!(models.iter().find(|m| m.id == "model-b").unwrap().resident);
}

#[test]
fn unsupported_operation_fails_without_starting_or_falling_back() {
    let temporary = tempfile::tempdir().unwrap();
    install_pack(temporary.path(), "embedder", 100);
    let mut broker = Broker::discover(temporary.path(), 1_000, "test-gpu", "10", None).unwrap();
    let response = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Infer {
                model: "embedder".to_owned(),
                revision: "test-revision".to_owned(),
                operation: Operation::CaptionImage,
                input: InputMetadata::default(),
            },
        ),
        b"image",
    );
    assert!(matches!(
        response.response,
        Response::Error { ref code, .. } if code == "unsupported_operation"
    ));
}

#[test]
fn requested_revision_must_match_the_verified_pack() {
    let temporary = tempfile::tempdir().unwrap();
    install_pack(temporary.path(), "embedder", 100);
    let mut broker = Broker::discover(temporary.path(), 1_000, "test-gpu", "10", None).unwrap();
    let response = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Infer {
                model: "embedder".to_owned(),
                revision: "another-export".to_owned(),
                operation: Operation::EmbedText,
                input: InputMetadata::default(),
            },
        ),
        b"query",
    );
    assert!(matches!(
        response.response,
        Response::Error { ref code, .. } if code == "revision_mismatch"
    ));
}

#[test]
fn cpu_only_broker_with_zero_vram_admits_native_cpu_and_refuses_gpu_packs() {
    let temporary = tempfile::tempdir().unwrap();
    install_pack(temporary.path(), "gpu-embedder", 512);
    // Also install a native_cpu pack in the same models directory.
    let cpu_pack = temporary.path().join("cpu-embedder");
    fs::create_dir_all(&cpu_pack).unwrap();
    fs::write(cpu_pack.join("model.bin"), b"cpu-embedder").unwrap();
    let hash = hex::encode(Sha256::digest(b"cpu-embedder"));
    let worker_name = if cfg!(windows) {
        "worker.exe"
    } else {
        "worker"
    };
    fs::copy(
        env!("CARGO_BIN_EXE_evidence-trt-broker"),
        cpu_pack.join(worker_name),
    )
    .unwrap();
    let worker_hash = hex::encode(Sha256::digest(
        fs::read(cpu_pack.join(worker_name)).unwrap(),
    ));
    fs::write(
        cpu_pack.join("manifest.json"),
        serde_json::to_vec_pretty(&json!({
            "schema_version": 1,
            "id": "cpu-embedder",
            "revision": "cpu-rev",
            "provider": "test",
            "license": "Apache-2.0",
            "runtime": "native_cpu",
            "worker": worker_name,
            "worker_args": ["protocol-fixture"],
            "operations": ["embed_text"],
            "estimated_vram_bytes": 1024,
            "artifacts": [
                {"role":"worker", "path":worker_name, "sha256":worker_hash},
                {"role":"model", "path":"model.bin", "sha256":hash}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let mut broker =
        Broker::discover_with_cpu_budget(temporary.path(), 0, 4096, "none", "none", None).unwrap();

    let cpu_res = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Infer {
                model: "cpu-embedder".to_owned(),
                revision: "cpu-rev".to_owned(),
                operation: Operation::EmbedText,
                input: InputMetadata::default(),
            },
        ),
        b"hello",
    );
    assert!(
        matches!(cpu_res.response, Response::Ok { .. }),
        "native_cpu pack should run with vram_budget=0: {cpu_res:?}"
    );

    let gpu_res = broker.handle(
        &RequestEnvelope::new(
            2,
            Request::Infer {
                model: "gpu-embedder".to_owned(),
                revision: "test-revision".to_owned(),
                operation: Operation::EmbedText,
                input: InputMetadata::default(),
            },
        ),
        b"hello",
    );
    assert!(
        matches!(gpu_res.response, Response::Error { ref code, .. } if code == "vram_budget"),
        "GPU pack must fail closed when vram_budget=0: {gpu_res:?}"
    );
}

fn embed(broker: &mut Broker, id: u64, model: &str) -> Response {
    broker
        .handle(
            &RequestEnvelope::new(
                id,
                Request::Infer {
                    model: model.to_owned(),
                    revision: "test-revision".to_owned(),
                    operation: Operation::EmbedText,
                    input: InputMetadata::default(),
                },
            ),
            b"text",
        )
        .response
}

#[test]
fn default_cpu_budget_grows_to_fit_the_largest_installed_cpu_pack() {
    const GIB: u64 = 1024 * 1024 * 1024;
    let temporary = tempfile::tempdir().unwrap();
    // Larger than the 4 GiB floor, like the ~4.2 GiB vlm-scene pack.
    install_pack_with_runtime(temporary.path(), "big-cpu", 5 * GIB, "native_cpu");
    install_pack_with_runtime(temporary.path(), "small-cpu", GIB, "native_cpu");

    let mut broker = Broker::discover(temporary.path(), 0, "none", "none", None).unwrap();
    let big = embed(&mut broker, 1, "big-cpu");
    assert!(matches!(big, Response::Ok { .. }), "{big:?}");
    // Both cannot be resident in 5 GiB: the small pack evicts the big one.
    let small = embed(&mut broker, 2, "small-cpu");
    assert!(matches!(small, Response::Ok { .. }), "{small:?}");
    let models = broker.handle(&RequestEnvelope::new(3, Request::Models), &[]);
    let Response::Ok {
        result: ResultBody::Models { models },
    } = models.response
    else {
        panic!("models request failed");
    };
    assert!(!models.iter().find(|m| m.id == "big-cpu").unwrap().resident);
    assert!(
        models
            .iter()
            .find(|m| m.id == "small-cpu")
            .unwrap()
            .resident
    );

    // An explicit budget is still a hard limit.
    let mut capped =
        Broker::discover_with_cpu_budget(temporary.path(), 0, 4 * GIB, "none", "none", None)
            .unwrap();
    let refused = embed(&mut capped, 4, "big-cpu");
    assert!(
        matches!(refused, Response::Error { ref code, .. } if code == "vram_budget"),
        "{refused:?}"
    );
}
