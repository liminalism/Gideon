# Gideon

**Gideon** (`v0.2.0`) is an open-source, local-first case and evidence workspace for public defenders.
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
- **Inspect originals in-place** — view PDF pages with highlighted locator boxes and play/seek audio recordings to the exact millisecond inside the Matter workspace
- **Preserve competing accounts** — keep witness statements, police reports, recordings, and client accounts in separate timeline lanes
- **Build source-linked defense analysis** — write contested propositions, link evidence with written rationales, map propositions to statutory charge elements (`supports`, `opposes`, `uncertain`, `excluded`), and inspect standing/gaps
- **Review machine & human work in one queue** — verify passages against the original (`Rule 17` locator enforcement) and classify speech/document forms in the Enrichment Sweep
- **Export safely** — generate one-click printable HTML or canonical JSON for either a **disclosable** export (which never reads privileged tables) or a complete **work-file** export.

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
- `gideon-desktop` — the cross-platform `liminalkit` daily-driver desktop workspace (`--features gui-liminal`, with embedded `exprim` PDF viewer and `rodio` audio player)
- `office-core` — the isolated office library (clients, matters, calendar, immutable-authorship notes)
- `evidence-document`, `evidence-audio`, `evidence-video` — optional local intake adapters
- `evidence-trt-broker`, `evidence-trt-phonon-worker` — optional local inference broker and CPU speech worker.

## Prerequisites

- [Rust](https://rustup.rs) (nightly toolchain pinned in `rust-toolchain.toml`)
- A C compiler (for bundled SQLite)
- On Windows: Visual Studio Build Tools with C++
- On Linux (Debian/Ubuntu names): `build-essential pkg-config libasound2-dev libxkbcommon-dev libwayland-dev`
- On macOS: the Xcode command line tools (`xcode-select --install`)

You do **not** need a system SQLite package, WebView/Chromium, or a GPU to build or run `gideon` or `gideon-desktop`.
A GPU and TensorRT runtime are only needed if you run the optional OCR or video adapters.

## Building & running

### Desktop workspace (`gideon-desktop`)

```sh
cargo build --profile debug-release --features gui-liminal --bin gideon-desktop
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
  - *File & Notes* — chronological notes with append-only revisions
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
cargo build --profile debug-release -p evidence-trt --bin evidence-trt-phonon-worker
```

Audio transcription uses the CPU-only **Phonon-2** English pack (`evidence-trt-phonon-worker`) with no GPU required:

```sh
hf download FermionResearch/Phonon-2 --local-dir Phonon-2
pip install fermion-research
./target/debug-release/evidence-trt-phonon-worker pack \
  --weights Phonon-2 --engine "$(command -v fermion)" --out models/phonon-2
```

For OCR and video TensorRT packs on Windows, see [`runtime/tensorrt/README.md`](runtime/tensorrt/README.md) and [`scripts/package_windows_tensorrt.ps1`](scripts/package_windows_tensorrt.ps1).

## Tests & checks

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --all-features
```

## License

AGPL-3.0-or-later.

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
