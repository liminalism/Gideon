//! Embeds the staged payload archive, safe uninstaller, flavor tag, the
//! `TensorRT` runtime lock of a download-edition payload, and
//! multi-resolution `Gideon.ico` derived from `../icon/gideon.png`.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::env;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("out dir"));

    println!("cargo:rerun-if-env-changed=GIDEON_INSTALLER_PAYLOAD");
    println!("cargo:rerun-if-env-changed=GIDEON_UNINSTALLER_PATH");
    println!("cargo:rerun-if-env-changed=GIDEON_INSTALLER_FLAVOR");
    println!("cargo:rerun-if-env-changed=GIDEON_BUILD_INSTALLER");
    println!("cargo:rerun-if-env-changed=GIDEON_TRT_LOCK");
    println!("cargo:rerun-if-env-changed=GIDEON_SPEECH_LOCK");
    println!("cargo:rerun-if-env-changed=GIDEON_VISUAL_LOCK");
    println!("cargo:rerun-if-env-changed=GIDEON_DIARIZATION_LOCK");
    println!("cargo:rerun-if-env-changed=GIDEON_ACOUSTIC_LOCK");
    println!("cargo:rerun-if-env-changed=GIDEON_CAPTION_LOCK");

    let payload_path = embedded_input(
        "GIDEON_INSTALLER_PAYLOAD",
        &manifest_dir.join("gideon-payload.7z"),
        &out_dir.join("empty-payload.7z"),
    );
    let uninstaller_path = embedded_input(
        "GIDEON_UNINSTALLER_PATH",
        &manifest_dir.join("gideon-uninstaller.exe"),
        &out_dir.join("empty-uninstaller.exe"),
    );

    // The TensorRT runtime lock of a download-edition payload, embedded so the
    // installer can say what it will fetch before it extracts anything. Empty
    // when the payload carries its runtime (or has none).
    let trt_lock_path = embedded_input(
        "GIDEON_TRT_LOCK",
        &manifest_dir.join("tensorrt-runtime-lock.json"),
        &out_dir.join("empty-tensorrt-runtime-lock.json"),
    );
    let speech_lock_path = embedded_input(
        "GIDEON_SPEECH_LOCK",
        &manifest_dir.join("speech-runtime-lock.json"),
        &out_dir.join("empty-speech-runtime-lock.json"),
    );
    let visual_lock_path = embedded_input(
        "GIDEON_VISUAL_LOCK",
        &manifest_dir.join("visual-runtime-lock.json"),
        &out_dir.join("empty-visual-runtime-lock.json"),
    );
    let diarization_lock_path = embedded_input(
        "GIDEON_DIARIZATION_LOCK",
        &manifest_dir.join("diarization-runtime-lock.json"),
        &out_dir.join("empty-diarization-runtime-lock.json"),
    );
    let acoustic_lock_path = embedded_input(
        "GIDEON_ACOUSTIC_LOCK",
        &manifest_dir.join("acoustic-runtime-lock.json"),
        &out_dir.join("empty-acoustic-runtime-lock.json"),
    );
    let caption_lock_path = embedded_input(
        "GIDEON_CAPTION_LOCK",
        &manifest_dir.join("caption-runtime-lock.json"),
        &out_dir.join("empty-caption-runtime-lock.json"),
    );

    let official_build = env::var_os("GIDEON_BUILD_INSTALLER").is_some();
    assert!(
        !(official_build && payload_path.metadata().map_or(0, |m| m.len()) == 0),
        "official installer build has no payload; run scripts/build_windows_installer.ps1"
    );
    assert!(
        !(official_build && uninstaller_path.metadata().map_or(0, |m| m.len()) == 0),
        "official installer build has no embedded uninstaller"
    );

    let flavor = env::var("GIDEON_INSTALLER_FLAVOR").unwrap_or_else(|_| "cpu".to_owned());
    println!("cargo:rustc-env=GIDEON_INSTALLER_FLAVOR={flavor}");
    println!(
        "cargo:rustc-env=GIDEON_PAYLOAD_PATH={}",
        payload_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_UNINSTALLER_PATH={}",
        uninstaller_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_TRT_LOCK_PATH={}",
        trt_lock_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_SPEECH_LOCK_PATH={}",
        speech_lock_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_VISUAL_LOCK_PATH={}",
        visual_lock_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_DIARIZATION_LOCK_PATH={}",
        diarization_lock_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_ACOUSTIC_LOCK_PATH={}",
        acoustic_lock_path.display()
    );
    println!(
        "cargo:rustc-env=GIDEON_CAPTION_LOCK_PATH={}",
        caption_lock_path.display()
    );
    println!("cargo:rerun-if-changed={}", trt_lock_path.display());
    println!("cargo:rerun-if-changed={}", speech_lock_path.display());
    println!("cargo:rerun-if-changed={}", visual_lock_path.display());
    println!("cargo:rerun-if-changed={}", diarization_lock_path.display());
    println!("cargo:rerun-if-changed={}", acoustic_lock_path.display());
    println!("cargo:rerun-if-changed={}", caption_lock_path.display());
    println!("cargo:rerun-if-changed={}", payload_path.display());
    println!("cargo:rerun-if-changed={}", uninstaller_path.display());

    let root_cargo = manifest_dir.join("../Cargo.toml");
    let version = read_root_version(&root_cargo);
    println!("cargo:rustc-env=EXPECTED_GIDEON_VERSION={version}");
    println!("cargo:rerun-if-changed={}", root_cargo.display());

    let png_source = manifest_dir.join("../icon/gideon.png");
    println!("cargo:rerun-if-changed={}", png_source.display());
    let ico_path = out_dir.join("Gideon.ico");
    build_gideon_ico(&png_source, &ico_path);
    println!("cargo:rustc-env=GIDEON_ICON_ICO={}", ico_path.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon(ico_path.to_str().expect("UTF-8 icon path"))
            .set("ProductName", "Gideon Setup")
            .set("FileDescription", "Gideon Windows Installer")
            .set("CompanyName", "Gideon contributors")
            .set("LegalCopyright", "AGPL-3.0-or-later");
        if let Err(error) = resource.compile() {
            println!("cargo:warning=installer icon not embedded: {error}");
        }
    }
}

