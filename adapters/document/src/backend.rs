//! Packaged Lege OCR process boundary and embedded CPU OCR.

use std::path::{Path, PathBuf};
use std::process::Command;

use image::{GrayImage, ImageReader};
use lege_ocr::engine::default_engine;
use lege_ocr::types::OcrLineResult;

use crate::docir::{
    Document, Page, Point, ProcessingManifest, RecognitionConfidence, Region, RegionConfidence,
    RegionContent, SCHEMA_NAME, SCHEMA_VERSION, SchemaIdentity, SourceIdentity, TextBlock,
    TextEvidence, TextLine,
};
use crate::{Error, Result};

/// Something that turns an untouched PDF into canonical DocIR.
pub trait DocumentBackend {
    /// Process `original`, retaining all artifacts in `artifacts`.
    fn process(&self, original: &Path, artifacts: &Path) -> Result<(PathBuf, Document)>;
}

/// Runs the separately packaged `lege-ocr` product.
#[derive(Debug, Clone)]
pub struct LegeOcrCliBackend {
    /// Executable name or path.
    pub bin: PathBuf,
    /// Optional packaged TensorRT OCR root.
    pub tensorrt_root: Option<PathBuf>,
}

/// Runs Lege with its explicit Evidence-broker OCR provider.
#[derive(Debug, Clone)]
pub struct BrokeredLegeOcrCliBackend {
    /// Packaged Lege CLI.
    pub bin: PathBuf,
    /// Lege-protocol-to-Evidence bridge executable.
    pub bridge: PathBuf,
    /// Current-user broker endpoint.
    pub endpoint: String,
    /// Installed OCR model identifier.
    pub model: String,
    /// Immutable model revision.
    pub revision: String,
}

/// Embedded, provider-neutral CPU OCR for PDFs and standalone images.
///
/// The backend rasterizes PDF pages with `exprim`, decodes standalone JPEG,
/// PNG, and TIFF images with the `image` crate, and recognizes text with the
/// `lege-ocr` engine selected for the host platform (Windows OCR on Windows,
/// Paddle/wgpu or Tesseract elsewhere). No NVIDIA runtime is required.
#[derive(Debug, Clone)]
pub struct CpuOcrBackend {
    /// Language hint passed to the OCR engine (for example `"eng"`).
    pub language: String,
    /// Rasterization resolution for PDF pages.
    pub dpi: u32,
    /// Optional 1-based PDF page numbers; empty processes every page.
    pub pages: Vec<u32>,
}

impl Default for CpuOcrBackend {
    fn default() -> Self {
        Self {
            language: "eng".to_owned(),
            dpi: 300,
            pages: Vec::new(),
        }
    }
}

impl Default for LegeOcrCliBackend {
    fn default() -> Self {
        Self {
            bin: PathBuf::from("lege-ocr"),
            tensorrt_root: None,
        }
    }
}

impl CpuOcrBackend {
    /// Process `original` while reporting `(completed, total)` page progress.
    ///
    /// PDFs are opened with `exprim`; standalone JPEG, PNG, and TIFF files are
    /// decoded with `image`. The canonical `.lege.json` artifact is written
    /// inside `artifacts` and returned with the in-memory document.
    pub fn process_with_progress<F>(
        &self,
        original: &Path,
        artifacts: &Path,
        mut progress: F,
    ) -> Result<(PathBuf, Document)>
    where
        F: FnMut(u32, u32),
    {
        std::fs::create_dir_all(artifacts)?;
        let extension = extension(original);
        let pages = match extension.as_str() {
            "pdf" => self.process_pdf(original, &mut progress)?,
            "jpg" | "jpeg" | "png" | "tif" | "tiff" => {
                self.process_image(original, &mut progress)?
            }
            other => {
                return Err(Error::Backend(format!(
                    "unsupported document extension `{other}` for {}",
                    original.display()
                )));
            }
        };
        let document = document_for(original, pages, &self.language, self.dpi, &self.pages)?;
        let path = artifact_path(artifacts, original);
        std::fs::write(&path, serde_json::to_vec_pretty(&document)?)?;
        Ok((path, document))
    }

