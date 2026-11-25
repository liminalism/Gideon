//! Integration tests for the native SigLIP 2 visual-finder broker worker.

use std::path::Path;

use evidence_trt::manifest::{Artifact, MANIFEST_VERSION};
use evidence_trt::{
    Broker, InputMetadata, ModelManifest, Operation, Request, RequestEnvelope, Response,
    ResultBody, RuntimeKind,
};
use sha2::{Digest, Sha256};

fn sha256(path: &Path) -> String {
    let bytes = std::fs::read(path).expect("read artifact");
    format!("{:x}", Sha256::digest(bytes))
}

fn install_fixture_embed_pack(models_dir: &Path) -> ModelManifest {
    let pack = models_dir.join("siglip2-base-patch16-384");
    let bin = pack.join("bin");
    std::fs::create_dir_all(&bin).expect("bin dir");
    let exe = Path::new(env!("CARGO_BIN_EXE_evidence-trt-embed-worker"));
    let worker_name = exe.file_name().expect("worker filename");
    let worker_rel = std::path::PathBuf::from("bin").join(worker_name);
    std::fs::copy(exe, pack.join(&worker_rel)).expect("copy worker");

    let manifest = ModelManifest {
        schema_version: MANIFEST_VERSION,
        id: "siglip2-base-patch16-384".to_owned(),
        revision: "fixture-rev-1".to_owned(),
        provider: "fixture".to_owned(),
        license: "Apache-2.0".to_owned(),
        runtime: RuntimeKind::NativeCpu,
        worker: worker_rel.clone(),
        worker_args: vec!["fixture".to_owned(), "--dim".to_owned(), "16".to_owned()],
        operations: vec![Operation::EmbedImage, Operation::EmbedText],
        estimated_vram_bytes: 512 * 1024 * 1024,
        artifacts: vec![Artifact {
            role: "worker".to_owned(),
            path: worker_rel.clone(),
            sha256: sha256(&pack.join(&worker_rel)),
        }],
    };
    std::fs::write(
        pack.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).expect("manifest json"),
    )
    .expect("write manifest");
    manifest
}

#[test]
fn cpu_only_broker_serves_embed_image_and_embed_text_and_fails_closed_on_bad_input() {
    let temp = tempfile::tempdir().expect("temp");
    let manifest = install_fixture_embed_pack(temp.path());

    // CPU-only broker (vram_budget = 0, CPU RAM budget = 4 GiB).
    let mut broker = Broker::discover_with_cpu_budget(
        temp.path(),
        0,
        4 * 1024 * 1024 * 1024,
        "none",
        "none",
        None,
    )
    .expect("discover CPU embed pack");

    let img = image::RgbImage::from_pixel(32, 32, image::Rgb([40, 120, 200]));
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png)
        .expect("encode png");

    let img_res = broker.handle(
        &RequestEnvelope::new(
            1,
            Request::Infer {
                model: manifest.id.clone(),
                revision: manifest.revision.clone(),
                operation: Operation::EmbedImage,
                input: InputMetadata {
                    media_type: Some("image/png".to_owned()),
                    ..InputMetadata::default()
                },
            },
        ),
        &png.into_inner(),
    );
    let Response::Ok {
        result: ResultBody::Embedding { vector: img_vec },
    } = img_res.response
    else {
        panic!("expected embedding body, got {img_res:?}");
    };
    assert_eq!(img_vec.len(), 16);
    let norm: f32 = img_vec.iter().map(|v| v * v).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-4, "expected unit norm, got {norm}");

    let txt_res = broker.handle(
        &RequestEnvelope::new(
            2,
            Request::Infer {
                model: manifest.id.clone(),
                revision: manifest.revision.clone(),
                operation: Operation::EmbedText,
                input: InputMetadata {
                    media_type: Some("text/plain; charset=utf-8".to_owned()),
                    ..InputMetadata::default()
                },
            },
        ),
        b"open trunk",
    );
    let Response::Ok {
        result: ResultBody::Embedding { vector: txt_vec },
    } = txt_res.response
    else {
        panic!("expected embedding body, got {txt_res:?}");
    };
    assert_eq!(txt_vec.len(), 16);

    // Empty query text and corrupt image bytes fail closed cleanly.
    assert!(matches!(
        broker
            .handle(
                &RequestEnvelope::new(
                    3,
                    Request::Infer {
                        model: manifest.id.clone(),
                        revision: manifest.revision.clone(),
                        operation: Operation::EmbedText,
                        input: InputMetadata::default(),
                    },
                ),
                b"   ",
            )
            .response,
        Response::Error { .. }
    ));
    assert!(matches!(
        broker
            .handle(
                &RequestEnvelope::new(
                    4,
                    Request::Infer {
                        model: manifest.id,
                        revision: manifest.revision,
                        operation: Operation::EmbedImage,
                        input: InputMetadata::default(),
                    },
                ),
                b"not-a-valid-image",
            )
            .response,
        Response::Error { .. }
    ));
}
