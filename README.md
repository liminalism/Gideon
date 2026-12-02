# Gideon

**Gideon** (`v0.3.5`) is an open-source, local-first case and evidence workspace for public defenders.
It keeps your case files, discovery, and office calendar on your own computer and never sends case data over a network.

Gideon helps you put discovery in order without flattening it.
It keeps competing accounts of the same event side by side, ties every claim back to an exact locator in the original file, and keeps attorney work product structurally separate from disclosable records.

## What Gideon does

Gideon stores originals alongside extracted text and media indexes.
Every piece of extracted content carries an exact locator in the original: a page and bounding box, a paragraph, or a millisecond timestamp in an audio/video recording.

You can:

- **Manage your daily court docket** — view today's settings, overdue/upcoming deadlines, client custody/offer/contact posture, and log courtroom outcomes + next dates in one action
- **Run global search & conflict checks (`Ctrl+K`)** — search across clients, docket numbers, phone numbers, and notes, with conservative cross-case name-mention prompts
- **Drop in discovery folders or files** — batch-ingest PDFs (with instant pure-CPU native text-layer extraction via `exprim`), audio recordings, and video files without needing a GPU
- **Inspect originals in-place & play video at the exact millisecond** — view PDF pages with highlighted locator boxes (`exprim`), play/seek audio recordings to the exact millisecond (`rodio`), and launch video recordings directly at `HH:MM:SS.mmm` via bundled portable **MPC-HC** (with built-in LAV Filters) or system `mpv` / `vlc`
- **Resolve cases cleanly at plea or sentencing** — record count-by-count dispositions, structured sentence & collateral terms, custody credit comparisons against actual recorded jail periods, appeal rights consultation (*Roe v. Flores-Ortega*), appellate matter links (`appeal_of`, `remanded_from`, `post_conviction_of`), and jurisdiction-editable statutory post-judgment deadlines
- **Print courtroom podium tools** — one-click printable HTML for **Disclosable** exports (with protective-order / counsel-only redaction warning banners), **Privileged Work Files**, **Witness Cross / Impeachment Sheets**, **Multi-Lane Suppression / Motion Timelines**, and **Client Sheets**.

Gideon also keeps a separate office database (`office.sqlite` beside `evidence.sqlite`) for clients, matters, courts, appearances, deadlines, and append-only notes.
The two databases do not share a transaction, and `office-core` cannot open the evidence store—preserving the privilege boundary between office administration and attorney work product.

Two hand-authored demonstration cases are built in:

- **Vehicle Stop** (`case-vehicle-stop-001`)
- **Hit-and-Run** (`case-hit-run-001`)

These cases include clock disagreements, superseding reports, conflicting witness accounts, an interrupted recording, missing referenced evidence, and a charged offense alongside a lesser offense.

## What Gideon does not do

Gideon does not conclude a case or tell you the answer.

| Gideon does not | Why |
| --- | --- |
| Calculate a truth score or confidence score for a proposition | Supporting and contradicting evidence can coexist. A number hides that fact. |
| Mark evidence as admissible or inadmissible for the whole case | Admissibility depends on purpose, foundation, and a ruling. That judgment belongs to the defender. |
| Merge two person records because names look similar | Two people can share a name. A named person must decide. |
| Replace a device time or spoken time with a normalized time | Raw time is the original; a normalized time is a reviewable hypothesis. |
| Collapse timeline lanes into one official sequence | A recording, a witness, a police report, and a client account can disagree. Gideon keeps each lane. |
| Let a machine mark a record as reviewed or verified | Only a named person can verify. Machine output enters as `suggested`. |
| Treat authored propositions as already checked | Authoring is not review. Written work enters `unreviewed` and waits in the same queue. |
| Show privileged work in a disclosable export | Attorney analysis is not discovery. Disclosable exports never read privileged tables. |
| Do OCR, speech recognition, or video analysis in the core store | Those steps live in separate optional adapters; the store only ingests their output. |
| Connect to Axon, prosecutor portals, or cloud platforms | Gideon reads local files you already have. It never logs into external platforms. |
| Do billing, e-filing, legal research, or AI drafting | Those tasks are out of scope. |

The standing view reports **structure**, not a verdict—for example, that a sole source carries an element, that nobody has verified the original, or that a recording gap touches a charge.

## Parts of the workspace