    /// OCR every selected page of a PDF, keeping skipped pages as empty DocIR
    /// pages so one-based page numbers remain aligned with the original.
    fn process_pdf<F>(&self, original: &Path, progress: &mut F) -> Result<Vec<Page>>
    where
        F: FnMut(u32, u32),
    {
        let session = exprim::RenderSession::open_path(original, None).map_err(|error| {
            Error::Backend(format!("could not open PDF {}: {error}", original.display()))
        })?;
        let page_count = session.page_count();
        let selected = selected_pages(page_count, &self.pages);
        if !self.pages.is_empty() && selected.is_empty() {
            return Err(Error::Backend(format!(
                "none of the requested pages {:?} exist in a {page_count}-page PDF",
                self.pages
            )));
        }
        let total = selected.len() as u32;
        let engine = default_engine();
        let mut pages = Vec::with_capacity(page_count as usize);
        let mut completed = 0_u32;
        for page_number in 1..=page_count {
            let index = page_number - 1;
            if !selected.contains(&page_number) {
                pages.push(Page {
                    index,
                    width: None,
                    height: None,
                    regions: Vec::new(),
                });
                continue;
            }
            let zero_based = index;
            let geometry = session.page_geometry(zero_based).map_err(|error| {
                Error::Backend(format!("could not read geometry of page {page_number}: {error}"))
            })?;
            let width = target_width(geometry.display_width(), self.dpi);
            let aspect =
                (geometry.display_height() / geometry.display_width().max(1.0)).clamp(0.05, 8.0);
            let height = ((f64::from(width) * aspect).round() as u32).clamp(1, 20_000);
            let compiled = session.compile(zero_based).map_err(|error| {
                Error::Backend(format!("could not compile page {page_number}: {error}"))
            })?;
            let plane = session
                .render(&compiled, &exprim::RasterProduct::rgb8(width, height))
                .map_err(|error| {
                    Error::Backend(format!("could not render page {page_number}: {error}"))
                })?;
            let gray = plane_to_gray(&plane, width, height)?;
            let lines = engine.ocr_page(&gray, &self.language).map_err(|error| {
                Error::Backend(format!("OCR failed on page {page_number}: {error}"))
            })?;
            pages.push(Page {
                index,
                width: Some(width),
                height: Some(height),
                regions: regions_from_lines(page_number, &lines),
            });
            completed += 1;
            progress(completed, total);
        }
        Ok(pages)
    }

    /// OCR one or more decoded standalone image frames.
    fn process_image<F>(&self, original: &Path, progress: &mut F) -> Result<Vec<Page>>
    where
        F: FnMut(u32, u32),
    {
        let frames = decode_frames(original)?;
        let total = frames.len() as u32;
        let engine = default_engine();
        let mut pages = Vec::with_capacity(frames.len());
        for (index, gray) in frames.into_iter().enumerate() {
            let (width, height) = gray.dimensions();
            let page_number = index as u32 + 1;
            let lines = engine.ocr_page(&gray, &self.language).map_err(|error| {
                Error::Backend(format!(
                    "OCR failed on image page {page_number} of {}: {error}",
                    original.display()
                ))
            })?;
            pages.push(Page {
                index: index as u32,
                width: Some(width),
                height: Some(height),
                regions: regions_from_lines(page_number, &lines),
            });
            progress(page_number, total);
        }
        Ok(pages)
    }
}

impl DocumentBackend for CpuOcrBackend {
    fn process(&self, original: &Path, artifacts: &Path) -> Result<(PathBuf, Document)> {
        self.process_with_progress(original, artifacts, |_, _| {})
    }
}

