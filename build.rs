//! Derives the program icon for the target platform from `icon/gideon.png`.
//!
//! The one committed artwork is the source of truth; every size a platform
//! asks for is resampled from it here, at compile time, into `OUT_DIR`:
//!
//! - Windows: a multi-resolution `gideon.ico` (16–256 px) compiled into the
//!   desktop shell (`gideon-desktop`) as icon resource 1, plus the version-info
//!   block Explorer shows; the CLI gets the version block without the icon.
//!   The desktop shell also loads resource 1 for its title bar and taskbar.
//! - Linux and other Unix desktops: `icons/<N>x<N>/gideon.png` for the
//!   freedesktop hicolor theme (installed by `scripts/install_linux.sh`), and
//!   a raw RGBA `gideon-window.rgba` the desktop shell hands to X11.
//! - macOS: `Gideon.iconset/`, the layout `iconutil` turns into `Gideon.icns`
//!   (done by `scripts/bundle_macos.sh`).
//!
//! Every size carries a thin light outline around the mark. The artwork is a
//! black emblem on transparency, which all but disappears on a dark taskbar,
//! dock or title bar; the outline keeps it legible there and is invisible on
//! light ones. It is drawn per size, about 1/40 of the edge and never under
//! one pixel, because an outline drawn once at full size would shrink to
//! nothing at 16 px.
//!
//! The resampler is an exact area average: each output pixel is the
//! coverage-weighted mean of the source pixels under it. For downscaling a
//! flat, high-contrast mark from ~1250 px that is as good as a windowed
//! filter and needs no image-processing dependency.

// Pixel arithmetic: every value is an image edge or coordinate of at most a
// few thousand, exact in f32/f64 and never negative, and byte conversion is
// clamped first. Checked conversions would only obscure the resampler.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::env;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const SOURCE: &str = "icon/gideon.png";

/// The outline's colour (straight RGB) and width as a fraction of the icon
/// edge, floored at one output pixel.
const OUTLINE_RGB: [u8; 3] = [0xFF, 0xFF, 0xFF];
const OUTLINE_FRACTION: f32 = 1.0 / 40.0;
const OUTLINE_MIN_PX: f32 = 1.0;
/// Source alpha at or above this counts as the mark when measuring distance.
const MARK_ALPHA: u8 = 128;

/// Every size Windows draws an application icon at, across 100–200 % scaling
/// (title bar, taskbar, Alt+Tab, Explorer's views up to "extra large").
const WINDOWS_SIZES: &[u32] = &[16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
/// The hicolor theme's conventional application sizes.
const HICOLOR_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256, 512];
/// The edge of the window icon handed to X11 (`_NET_WM_ICON`); the window
/// manager scales it, so one generous size covers title bars and switchers.
const X11_WINDOW_ICON: u32 = 128;
/// macOS iconset entries: (file stem, pixel edge). The `@2x` variants are the
/// Retina renditions of the point size before them.
const ICONSET: &[(&str, u32)] = &[
    ("icon_16x16", 16),
    ("icon_16x16@2x", 32),
    ("icon_32x32", 32),
    ("icon_32x32@2x", 64),
    ("icon_128x128", 128),
    ("icon_128x128@2x", 256),
    ("icon_256x256", 256),
    ("icon_256x256@2x", 512),
    ("icon_512x512", 512),
    ("icon_512x512@2x", 1024),
];

fn main() {
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-changed=build.rs");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let source = Emblem::new(Rgba::load(Path::new(SOURCE)));

    // The *target* decides, not `cfg!`: a build script is compiled for the
    // host, and the two differ whenever someone cross-compiles.
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("windows") => windows(&source, &out),
        Ok("macos") => macos(&source, &out),
        _ if env::var_os("CARGO_CFG_UNIX").is_some() => unix(&source, &out),
        _ => {}
    }
}

fn windows(source: &Emblem, out: &Path) {
    let mut dir = ico::IconDir::new(ico::ResourceType::Icon);
    for &size in WINDOWS_SIZES {
        let image = source.at(size).into_icon_image();
        // The convention every ICO reader accepts: BMP below 256 px, PNG at
        // 256. `IconDirEntry::encode` would pick PNG for any anti-aliased
        // alpha, and GDI+ and older readers decode small PNG entries as noise.
        let entry = if size >= 256 {
            ico::IconDirEntry::encode_as_png(&image)
        } else {
            ico::IconDirEntry::encode_as_bmp(&image)
        };
        dir.add_entry(entry.expect("encode icon entry"));
    }
    let ico_path = out.join("gideon.ico");
    dir.write(BufWriter::new(create(&ico_path)))
        .expect("write gideon.ico");

    // The icon belongs to the program people open: the desktop shell. The CLI
    // carries the version block only, so Explorer and the taskbar never show
    // the console tool as "Gideon". Each resource is linked into its named
    // binary alone (`rustc-link-arg-bin`); a bare `compile()` would put one
    // resource into every binary and test of the package.
    for (binary, description, icon) in [
        ("gideon-desktop", "Gideon", true),
        ("gideon", "Gideon command line", false),
    ] {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set("ProductName", "Gideon")
            .set("FileDescription", description)
            .set("CompanyName", "Gideon contributors")
            .set("LegalCopyright", "AGPL-3.0-or-later");
        if icon {
            resource.set_icon(path_str(&ico_path));
        }
        if let Err(error) = resource.compile_for(binary) {
            // A missing resource compiler costs the icon and version block,
            // not the build: the binaries still work, they just look generic.
            println!("cargo:warning=resources not embedded in {binary}: {error}");
        }
    }
}