- `gideon` — the CLI for the evidence store (`evidence.sqlite`) and office store (`office.sqlite`)
- `gideon-desktop` — the cross-platform `liminalkit` daily-driver desktop workspace (default `gui-liminal` feature, with embedded `exprim` PDF viewer and `rodio` audio player)
- `office-core` — the isolated office library (clients, matters, calendar, immutable-authorship notes)
- `evidence-document`, `evidence-audio`, `evidence-video` — optional local intake adapters
- `evidence-trt-broker`, `evidence-trt-speech-worker`, `evidence-trt-diarize-worker`, `evidence-trt-embed-worker`, `evidence-trt-acoustic-worker`, `evidence-trt-caption-worker`, `evidence-trt-ocr-worker` — optional local inference broker and CPU/GPU workers.

## Prerequisites

- [Rust](https://rustup.rs) (nightly toolchain pinned in `rust-toolchain.toml`)
- A C compiler (for bundled SQLite)
- On Windows: Visual Studio Build Tools with C++
- On Linux (Debian/Ubuntu names): `build-essential pkg-config libasound2-dev libxkbcommon-dev libwayland-dev`
- On macOS: the Xcode command line tools (`xcode-select --install`)

You do **not** need a system SQLite package, WebView/Chromium, or a GPU to build or run `gideon` or `gideon-desktop`.
A GPU and TensorRT runtime are only needed if you run the optional OCR or video adapters.

## Building & running

### Building everything

One command builds every program Gideon runs:

```sh
cargo build --release
```

That puts these in `target/release/`:

| Binary | What it is |
| --- | --- |
| `gideon-desktop` | the desktop workspace (carries the program icon on Windows) |
| `gideon` | the command-line interface |
| `evidence-document`, `evidence-audio`, `evidence-video` | the intake adapters |
| `evidence-trt-broker` | the local inference broker (the "TRT" process) |
| `evidence-trt-ocr-worker`, `evidence-trt-lege-ocr-bridge`, `evidence-trt-speech-worker`, `evidence-trt-diarize-worker`, `evidence-trt-embed-worker`, `evidence-trt-acoustic-worker`, `evidence-trt-caption-worker` | the broker's OCR, speech, diarization, visual-finder, acoustic, and VLM workers |

`gui-liminal` is a default feature; for a headless CLI-only build use `cargo build --release --no-default-features --bin gideon`.

The Windows installer is **not** a cargo target you build directly: it embeds a compressed payload of the binaries above, so it is built after them by a script (see [Windows installer & GPU OCR onboarding](#windows-installer--gpu-ocr-onboarding)). The script runs the cargo builds itself, so you don't need to run `cargo build --release` first:

```powershell
.\scripts\build_windows_installer.ps1 -Flavor nvidia
```

Everything builds from GitHub; nothing needs to be checked out beside this repository. `exprim`, `liminalkit` and Lege's `rfd` are git dependencies pinned by full `rev` in `Cargo.toml` (to work against a local checkout, add a `[patch]` in your own `.cargo/config.toml`). The Lege `rev` is also what the NVIDIA installer's OCR is built from: Lege at that commit, with its TurboOCR submodule ([`liminalism/TurboOCR`](https://github.com/liminalism/TurboOCR), a fork of `aiptimizer/TurboOCR` carrying the Windows TensorRT worker). To move to a newer Lege, change that one `rev`.

### Desktop workspace (`gideon-desktop`)

```sh
cargo build --profile debug-release --bin gideon-desktop
```

Run it against the default database (`evidence.sqlite`, with `office.sqlite` beside it) or pass a custom path:

```sh
./target/debug-release/gideon-desktop
./target/debug-release/gideon-desktop /path/to/case.sqlite
```

Key desktop workflows:

- **Today (Court):** daily docket, overdue/upcoming deadlines, live client/custody/offer/contact panel, and 1-click **Log Outcome & Next Setting**.
- **Global Search & Conflict Check (`Ctrl+K`):** searches clients, docket numbers, phone numbers, and notes, and surfaces conservative cross-case name mentions.
- **Unified Matter Workspace:**
  - *Client Sheet* — one person's file on one page: alerts, the coverage note, a block per cause number (bond, credit for time held, facts with cited passages, discovery received, flagged issues, deadlines), and a dated case log entered one line at a time (`9/3 APT: Met with client at jail.`); every field optional, and the page prints as a single sheet
  - *Discovery & Viewer* — drag-and-drop folders or files anywhere, arrival summary cards, searchable passages, embedded pure-CPU `exprim` PDF viewer with locator highlight boxes, embedded `rodio` audio player with millisecond seeking, video still strips, and 1-click Verify/Review/Link actions
  - *Case Analysis* — zero-JSON charges, evidence links, privileged issues, standing/gaps, and competing timelines
  - *Brief & Export* — one-click printable HTML or canonical JSON (disclosable or work-file).
- **Enrichment Sweep:** keyboard-driven passage classification beside the live embedded PDF viewer.

### Program icon

`icon/gideon.png` is the one source for the program icon. `build.rs` resamples it at compile time
into what the target platform asks for: on Windows a 16–256 px `.ico` embedded in both executables
(with version info), on Linux the freedesktop hicolor PNG series, on macOS an `.iconset` for
`iconutil`. Each size gets a thin white outline, about 1/40 of its edge and never under one pixel, so
the black mark stays legible on dark taskbars and docks. Replace the PNG (square, transparent
background) and rebuild to change it everywhere.

### Linux and macOS

Windows is the primary platform; Linux and macOS are supported for people who build from source.
The kernel and CLI are portable as they stand. These scripts build a release and install the
desktop shell with its launcher and icon:

```sh
sh scripts/install_linux.sh               # ~/.local: binaries, .desktop launcher, hicolor icons
sh scripts/install_linux.sh --uninstall   # removes them; data stays
sh scripts/bundle_macos.sh                # dist/Gideon.app (unsigned) with Gideon.icns
```

Started from the launcher, the desktop shell keeps `evidence.sqlite` and `office.sqlite` in
`~/.local/share/gideon` (Linux) or `~/Library/Application Support/Gideon` (macOS). Started from a
terminal, it uses the current directory, as on Windows. The macOS bundle is unsigned, so open it
with right-click → Open the first time.

### Command-line interface (`gideon`)

```sh
cargo build --profile debug-release --bin gideon
```

Quick start with a built-in demo case:

```sh
./target/debug-release/gideon init
./target/debug-release/gideon seed hit-and-run
./target/debug-release/gideon view case-hit-run-001 standing
```

For the vehicle-stop demo case:

```sh
./target/debug-release/gideon seed vehicle-stop
```

Use `--database PATH` (and optionally `--office-database PATH`) before any subcommand to target a different SQLite file.

## Daily CLI commands

```sh
./target/debug-release/gideon --help
./target/debug-release/gideon view --help
```

### Cases & productions

```sh
./target/debug-release/gideon new-case --name "State v. Hall" --reference PD-2026-0900
./target/debug-release/gideon new-production CASE_ID --label "Brady disk 1" --from Prosecution
./target/debug-release/gideon cases
./target/debug-release/gideon productions CASE_ID
```

### Views

```sh
./target/debug-release/gideon view CASE_ID overview
./target/debug-release/gideon view CASE_ID standing
./target/debug-release/gideon view CASE_ID discovery
./target/debug-release/gideon view CASE_ID elements
./target/debug-release/gideon view CASE_ID timeline
./target/debug-release/gideon view CASE_ID collation
./target/debug-release/gideon view CASE_ID issues
./target/debug-release/gideon view CASE_ID offenses
```

Additional views (`witness`, `proposition`, `brief`, `notes`, `work-history`) take an extra identifier. See [`docs/standing.md`](docs/standing.md).

### Search, suggestions, review, and export

```sh
./target/debug-release/gideon search CASE_ID 'hatchback'
./target/debug-release/gideon suggest CASE_ID
./target/debug-release/gideon review CASE_ID queue
./target/debug-release/gideon review CASE_ID apply --target content --id CONTENT_ID --state verified --actor "A. Reyes" --locator "LOCATOR"
./target/debug-release/gideon export CASE_ID
./target/debug-release/gideon export CASE_ID --audience work-file
```

`export` defaults to the **disclosable** file (never reading privileged tables); `--audience work-file` produces the defense team's complete file. See [`docs/export.md`](docs/export.md), [`docs/search.md`](docs/search.md), [`docs/review-workflow.md`](docs/review-workflow.md), and [`docs/suggestions.md`](docs/suggestions.md).

### Authoring & ingest

```sh
./target/debug-release/gideon author CASE_ID proposition --text "Morgan did not perceive the impact." --author "A. Reyes"
./target/debug-release/gideon author CASE_ID link \
  --from-kind content --from CONTENT_ID --relation supports \
  --to-kind proposition --to PROPOSITION_ID \
  --rationale "Morgan disputes awareness of any impact." \
  --author "A. Reyes"
./target/debug-release/gideon ingest CASE_ID batch.json
```

### Office commands

```sh
./target/debug-release/gideon office init
./target/debug-release/gideon office seed
./target/debug-release/gideon office docket
./target/debug-release/gideon office --help
```

## Optional adapters & local inference

The adapters are separate binaries that emit `NormalizedBatch` JSON for `gideon ingest`:

```sh
cargo build --profile debug-release -p evidence-document --bin evidence-document
cargo build --profile debug-release -p evidence-audio --bin evidence-audio
cargo build --profile debug-release -p evidence-video --bin evidence-video
cargo build --profile debug-release -p evidence-trt --bin evidence-trt-broker
cargo build --profile debug-release -p evidence-trt --bin evidence-trt-speech-worker
```

Audio transcription runs natively on CPU via **`sherpa-onnx-offline`** inside `evidence-trt-speech-worker` with **zero Python and no GPU required**:

- **Default pack (`parakeet-tdt-0.6b-v3`, int8 ONNX):** fast CPU transcription across **25 European languages including English (`en`) and Spanish (`es`)**, with automatic language detection (`auto`) and exact word timestamps.
- **Optional multilingual fallback pack (`whisper-multilingual`, int8 ONNX):** runs through the *same* `evidence-trt-speech-worker` (`--model-kind whisper`) and bundled `sherpa-onnx-offline` binary for **99 languages** (including Mandarin/Cantonese `zh`, Arabic `ar`, Vietnamese `vi`, Korean `ko`, Tagalog `tl`, Haitian Creole `ht`) and explicit language forcing / code-switching.

For OCR, speech, diarization, visual-finder, and video packs on Windows (and local isolated developer installs via `scripts/install_dev.ps1`), see [`runtime/tensorrt/README.md`](runtime/tensorrt/README.md), [`scripts/package_windows_tensorrt.ps1`](scripts/package_windows_tensorrt.ps1), and [`scripts/build_windows_installer.ps1`](scripts/build_windows_installer.ps1).

### Windows installer & GPU OCR onboarding

Gideon ships a per-user Windows installer (`installer/`, built with `liminalkit`) in four editions:

- **CPU Edition (`Gideon-Setup-x64.exe`)** — lean ~60 MB installer with `gideon`, `gideon-desktop`, adapters, LGPL `ffmpeg`/`ffprobe`, `sherpa-onnx` + app-local `onnxruntime.dll` (placed beside each worker binary to avoid Windows `System32\onnxruntime.dll` collisions), and optional standalone portable **MPC-HC (`clsid2/mpc-hc`, GPLv3, with built-in LAV Filters)** for millisecond video seeking without admin rights. SHA-256-pinned model weights (`parakeet-tdt-0.6b-v3`, `siglip2-base-patch16-384`, `speaker-turns`) download on demand at install time (`--skip-speech-download`, `--skip-visual-download`, `--skip-diarization-download`, `--skip-acoustic-download`, `--skip-caption-download` available for quiet installs).
- **CPU Offline Edition (`Gideon-Offline-Setup-x64.exe`)** — bundles the CPU model packs inside the installer for air-gapped machines.
- **NVIDIA GPU OCR Edition (`Gideon-NVIDIA-Setup-x64.exe`)** — adds the TensorRT OCR broker, `lege-ocr`, and the `models/turbo-ocr` pack. When it finds an NVIDIA GPU it offers to download NVIDIA's TensorRT runtime for that GPU (about 370 MB for an RTX 40) from NVIDIA's public package index, checks every file against hashes pinned when the installer was built, and compiles the OCR engines. The PC needs **only an NVIDIA display driver** (R580 or newer) and internet access once: no CUDA toolkit, TensorRT, OpenCV or Visual C++ Redistributable.
- **NVIDIA Offline Edition (`Gideon-NVIDIA-Offline-Setup-x64.exe`)** — the same, with TensorRT and weights inside the installer instead of downloaded, for PCs that cannot reach the internet.

For local developer testing without touching your end-user `%LOCALAPPDATA%\Gideon` install, run `.\scripts\install_dev.ps1` (stages an isolated `[DEV]` install under `.dev-install\`).

Both editions carry the Visual C++ runtime beside their programs, so they start on a PC that never installed the VC++ Redistributable.

#### Who needs what

| | Uses the NVIDIA edition | Builds the NVIDIA edition |
| --- | --- | --- |
| NVIDIA GPU, Turing (GTX 16 / RTX 20) or newer, and its display driver | yes | to run the packaging doctor (else `-SkipDoctor`) |
| Visual Studio 2022 with C++ (already needed for Rust) | — | yes |
| CUDA toolkit (`nvcc`, for TurboOCR's own `.cu` kernels) | — | yes, same major version as TensorRT |
| TensorRT SDK zip (free NVIDIA developer login) | — | yes |
| OpenCV `core`/`imgproc`/`imgcodecs` | — | built for you, statically |
| Ninja | — | fetched for you if Visual Studio has none |

Only TensorRT cannot be scripted from scratch, because NVIDIA puts the SDK zip behind a (free) developer login: log in at <https://developer.nvidia.com/tensorrt>, choose **Download**, and take the **Windows ZIP** whose name matches your CUDA major version (`...-cuda-13.x...` for CUDA 13). Save it to your Downloads folder or the repository root.

#### Building and testing it locally

```powershell
# 1. Once: check the machine, extract the TensorRT zip, build OpenCV, record the paths.
#    It finds the zip in Downloads or the repo root, and says what is missing and where to get it.
.\scripts\setup_windows_nvidia_sdk.ps1 -CheckOnly   # report only
.\scripts\setup_windows_nvidia_sdk.ps1

# 2. Build and stage a runnable NVIDIA package into one fixed folder, then run the GPU OCR doctor on it.
.\scripts\package_windows_tensorrt.ps1 -Flavor nvidia -OutputDirectory target\gideon-nvidia -ReplaceOutput

# 3. Run it. The staged folder is a working install: the desktop finds the broker and models beside it.
target\gideon-nvidia\bin\gideon-desktop.exe
```

Step 1 keeps everything in `.sdk\` (gitignored; `$env:GIDEON_SDK_DIR` moves it) and writes `.sdk\windows-nvidia.json`, which steps 2 and the installer script read, so no SDK paths need passing. Re-running it is cheap; `-TensorRTZip`, `-TensorRTUrl` (a download link you copied while logged in), `-TensorRTDir`, `-CudaDir` and `-OpenCVDir` override what it finds.

Step 2 fetches Lege at the `rev` `Cargo.toml` pins, with its TurboOCR submodule, into `target\lege-src\<rev>`, and builds:

- **`turboocr-text.exe`**, TurboOCR's native C++ worker, with CMake and Ninja against the recorded SDKs, whatever the TensorRT major version. Its PP-OCRv6 tiny models are downloaded from the TurboOCR release and SHA-256 checked. Every DLL it imports is found by walking its import table and copied beside it, along with TensorRT's engine builder for the GPU architectures chosen by `-TensorRTBuilderArchitectures` (`host` by default here). The result is cached in `target\turboocr\` and reused.
- **`lege-ocr`**, the Rust CLI, with `cargo install --git` at the same `rev`. It needs no GPU SDK: it reaches TensorRT only through the broker.

The doctor then compiles the TensorRT engines and runs real OCR through the broker **with the CUDA toolkit, TensorRT and OpenCV removed from `PATH`**, so a DLL the package lacks fails on your machine instead of a user's. Pass `-TurboOcrPayload` with a prebuilt TurboOCR bundle (or payload root) to skip building TurboOCR.

#### Building the installers

```powershell
# The lean CPU installer (runs a quiet smoke install and a safe-uninstall check):
.\scripts\build_windows_installer.ps1 -Flavor cpu

# The NVIDIA installer, after step 1 above (TensorRT downloaded at install time):
.\scripts\build_windows_installer.ps1 -Flavor nvidia

# The NVIDIA offline installer (TensorRT inside):
.\scripts\build_windows_installer.ps1 -Flavor nvidia -TensorRTRuntime bundle
```

**How the download works.** NVIDIA publishes the TensorRT runtime as a Python wheel on `pypi.nvidia.com` (no login): `tensorrt_cu13_libs-<version>-py3-none-win_amd64.whl`, about 2 GB because it holds an engine builder for every GPU generation. When the installer is built, the script downloads that wheel once (cached in `.sdk\downloads`, checked against the SHA-256 on NVIDIA's index page), runs the packaging doctor on the wheel's own DLLs (they are a different signed build from the SDK zip's), then leaves them out of the payload and writes `tensorrt-runtime-lock.json`: the wheel's URL and size, and the size and SHA-256 of `nvinfer`, `nvonnxparser` and every engine builder. At install time the installer reads the wheel's zip directory with HTTP range requests and streams only the members the user's GPU needs (`nvidia-smi` gives its compute capability; a GPU TensorRT has no builder for gets the PTX builder), using Windows' own TLS and proxy settings. Each file must match the lock before it is moved into place and added to the OCR pack's checksummed `manifest.json`, which the broker verifies again before every load. If the download fails or is declined, Gideon installs without GPU OCR, and **Tools → Setup & Hardware...** says to run Setup again. A quiet install takes `--skip-trt-download` and `--skip-trt-compile`.

For the offline installer: TensorRT 11 splits its engine builder into one 120–460 MB DLL per GPU generation, and a GPU without its builder cannot compile its first engine, so it ships the builders for Turing, Ampere, Ada and Blackwell (`-TensorRTBuilderArchitectures 75,86,89,120`) by default; `host` makes a much smaller installer for your own GPU only. NVIDIA's TensorRT license allows redistributing its runtime `.dll` files inside an application; the package records the notice in `lege-ocr\licenses\`.

Both NVIDIA installers compile TurboOCR's CUDA kernels for each of those generations (`-CudaArchitectures`), so no driver has to compile PTX, which would need a driver as new as the CUDA toolkit used here.

The installer places program files in `%LOCALAPPDATA%\Programs\Gideon` (no UAC prompt) and initializes `evidence.sqlite` + `office.sqlite` in `%LOCALAPPDATA%\Gideon` (preserved untouched on upgrade and uninstall). When an NVIDIA GPU is detected via `nvidia-smi`, the installer writes a machine-specific `runtime-config.json` and runs `evidence-trt-broker doctor` to compile and cache the TensorRT engines once per GPU/driver. Inside `gideon-desktop`, **Tools → Setup & Hardware...** shows GPU/OCR readiness and lets you compile or re-verify engines after a driver or GPU change; scanned PDFs dropped into Gideon automatically start the local broker on demand and queue for GPU OCR when ready.

## Tests & checks

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --all-features
```

## License & Third-Party Notices

Gideon source code is licensed under **AGPL-3.0-or-later** (see [`LICENSE`](LICENSE)).

Bundled / optional third-party runtimes and downloadable model weights keep their upstream licenses (copied into `licenses/` in packaged Windows builds):

| Component | Purpose | License |
| --- | --- | --- |
| FFmpeg (`ffmpeg` / `ffprobe` LGPL shared) | Audio/video demuxing & keyframe extraction | LGPL-2.1+ |
| MPC-HC (`clsid2/mpc-hc` portable + built-in LAV Filters) | Optional bundled external video player with `/start <ms>` seeking | GPL-3.0 |
| `sherpa-onnx` + ONNX Runtime | Native CPU speech & diarization engine | Apache-2.0 / MIT |
| NVIDIA `parakeet-tdt-0.6b-v3` (int8 ONNX) | Default 25-language CPU speech pack (incl. English & Spanish) | CC-BY-4.0 |
| OpenAI Whisper ONNX (`whisper-multilingual`, optional) | Optional 99-language CPU speech pack | MIT |
| Google `siglip2-base-patch16-384` (int8 ONNX) | Visual keyframe finder embeddings | Apache-2.0 |
| PyAnnote Segmentation 3.0 + WeSpeaker VoxCeleb | Anonymous `SPEAKER_nn` diarization turns | MIT / Apache-2.0 / CC-BY-4.0 |
| CED-Small AudioSet (optional) | Non-speech acoustic event tagging | Apache-2.0 |
| `llama.cpp` + Qwen2.5-VL-3B-Instruct GGUF (optional) | Bounded VLM scene skim captions | MIT / Apache-2.0 |
| NVIDIA TensorRT Runtime DLLs (NVIDIA edition only) | Local GPU OCR acceleration (`turbo-ocr`) | NVIDIA TensorRT SLA |

*(Note: local research checkouts such as `lingbot-map/` and `siglip/` are excluded via `.gitignore` and are not shipped in the repository or installers.)*

## Further reading

- [`docs/domain-rules.md`](docs/domain-rules.md) — rules that constrain the program
- [`docs/standing.md`](docs/standing.md) — what each charge element rests on
- [`docs/review-workflow.md`](docs/review-workflow.md) — review states and verification rules
- [`docs/authoring.md`](docs/authoring.md) — writing propositions and links into a case
- [`docs/export.md`](docs/export.md) — disclosable vs. work-file export
- [`docs/search.md`](docs/search.md) — full-text search
- [`docs/suggestions.md`](docs/suggestions.md) — deterministic analyzers
- [`docs/normalized-input.md`](docs/normalized-input.md) — adapter input contract
- [`docs/enrichment.md`](docs/enrichment.md) — the enrichment sweep
- [`collation-first-plan.md`](collation-first-plan.md) — design thesis