impl DocumentBackend for LegeOcrCliBackend {
    fn process(&self, original: &Path, artifacts: &Path) -> Result<(PathBuf, Document)> {
        std::fs::create_dir_all(artifacts)?;
        let mut command = Command::new(&self.bin);
        command
            .arg("batch")
            .arg(original)
            .arg("--output")
            .arg(artifacts)
            .arg("--profile")
            .arg("search")
            .arg("--backend")
            .arg("tensorrt-paddle")
            .arg("--format")
            .arg("json")
            .arg("--workers")
            .arg("1")
            .arg("--on-error")
            .arg("stop");
        if let Some(root) = &self.tensorrt_root {
            command.arg("--tensorrt-ocr-root").arg(root);
        }
        let output = command.output().map_err(|error| {
            Error::Backend(format!("could not run `{}`: {error}", self.bin.display()))
        })?;
        if !output.status.success() {
            return Err(Error::Backend(format!(
                "`{}` exited with {}: {}",
                self.bin.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let candidates = docir_files(artifacts)?;
        if candidates.len() != 1 {
            return Err(Error::Backend(format!(
                "expected one .lege.json artifact below {}, found {}",
                artifacts.display(),
                candidates.len()
            )));
        }
        let path = candidates.into_iter().next().expect("length checked");
        let document = Document::read(&path)?;
        Ok((path, document))
    }
}

impl DocumentBackend for BrokeredLegeOcrCliBackend {
    fn process(&self, original: &Path, artifacts: &Path) -> Result<(PathBuf, Document)> {
        std::fs::create_dir_all(artifacts)?;
        let output = Command::new(&self.bin)
            .arg("batch")
            .arg(original)
            .arg("--output")
            .arg(artifacts)
            .arg("--profile")
            .arg("search")
            .arg("--backend")
            .arg("brokered-tensorrt")
            .arg("--broker-bridge")
            .arg(&self.bridge)
            .arg("--broker-endpoint")
            .arg(&self.endpoint)
            .arg("--broker-model")
            .arg(&self.model)
            .arg("--broker-revision")
            .arg(&self.revision)
            .arg("--format")
            .arg("json")
            .arg("--resume")
            .arg("--workers")
            .arg("1")
            .arg("--on-error")
            .arg("stop")
            .output()
            .map_err(|error| {
                Error::Backend(format!("could not run `{}`: {error}", self.bin.display()))
            })?;
        if !output.status.success() {
            return Err(Error::Backend(format!(
                "`{}` exited with {}: {}",
                self.bin.display(),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        read_single_docir(artifacts)
    }
}

fn read_single_docir(artifacts: &Path) -> Result<(PathBuf, Document)> {
    let candidates = docir_files(artifacts)?;
    if candidates.len() != 1 {
        return Err(Error::Backend(format!(
            "expected one .lege.json artifact below {}, found {}",
            artifacts.display(),
            candidates.len()
        )));
    }
    let path = candidates.into_iter().next().expect("length checked");
    let document = Document::read(&path)?;
    Ok((path, document))
}

fn docir_files(root: &Path) -> Result<Vec<PathBuf>> {
    let mut pending = vec![root.to_path_buf()];
    let mut matches = Vec::new();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                pending.push(path);
            } else if path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".lege.json"))
            {
                matches.push(path);
            }
        }
    }
    matches.sort();
    Ok(matches)
}

/// Resolve the requested 1-based pages against `page_count`.
fn selected_pages(page_count: u32, requested: &[u32]) -> Vec<u32> {
    if page_count == 0 {
        return Vec::new();
    }
    if requested.is_empty() {
        return (1..=page_count).collect();
    }
    let mut selected = Vec::new();
    for &page in requested {
        if page >= 1 && page <= page_count && !selected.contains(&page) {
            selected.push(page);
        }
    }
    selected
}

/// Target raster width in pixels for one PDF page.
fn target_width(page_width_points: f64, dpi: u32) -> u32 {
    let fallback = (f64::from(dpi) * 8.5).round() as u32;
    let computed = if page_width_points.is_finite() && page_width_points > 0.0 {
        ((page_width_points / 72.0) * f64::from(dpi)).round() as u32
    } else {
        fallback
    };
    computed.clamp(600, 3600)
}

/// Convert an `exprim` RGB or grayscale raster into an 8-bit luma image.
fn plane_to_gray(plane: &exprim::RasterPlane, width: u32, height: u32) -> Result<GrayImage> {
    let (stride, bytes, channels) = match plane {
        exprim::RasterPlane::Rgb8(surface) => (surface.stride, surface.as_bytes(), 3_usize),
        exprim::RasterPlane::Gray8(surface) => (surface.stride, &surface.pixels[..], 1_usize),
    };
    let row_len = width as usize * channels;
    let mut pixels = Vec::with_capacity(width as usize * height as usize);
    for row in 0..height as usize {
        let start = row * stride;
        let end = start + row_len;
        if end > bytes.len() {
            return Err(Error::Backend(
                "rendered raster row falls outside the surface".to_owned(),
            ));
        }
        for chunk in bytes[start..end].chunks_exact(channels) {
            let luma = if channels == 3 {
                ((u32::from(chunk[0]) * 299
                    + u32::from(chunk[1]) * 587
                    + u32::from(chunk[2]) * 114)
                    / 1000) as u8
            } else {
                chunk[0]
            };
            pixels.push(luma);
        }
    }
    GrayImage::from_raw(width, height, pixels)
        .ok_or_else(|| Error::Backend("rendered raster dimensions are invalid".to_owned()))
}

/// Decode a standalone image into one luma frame per decodable page.
fn decode_frames(path: &Path) -> Result<Vec<GrayImage>> {
    let reader = ImageReader::open(path)?.with_guessed_format().map_err(|error| {
        Error::Backend(format!("could not sniff image {}: {error}", path.display()))
    })?;
    let image = reader.decode().map_err(|error| {
        Error::Backend(format!("could not decode image {}: {error}", path.display()))
    })?;
    Ok(vec![image.into_luma8()])
}

/// Convert recognized OCR lines into DocIR text regions with page-space boxes.
fn regions_from_lines(page_number: u32, lines: &[OcrLineResult]) -> Vec<Region> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(ordinal, line)| {
            let text = line.text.trim();
            if text.is_empty() {
                return None;
            }
            let polygon = polygon_from_bbox(line.bbox_highres);
            Some(Region {
                id: format!("p{page_number:06}-r{:04}", ordinal + 1),
                polygon,
                confidence: RegionConfidence {
                    recognition: line.confidence,
                },
                content: RegionContent::Text(TextBlock {
                    lines: vec![TextLine {
                        text: TextEvidence {
                            raw: text.to_owned(),
                        },
                        confidence: RecognitionConfidence {
                            mean_token: line.confidence,
                        },
                    }],
                }),
            })
        })
        .collect()
}

/// Four page-space corners from an OCR bounding box.
///
/// Lege reports `bbox_highres` as `[x0, y0, x1, y1]`; taking component minima
/// and maxima also keeps degenerate or reversed boxes well formed.
fn polygon_from_bbox(bbox: [u32; 4]) -> Vec<Point> {
    let [a, b, c, d] = bbox;
    let left = a.min(c) as f32;
    let top = b.min(d) as f32;
    let right = a.max(c) as f32;
    let bottom = b.max(d) as f32;
    vec![
        Point { x: left, y: top },
        Point {
            x: right,
            y: top,
        },
        Point {
            x: right,
            y: bottom,
        },
        Point {
            x: left,
            y: bottom,
        },
    ]
}

/// Assemble canonical DocIR for one processed original.
fn document_for(
    original: &Path,
    pages: Vec<Page>,
    language: &str,
    dpi: u32,
    requested_pages: &[u32],
) -> Result<Document> {
    let byte_len = std::fs::metadata(original)?.len();
    let configuration = format!("cpu-ocr language={language} dpi={dpi} pages={requested_pages:?}");
    Ok(Document {
        schema: SchemaIdentity {
            name: SCHEMA_NAME.to_owned(),
            version: SCHEMA_VERSION,
        },
        source: SourceIdentity {
            path: original.to_string_lossy().into_owned(),
            content_hash: file_hash(original)?,
            byte_len,
            mime_type: media_type(original).to_owned(),
        },
        pages,
        processing: ProcessingManifest {
            pipeline_version: format!("evidence-document-cpu-ocr-{}", env!("CARGO_PKG_VERSION")),
            configuration_hash: format!(
                "blake3:{}",
                blake3::hash(configuration.as_bytes()).to_hex()
            ),
        },
    })
}

/// Streaming BLAKE3 fingerprint in the canonical DocIR form.
fn file_hash(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

/// Lowercase extension without the leading dot.
fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Media type recorded on the DocIR source identity.
fn media_type(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "pdf" => "application/pdf",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "tif" | "tiff" => "image/tiff",
        _ => "application/octet-stream",
    }
}

/// Canonical artifact path for the processed original.
fn artifact_path(artifacts: &Path, original: &Path) -> PathBuf {
    let stem = original
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("document");
    artifacts.join(format!("{stem}.lege.json"))
}

#[cfg(test)]
#[allow(missing_docs)]
mod tests {
    use super::*;
    use crate::DocumentIdentity;
    use crate::map::document_to_batch;
    use evidence_adapter_protocol::AdapterProfile;
    use gideon::{CaseId, SourceKind, TemporalRelation};
    use image::Luma;
    use tempfile::TempDir;