fn unix(source: &Emblem, out: &Path) {
    for &size in HICOLOR_SIZES {
        let dir = out.join("icons").join(format!("{size}x{size}"));
        fs::create_dir_all(&dir).expect("create hicolor size directory");
        write_png(&source.at(size), &dir.join("gideon.png"));
    }
    let window = source.at(X11_WINDOW_ICON);
    fs::write(out.join("gideon-window.rgba"), &window.pixels).expect("write window icon");
}

fn macos(source: &Emblem, out: &Path) {
    let dir = out.join("Gideon.iconset");
    fs::create_dir_all(&dir).expect("create iconset directory");
    for &(stem, size) in ICONSET {
        write_png(&source.at(size), &dir.join(format!("{stem}.png")));
    }
}

/// The artwork plus, for every source pixel, its Euclidean distance to the
/// nearest pixel of the mark, computed once and shared by every size.
struct Emblem {
    mark: Rgba,
    distance: Vec<f32>,
}

impl Emblem {
    fn new(mark: Rgba) -> Emblem {
        let distance = distance_to_mark(&mark);
        Emblem { mark, distance }
    }

    /// The icon at `edge`×`edge`: the mark over its light outline, composited
    /// at source resolution so the outline's edge is anti-aliased by the same
    /// area average as the mark's, then resampled.
    fn at(&self, edge: u32) -> Rgba {
        let scale = self.mark.edge as f32 / edge as f32;
        let radius = (edge as f32 * OUTLINE_FRACTION).max(OUTLINE_MIN_PX) * scale;
        let [or, og, ob] = OUTLINE_RGB.map(f32::from);
        let mut pixels = Vec::with_capacity(self.mark.pixels.len());
        for (p, &d) in self
            .mark
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .zip(&self.distance)
        {
            // Coverage of a radius-wide band, with a one-pixel ramp at its rim.
            let halo = (radius - d + 0.5).clamp(0.0, 1.0);
            let a = f32::from(p[3]) / 255.0;
            // Mark over outline, straight alpha.
            let out_a = a + halo * (1.0 - a);
            let mix = |c: u8, o: f32| {
                if out_a > 0.0 {
                    (f32::from(c) * a + o * halo * (1.0 - a)) / out_a
                } else {
                    0.0
                }
            };
            pixels.extend_from_slice(&[
                to_byte(mix(p[0], or)),
                to_byte(mix(p[1], og)),
                to_byte(mix(p[2], ob)),
                to_byte(out_a * 255.0),
            ]);
        }
        Rgba {
            edge: self.mark.edge,
            pixels,
        }
        .resized(edge)
    }
}

/// Exact Euclidean distance from each pixel to the nearest mark pixel (zero
/// on the mark), by the separable squared-distance transform of Felzenszwalb
/// and Huttenlocher: one 1-D lower-envelope pass per column, then per row.
fn distance_to_mark(image: &Rgba) -> Vec<f32> {
    let n = image.edge as usize;
    let far = (2 * n * n) as f64;
    let mut grid: Vec<f64> = image
        .pixels
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| if p[3] >= MARK_ALPHA { 0.0 } else { far })
        .collect();
    let mut line = vec![0f64; n];
    for x in 0..n {
        for y in 0..n {
            line[y] = grid[y * n + x];
        }
        let column = squared_distance_1d(&line);
        for y in 0..n {
            grid[y * n + x] = column[y];
        }
    }
    for row in grid.chunks_exact_mut(n) {
        let done = squared_distance_1d(row);
        row.copy_from_slice(&done);
    }
    // f64 throughout: (far + q²) differences lose whole pixels in f32.
    grid.iter().map(|d| d.sqrt() as f32).collect()
}