fn embedded_input(variable: &str, local_path: &Path, empty_path: &Path) -> PathBuf {
    if let Some(path) = env::var_os(variable).map(PathBuf::from) {
        assert!(
            path.is_file(),
            "{variable} does not name a file: {}",
            path.display()
        );
        return path;
    }
    if local_path.is_file() {
        return local_path.to_path_buf();
    }
    fs::write(empty_path, []).expect("write empty development embed");
    empty_path.to_path_buf()
}

fn read_root_version(path: &Path) -> String {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()));
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if in_package
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some((_, value)) = rest.split_once('=')
        {
            return value.trim().trim_matches('"').to_owned();
        }
    }
    panic!("no [package] version found in {}", path.display());
}

fn build_gideon_ico(source_png: &Path, out_ico: &Path) {
    let file = File::open(source_png)
        .unwrap_or_else(|error| panic!("open {}: {error}", source_png.display()));
    let image = ico::IconImage::read_png(BufReader::new(file))
        .unwrap_or_else(|error| panic!("decode {}: {error}", source_png.display()));
    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for size in [16_u32, 32, 48, 64, 128, 256] {
        let resized = downscale_nearest_box(&image, size);
        let entry = if size >= 256 {
            ico::IconDirEntry::encode_as_png(&resized)
        } else {
            ico::IconDirEntry::encode_as_bmp(&resized)
        }
        .expect("encode ico entry");
        dir.add_entry(entry);
    }
    let out = File::create(out_ico).expect("create Gideon.ico");
    dir.write(BufWriter::new(out)).expect("write Gideon.ico");
}

fn downscale_nearest_box(source: &ico::IconImage, edge: u32) -> ico::IconImage {
    let src_w = source.width() as usize;
    let src_h = source.height() as usize;
    let data = source.rgba_data();
    let dst = edge as usize;
    let mut out = vec![0_u8; dst * dst * 4];
    for y in 0..dst {
        let y0 = (y * src_h) / dst;
        let y1 = (((y + 1) * src_h) / dst).max(y0 + 1).min(src_h);
        for x in 0..dst {
            let x0 = (x * src_w) / dst;
            let x1 = (((x + 1) * src_w) / dst).max(x0 + 1).min(src_w);
            let mut acc = [0_u64; 4];
            let mut count = 0_u64;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let idx = (sy * src_w + sx) * 4;
                    let a = u64::from(data[idx + 3]);
                    acc[0] += u64::from(data[idx]) * a;
                    acc[1] += u64::from(data[idx + 1]) * a;
                    acc[2] += u64::from(data[idx + 2]) * a;
                    acc[3] += a;
                    count += 1;
                }
            }
            let out_idx = (y * dst + x) * 4;
            let alpha_sum = acc[3];
            if alpha_sum > 0 && count > 0 {
                out[out_idx] = (acc[0] / alpha_sum).min(255) as u8;
                out[out_idx + 1] = (acc[1] / alpha_sum).min(255) as u8;
                out[out_idx + 2] = (acc[2] / alpha_sum).min(255) as u8;
                out[out_idx + 3] = (alpha_sum / count).min(255) as u8;
            }
        }
    }
    ico::IconImage::from_rgba_data(edge, edge, out)
}