    fn backend() -> CpuOcrBackend {
        CpuOcrBackend {
            language: "eng".to_owned(),
            dpi: 200,
            pages: Vec::new(),
        }
    }

    #[test]
    fn page_filter_keeps_only_requested_existing_pages() {
        assert_eq!(selected_pages(3, &[2]), vec![2]);
        assert_eq!(selected_pages(3, &[]), vec![1, 2, 3]);
        assert_eq!(selected_pages(3, &[3, 1, 3, 9]), vec![3, 1]);
        assert!(selected_pages(0, &[1]).is_empty());
    }

    #[test]
    fn cpu_ocr_regions_map_to_segments_with_page_numbers_and_boxes() {
        let directory = TempDir::new().unwrap();
        let original = directory.path().join("scan.png");
        std::fs::write(&original, b"untouched-image").unwrap();
        let document = Document {
            schema: SchemaIdentity {
                name: SCHEMA_NAME.to_owned(),
                version: SCHEMA_VERSION,
            },
            source: SourceIdentity {
                path: original.to_string_lossy().into_owned(),
                content_hash: format!("blake3:{}", blake3::hash(b"untouched-image").to_hex()),
                byte_len: 15,
                mime_type: "image/png".to_owned(),
            },
            pages: vec![
                Page {
                    index: 0,
                    width: Some(100),
                    height: Some(100),
                    regions: Vec::new(),
                },
                Page {
                    index: 1,
                    width: Some(100),
                    height: Some(100),
                    regions: vec![Region {
                        id: "p000002-r0001".to_owned(),
                        polygon: vec![
                            Point { x: 10.0, y: 20.0 },
                            Point { x: 60.0, y: 20.0 },
                            Point { x: 60.0, y: 50.0 },
                            Point { x: 10.0, y: 50.0 },
                        ],
                        confidence: RegionConfidence {
                            recognition: Some(0.9),
                        },
                        content: RegionContent::Text(TextBlock {
                            lines: vec![TextLine {
                                text: TextEvidence {
                                    raw: "CPU OCR line".to_owned(),
                                },
                                confidence: RecognitionConfidence {
                                    mean_token: Some(0.9),
                                },
                            }],
                        }),
                    }],
                },
            ],
            processing: ProcessingManifest {
                pipeline_version: "test".to_owned(),
                configuration_hash: "blake3:test".to_owned(),
            },
        };
        let identity = DocumentIdentity {
            case_id: CaseId("case-1".to_owned()),
            production_id: "production-1".to_owned(),
            source_id: "source-scan".to_owned(),
            logical_name: "scan.png".to_owned(),
            temporal_relation: TemporalRelation::Unknown,
        };
        let batch = document_to_batch(&identity, &original, &document).unwrap();
        let source = &batch.sources[0];
        assert_eq!(source.media_type, "image/png");
        assert_eq!(source.source_kind, SourceKind::ImageSet);
        assert_eq!(source.segments.len(), 1);
        let segment = &source.segments[0];
        assert_eq!(segment.page, Some(2));
        assert_eq!(segment.bounding_box, Some([10.0, 20.0, 50.0, 30.0]));
        assert_eq!(segment.content[0].text, "CPU OCR line");
    }