/// One pass of the squared distance transform: for each index, the minimum
/// over all `q` of `(index - q)² + cost[q]`, via the lower envelope of parabolas.
fn squared_distance_1d(cost: &[f64]) -> Vec<f64> {
    let len = cost.len();
    let mut vertex = vec![0usize; len];
    let mut bound = vec![0f64; len + 1];
    let mut top = 0;
    bound[0] = f64::NEG_INFINITY;
    bound[1] = f64::INFINITY;
    for q in 1..len {
        loop {
            let apex = vertex[top];
            let cross = ((cost[q] + (q * q) as f64) - (cost[apex] + (apex * apex) as f64))
                / (2 * (q - apex)) as f64;
            if cross <= bound[top] && top > 0 {
                top -= 1;
            } else {
                top += 1;
                vertex[top] = q;
                bound[top] = cross;
                bound[top + 1] = f64::INFINITY;
                break;
            }
        }
    }
    let mut out = vec![0f64; len];
    top = 0;
    for (q, slot) in out.iter_mut().enumerate() {
        while bound[top + 1] < q as f64 {
            top += 1;
        }
        let apex = vertex[top];
        let dq = q as f64 - apex as f64;
        *slot = dq * dq + cost[apex];
    }
    out
}

/// Straight (non-premultiplied) 8-bit RGBA, row-major, square.
struct Rgba {
    edge: u32,
    pixels: Vec<u8>,
}

impl Rgba {
    fn load(path: &Path) -> Rgba {
        let file = File::open(path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
        let image = ico::IconImage::read_png(BufReader::new(file))
            .unwrap_or_else(|e| panic!("decode {}: {e}", path.display()));
        assert_eq!(
            image.width(),
            image.height(),
            "{} must be square: every platform's icon slot is",
            path.display()
        );
        Rgba {
            edge: image.width(),
            pixels: image.rgba_data().to_vec(),
        }
    }

    /// Area-averaged resample to `edge`×`edge`, separable (rows, then
    /// columns). Colour is averaged premultiplied so a transparent pixel's
    /// colour cannot bleed into the edge of the mark.
    fn resized(&self, edge: u32) -> Rgba {
        let (from, to) = (self.edge as usize, edge as usize);
        let weights = area_weights(from, to);

        // Premultiplied f32, source rows × target columns.
        let mut horizontal = vec![[0f32; 4]; from * to];
        for y in 0..from {
            let row = &self.pixels[y * from * 4..(y + 1) * from * 4];
            for (x, taps) in weights.iter().enumerate() {
                let mut acc = [0f32; 4];
                for &(sx, w) in taps {
                    let p = &row[sx * 4..sx * 4 + 4];
                    let a = f32::from(p[3]) / 255.0;
                    acc[0] += f32::from(p[0]) * a * w;
                    acc[1] += f32::from(p[1]) * a * w;
                    acc[2] += f32::from(p[2]) * a * w;
                    acc[3] += a * w;
                }
                horizontal[y * to + x] = acc;
            }
        }

        let mut pixels = Vec::with_capacity(to * to * 4);
        for taps in &weights {
            for x in 0..to {
                let mut acc = [0f32; 4];
                for &(sy, w) in taps {
                    let p = horizontal[sy * to + x];
                    for c in 0..4 {
                        acc[c] += p[c] * w;
                    }
                }
                let a = acc[3];
                let un = |v: f32| if a > 0.0 { v / a } else { 0.0 };
                pixels.extend_from_slice(&[
                    to_byte(un(acc[0])),
                    to_byte(un(acc[1])),
                    to_byte(un(acc[2])),
                    to_byte(a * 255.0),
                ]);
            }
        }
        Rgba { edge, pixels }
    }

    fn into_icon_image(self) -> ico::IconImage {
        ico::IconImage::from_rgba_data(self.edge, self.edge, self.pixels)
    }
}

/// For each target index, the source indices it covers and the fraction of
/// the target pixel each one fills (summing to 1).
fn area_weights(from: usize, to: usize) -> Vec<Vec<(usize, f32)>> {
    let scale = from as f64 / to as f64;
    (0..to)
        .map(|t| {
            let (start, end) = (t as f64 * scale, (t + 1) as f64 * scale);
            let mut taps = Vec::new();
            let mut s = start.floor() as usize;
            while (s as f64) < end && s < from {
                let overlap = (end.min(s as f64 + 1.0) - start.max(s as f64)) / scale;
                if overlap > 0.0 {
                    taps.push((s, overlap as f32));
                }
                s += 1;
            }
            taps
        })
        .collect()
}

fn to_byte(v: f32) -> u8 {
    v.round().clamp(0.0, 255.0) as u8
}

fn write_png(image: &Rgba, path: &Path) {
    let icon = ico::IconImage::from_rgba_data(image.edge, image.edge, image.pixels.clone());
    let mut writer = BufWriter::new(create(path));
    icon.write_png(&mut writer)
        .unwrap_or_else(|e| panic!("write {}: {e}", path.display()));
    writer.flush().expect("flush png");
}

fn create(path: &Path) -> File {
    File::create(path).unwrap_or_else(|e| panic!("create {}: {e}", path.display()))
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("OUT_DIR is valid UTF-8")
}