    #[test]
    fn standalone_png_is_ocrd_and_retained_as_docir() {
        let directory = TempDir::new().unwrap();
        let original = directory.path().join("page.png");
        let image = GrayImage::from_pixel(48, 24, Luma([255]));
        image.save(&original).unwrap();
        let artifacts = directory.path().join("artifacts");
        let (path, document) = backend().process(&original, &artifacts).unwrap();
        assert_eq!(path, artifacts.join("page.lege.json"));
        let reread = Document::read(&path).unwrap();
        assert_eq!(reread.schema.name, SCHEMA_NAME);
        assert_eq!(reread.source.mime_type, "image/png");
        assert_eq!(reread.pages.len(), 1);
        assert_eq!(reread.pages[0].width, Some(48));
        assert_eq!(reread.pages[0].height, Some(24));
        assert_eq!(document.pages.len(), 1);
    }

    #[test]
    fn cpu_ocr_profile_round_trips_through_json() {
        let profile = AdapterProfile::DocumentCpuOcr {
            language: "eng".to_owned(),
            dpi: 300,
            pages: vec![2],
        };
        let json = serde_json::to_value(&profile).unwrap();
        assert_eq!(json["modality"], "document_cpu_ocr");
        assert_eq!(json["language"], "eng");
        assert_eq!(json["dpi"], 300);
        assert_eq!(json["pages"], serde_json::json!([2]));
        let decoded: AdapterProfile = serde_json::from_value(json).unwrap();
        assert_eq!(decoded, profile);
    }
}
