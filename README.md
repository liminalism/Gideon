# Gideon

**Gideon** (`v0.4.1`) is an open-source, local-first case and evidence workspace for public defenders.
It keeps case files, discovery, and the office calendar on your own computer.
It never sends case data over a network.

Gideon helps you put discovery in order without flattening it.
It keeps competing accounts of the same event side by side.
It ties every claim back to an exact locator in the original file.
It keeps attorney work product structurally separate from records you may disclose.

## Contents

- [What Gideon does](#what-gideon-does)
- [The legal and public-defense basis](#the-legal-and-public-defense-basis)
- [What Gideon does not do](#what-gideon-does-not-do)
- [Parts of the workspace](#parts-of-the-workspace)
- [Media adapters](#media-adapters)
- [Prerequisites](#prerequisites)
- [Building and running](#building-and-running)
- [Desktop workspace: the GUI flow](#desktop-workspace-the-gui-flow)
- [Command-line interface](#command-line-interface)
- [Optional adapters and local inference](#optional-adapters-and-local-inference)
- [Windows installer and GPU OCR onboarding](#windows-installer-and-gpu-ocr-onboarding)
- [Tests and checks](#tests-and-checks)
- [License and third-party notices](#license-and-third-party-notices)
- [Further reading](#further-reading)

## What Gideon does

Gideon stores originals beside extracted text and media indexes.
Every piece of extracted content carries an exact locator in the original: a page and bounding box, a paragraph, or a millisecond timestamp in an audio or video recording.

You can:

- **Manage the daily court docket** — see today's settings, overdue and upcoming deadlines, client custody, offer, and contact posture, and log a courtroom outcome with the next date in one action.
- **Run a global search and conflict check (`Ctrl+K`)** — search clients, docket numbers, phone numbers, notes, charges, passages, and privileged issues. The search shows conservative cross-case name mentions. It never merges records.
- **Drop in discovery folders or files** — batch-ingest PDFs (with pure-CPU native text-layer extraction through `exprim`), audio recordings, and video files without a GPU.
- **Inspect originals in place and play media at the exact millisecond** — view PDF pages with highlighted locator boxes (`exprim`), play audio to the exact millisecond (`rodio`), and open video at `HH:MM:SS.mmm` through bundled portable **MPC-HC** (with built-in LAV Filters) or a system `mpv` / `vlc`.
- **Build the case element by element** — record each charge with its statutory elements in statutory order, map propositions to elements as `supports`, `opposes`, `uncertain`, or `excluded`, and re-assess a mapping by superseding it. Every assessment keeps its history.
- **Keep disclosure restrictions visible** — mark a production or a source `redact_before_client_copy` or `counsel_only_protective_order`. Every export carries the effective restriction and prints a protective-order warning banner.
- **Protect privilege structurally** — privileged work product lives in `evidence.sqlite`. The office layer lives in a separate `office.sqlite`. A disclosable export never reads the privileged tables, so a wrong flag cannot disclose them.
- **Prepare for the podium** — print a Witness Statement and Impeachment Chart, a prepared Cross-Examination Plan, a plain-language Proof Outline, and a multi-lane Motion Timeline. Each export resolves to exact source locators.
- **Resolve a case cleanly** — record count-by-count dispositions, a structured judgment with sentence and collateral terms, actual custody credit, appeal-rights consultation (*Roe v. Flores-Ortega*), appellate matter links, and post-judgment deadlines.
- **Use office templates and checklists** — import shareable charge packs with pattern-instruction elements and procedural stages. Checklists are opt-in memory aids. They never score or block a courtroom action.
- **Open a statute and keep local references** — turn a citation such as `RCW 46.61.502` into an explicit-click page: federal USC and CFR on Cornell LII, RCW in Washington, ORS in Oregon, and codes for California, Indiana, New York, and Virginia, with a Justia search fallback. Keep a local folder of reference PDFs beside the case database.
- **Triage office mentions** — collect current notes that carry `@investigator`, `@socialwork`, `@immigration`, or `@supervisor` tags across every active matter.

Gideon also keeps a separate office database (`office.sqlite` beside `evidence.sqlite`) for clients, matters, courts, appearances, deadlines, and append-only notes.
The two databases do not share a transaction, and `office-core` cannot open the evidence store.
That dependency edge preserves the privilege boundary between office administration and attorney work product.

Two hand-authored demonstration cases are built in:

- **Vehicle Stop** (`case-vehicle-stop-001`)
- **Hit-and-Run** (`case-hit-run-001`)

These cases include clock disagreements, superseding reports, conflicting witness accounts, an interrupted recording, missing referenced evidence, and a charged offense beside a lesser offense.

## The legal and public-defense basis

Each feature exists to support a duty a defender already has. Gideon keeps the record of that work; it does not make the judgment.

| Feature | Why it exists |
| --- | --- |
| Charge recorded with its statutory elements, in statutory order | Every question a defender asks of a charge is element by element. A charge with no elements cannot be reasoned about. |
| Element assessment as a direction, not a weight | Supporting and opposing material can coexist. `uncertain` is a first-class answer. No score is calculated. |
| Production and completeness ledger | Discovery work is counted, so a *Brady* / *Giglio* disclosure obligation can be checked against what the record expects and what it holds. Material the record expects but does not hold is named, not hidden. |
| Disclosure restriction tiers on productions and sources | Protective orders and counsel-only material must stay visible until a person redacts or withholds them. |
| Privileged work product separated by the dependency graph | Attorney analysis is not discovery. A disclosable export must be unable to read it, not merely filtered. |
| Witness Statement and Impeachment Chart | Follows the Pozner and Dodd witness-statement and impeachment method (sections 7.25–7.26), with internal inconsistency kept separate from external contradiction. |
| Prepared Cross-Examination Plan | Follows the Pozner and Dodd prepared cross-examination chapter method (section 10.08). It is privileged work product and never appears in a disclosable export. |
| Courtroom Proof Outline | Organizes each charge as `charge → element → proposition → passages`. It reports Rule 29 and directed-verdict readiness as structural facts: no support, one reporting lineage, secondhand-only perception, or passages not yet verified. |
| Multi-lane Suppression and Motion Timeline | Follows Fourth Amendment stop and suppression practice, such as *Rodriguez* stop timelines. Recorded, police-narrative, witness, and client lanes stay apart. Elapsed times are arithmetic only. No tolerance window and no verdict. |
| Structured judgment and case resolution | Records count dispositions, sentence terms, collateral consequences, actual custody credit, and appeal-rights advice. An amended judgment supersedes the prior version. |
| Actual-days credit comparison | Credit counts days actually held, both ends included. Earned or good-time credit differs by jurisdiction and offense, so Gideon never computes it. |
| Statute link resolver with no bundled corpus | A statute omits case-law *mens rea* elements and changes across offense dates. Gideon therefore opens the current official or Cornell LII page on an explicit click instead of shipping a 50-state corpus. |
| Local Reference Binder | Defenders keep a small set of reference PDFs: sentencing grid, rules of evidence, *Padilla* consequences chart, pattern criminal jury instructions. They stay local and outside both databases. |
| Charge and checklist packs | Charge templates carry pattern-instruction elements (for example WPIC) for the offense date. Procedural stages follow Amsterdam and NLADA practice. Both are editable and shareable. |
| Conservative mention triage | A note can address a role rather than a person. Triage collects those notes so an investigator, social worker, immigration specialist, or supervisor can act on them. |
| Multilingual transcription | The optional Whisper pack covers 99 languages. A client who does not speak English still gets a word-timed record on the original timeline. |
| Cross-case name and contact mentions | A conflict check must look wider than one case. The result is a prompt for a named person, never an automatic match. |

## What Gideon does not do

Gideon does not conclude a case or tell you the answer.

| Gideon does not | Why |
| --- | --- |
| Calculate a truth score or a confidence score for a proposition | Supporting and contradicting evidence can coexist. A number hides that fact. |
| Mark evidence as admissible or inadmissible for the whole case | Admissibility depends on purpose, foundation, and a ruling. That judgment belongs to the defender. |
| Merge two person records because names look similar | Two people can share a name. A named person must decide. |
| Replace a device time or a spoken time with a normalized time | Raw time is the original. A normalized time is a reviewable hypothesis. |
| Collapse timeline lanes into one official sequence | A recording, a witness, a police report, and a client account can disagree. Gideon keeps each lane. |
| Let a machine mark a record as reviewed or verified | Only a named person can verify. Machine output enters as `suggested`. |
| Treat authored propositions as already checked | Authoring is not review. Written work enters `unreviewed` and waits in the same queue. |
| Show privileged work in a disclosable export | Attorney analysis is not discovery. Disclosable exports never read privileged tables. |
| Score a checklist, a charge, or an element | Structure may be reported. A verdict may not. A checklist is a memory aid, not a completion percentage. |
| Compute earned or good-time credit | That credit depends on jurisdiction and offense. Only recorded actual days are summed. |
| Treat a pattern jury instruction as the statute | A template is a starting point. Verify the offense-date statute and instruction before filing or trial. |
| Do OCR, speech recognition, or video analysis in the core store | Those steps live in separate optional adapters. The store only ingests their output. |
| Connect to Axon, prosecutor portals, or cloud platforms | Gideon reads local files you already have. It never logs into external platforms. |
| Make a background network request | The only outbound action is an explicit click on a statute link. Model packs download only during install, when you allow it. |
| Do billing, e-filing, legal research, or AI drafting | Those tasks are out of scope. |

The standing view reports **structure**, not a verdict.
For example, it reports that a sole source carries an element, that nobody has verified the original, or that a recording gap touches a charge.

## Parts of the workspace

- `gideon` — the library kernel and the CLI for the evidence store (`evidence.sqlite`) and the office store (`office.sqlite`)
- `gideon-desktop` — the cross-platform `liminalkit` desktop workspace (default `gui-liminal` feature, with embedded `exprim` PDF viewer and `rodio` audio player)
- `office-core` — the isolated office library for clients, matters, calendar, judgments, templates, checklists, and immutable-authorship notes
- `evidence-document`, `evidence-audio`, `evidence-video` — the optional local intake adapters
- `evidence-adapter-protocol` — the versioned job contract every adapter and the desktop share
- `evidence-trt-broker`, `evidence-trt-speech-worker`, `evidence-trt-diarize-worker`, `evidence-trt-embed-worker`, `evidence-trt-acoustic-worker`, `evidence-trt-caption-worker`, `evidence-trt-ocr-worker`, `evidence-trt-lege-ocr-bridge` — the optional local inference broker and its workers

## Media adapters

An adapter turns one media file into a `NormalizedBatch`.
The batch holds the untouched original, exact segments, and extracted content.
The kernel validates and stores it. The kernel never depends on an adapter.

Every adapter can also run one persistent `job` for the desktop intake queue.
The job request and result manifest use `evidence-adapter-protocol`.

| Adapter | Input | What it adds |
| --- | --- | --- |
| `evidence-document` | PDF | Native text or Lege OCR, page and bounding-box locators, DocIR artifacts |
| `evidence-audio` | WAV, MP3, M4A, FLAC, OGG, OPUS, AAC, WMA | Speech with word timestamps, speaker turns, channel and level hypotheses, acoustic events |
| `evidence-video` | MP4, MOV, MKV, AVI, WebM, M4V, TS, MTS, M2TS, WMV, and proprietary wrappers such as DAV, ASF, BVR, and VOB | Scene cuts, keyframes, boxed detections, bounded scene captions, overlay clock text, soundtrack handoff, silence gaps, cross-camera sync |
| `evidence-trt-broker` | Job requests | Loads checksum-pinned local model packs and routes them to the workers |

### `evidence-document`

The document adapter keeps OCR and PDF rendering outside the kernel.

- A PDF with a trustworthy native text layer is extracted on the CPU in under a second through `exprim`. The desktop runs this path at drop time. The text and its word boxes become page content.
- A scanned page, or a page with no usable text layer, goes to packaged Lege OCR. When the TensorRT OCR pack is present, the request goes through the broker to `turbo-ocr`.
- The adapter reads or writes canonical DocIR, so a later pass can map the same artifact without another OCR run.
- Each content item points to its exact page and bounding box. The original PDF is never modified.

### `evidence-audio`

The audio adapter starts from the original recording.

- It decodes the file with FFmpeg, or reads WAV directly.
- It measures channel balance and level differences. Those measurements become reviewable speaker hypotheses. A dual-mono or split-channel call can separate two speakers without a model.
- It builds a band-limited working copy for the recognizer. Locators still address the original timeline.
- Speech recognition runs on the CPU through the broker. The default pack is NVIDIA `parakeet-tdt-0.6b-v3` (int8 ONNX through native `sherpa-onnx`): 25 European languages including English and Spanish, word-timed, with automatic language detection.
- The optional `whisper-multilingual` pack runs through the same worker. It covers 99 languages, including Mandarin and Cantonese, Arabic, Vietnamese, Korean, Tagalog, and Haitian Creole, and it accepts an explicit language.
- The optional `speaker-turns` pack adds anonymous `SPEAKER_nn` turns. It does not name anyone.
- The optional `acoustic-events` pack tags non-speech sound, such as a siren, a gunshot, or a door slam, with a confidence value for extraction only.
- A transcript from another tool can be imported through the JSON backend. The adapter still maps it onto the original media.

### `evidence-video`

The video adapter treats a recording as several independent observations.

- It cuts scene changes with FFmpeg and extracts keyframe stills. Each still is a derived source with its own locator.
- An optional detector attaches boxed observations. An optional VLM pass writes one bounded scene description. Scene OCR reads on-screen text.
- A clock pass reads a visible overlay clock as text. That reading stays raw text with an interval. It is not a normalized time.
- The original soundtrack is handed to the audio adapter. Spoken statements merge into the same batch under the same source.
- A silence pass reports sustained mute gaps. A missing audio stream is recorded as an observation, not as evidence that nothing happened.
- A sync pass measures the offset between two cameras by audio cross-correlation. The measured offset goes into the edge rationale and waits for review.
- Embeddings from `siglip2-base-patch16-384` form a case-local finder index over derived stills. The index points at candidates. It asserts nothing, and no export reads it.

### The broker and workers

`evidence-trt-broker` loads model packs from a checksummed manifest and serves them over a local endpoint.

- `evidence-trt-speech-worker` runs Parakeet or Whisper speech recognition on the CPU through `sherpa-onnx-offline`. It needs no Python and no GPU.
- `evidence-trt-diarize-worker` runs the `speaker-turns` pack.
- `evidence-trt-embed-worker` runs SigLIP image and text embeddings.
- `evidence-trt-acoustic-worker` runs the CED-Small event tagger.
- `evidence-trt-caption-worker` runs the Qwen2.5-VL scene captioner through bundled `llama.cpp`.
- `evidence-trt-ocr-worker` and `evidence-trt-lege-ocr-bridge` run GPU OCR through TensorRT.

The desktop starts the broker on demand. A missing pack or a failed job becomes a visible job state, not silent content.

## Prerequisites

- [Rust](https://rustup.rs) (nightly toolchain pinned in `rust-toolchain.toml`)
- A C compiler (for bundled SQLite)
- On Windows: Visual Studio Build Tools with C++
- On Linux (Debian/Ubuntu names): `build-essential pkg-config libasound2-dev libxkbcommon-dev libwayland-dev`
- On macOS: the Xcode command line tools (`xcode-select --install`)

You do **not** need a system SQLite package, WebView/Chromium, or a GPU to build or run `gideon` or `gideon-desktop`.
A GPU and a TensorRT runtime are only needed if you run the optional GPU OCR pack.

## Building and running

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
| `evidence-trt-broker` | the local inference broker |
| `evidence-trt-ocr-worker`, `evidence-trt-lege-ocr-bridge`, `evidence-trt-speech-worker`, `evidence-trt-diarize-worker`, `evidence-trt-embed-worker`, `evidence-trt-acoustic-worker`, `evidence-trt-caption-worker` | the broker's OCR, speech, diarization, visual-finder, acoustic, and caption workers |

`gui-liminal` is a default feature.
For a headless CLI-only build, use:

```sh
cargo build --release --no-default-features --bin gideon
```

The Windows installer is **not** a cargo target you build directly.
It embeds a compressed payload of the binaries above, so a script builds it after them.
The script runs the cargo builds itself, so you do not need to run `cargo build --release` first:

```powershell
.\scripts\build_windows_installer.ps1 -Flavor nvidia
```

Everything builds from GitHub.
Nothing needs to be checked out beside this repository.
`exprim`, `liminalkit`, and Lege's `rfd` are git dependencies pinned by full `rev` in `Cargo.toml`.
To work against a local checkout, add a `[patch]` in your own `.cargo/config.toml`.
The Lege `rev` is also what the NVIDIA installer's OCR is built from: Lege at that commit, with its TurboOCR submodule ([`liminalism/TurboOCR`](https://github.com/liminalism/TurboOCR), a fork of `aiptimizer/TurboOCR` carrying the Windows TensorRT worker).
To move to a newer Lege, change that one `rev`.

### Desktop workspace

```sh
cargo build --profile debug-release --bin gideon-desktop
```

Run it against the default database (`evidence.sqlite`, with `office.sqlite` beside it) or pass a custom path:

```sh
./target/debug-release/gideon-desktop
./target/debug-release/gideon-desktop /path/to/case.sqlite
```

### Program icon

`icon/gideon.png` is the one source for the program icon.
`build.rs` resamples it at compile time into what the target platform asks for:

- on Windows, a 16–256 px `.ico` embedded in the desktop shell, plus a version-info block on both executables
- on Linux, the freedesktop hicolor PNG series
- on macOS, an `.iconset` for `iconutil`

Transparent artwork gets a thin white outline so dark marks stay legible on dark taskbars and docks.
Opaque artwork keeps its background.
Replace the square PNG and rebuild to change it everywhere.

### Linux and macOS

Windows is the primary platform.
Linux and macOS are supported for people who build from source.
The kernel and CLI are portable as they stand.
These scripts build a release and install the desktop shell with its launcher and icon:

```sh
sh scripts/install_linux.sh               # ~/.local: binaries, .desktop launcher, hicolor icons
sh scripts/install_linux.sh --uninstall   # removes them; data stays
sh scripts/bundle_macos.sh                # dist/Gideon.app (unsigned) with Gideon.icns
```

Started from the launcher, the desktop shell keeps `evidence.sqlite` and `office.sqlite` in `~/.local/share/gideon` (Linux) or `~/Library/Application Support/Gideon` (macOS).
Started from a terminal, it uses the current directory, as on Windows.
The macOS bundle is unsigned, so open it with right-click → Open the first time.

## Desktop workspace: the GUI flow

The desktop shell opens on **Today**.
It is a software-rendered, immediate-mode workspace.
The window title is `Gideon`, or `Gideon [DEV]` in a development runtime.
The open case or matter is named in the workspace header, not the window title.

The flow below follows the current screens with a seeded misdemeanor docket.

### Top bar

One row holds the whole application. From left to right:

- **`Today`, `Cases`, `Deadlines`** — the three top-level screens. The selected screen is underlined.
- **Search field** — reads `Search cases & names... (Ctrl+K)`, or `Search in <case>... (Ctrl+K)` when a case is open. It opens a popover with two scopes. `This Case` lists discovery files, people, deadlines, and issues; typing searches passages, files, people, sheet notes, deadlines, charges, timeline, propositions, and issues. `All Cases & Names` pins today's docket on a blank query, then lists matters, standalone cases, and clients, and matches conservative cross-case person mentions. `Tab` switches scope.
- **`+ Import Media`** — opens the import dialog for files. `Tools → Import Media Folder...` handles a whole folder.
- **`Acting As`** — the current named user. Every office write names this person. If nobody is set, Gideon shows the welcome dialog first.
- **`Tools`** — opens the menu: Import Media Files, Import Media Folder, Reference Binder (Local PDFs), @Mentions Triage, Import Charge Template Pack (JSON), Setup & Hardware, Load Demo Caseload, New Client, New Matter, New Setting, Switch Acting User.

The footer shows a short status message on the left and the open database file name on the right.

`Ctrl+K` opens or closes the search. `Esc` closes the popover and clears the text. `Up` and `Down` move the selection. `Enter` opens it.

### Today screen

Today is the daily court screen. The docket and the deadlines sit on the left; the selected setting's context panel fills the right side. There are four parts.

1. **Date and quick-entry strip** — `Today`, `< Week`, `< Day`, a `YYYY-MM-DD` date field, `Day >`, `Week >`, a summary such as `Friday | 10 settings | 7 upcoming deadlines`, `+ New Client`, and `+ New Setting`.
2. **Docket table** — one row per court setting for the selected day. Columns are `Time`, `For`, `Client`, `Matters / Charges`, `Custody`, and `Evidence Posture`. A custody value in custody or detained style is highlighted. A posture that says `disputed`, `missing`, or `sole` is highlighted. Click a row to select it.
3. **Deadlines panel** — overdue and upcoming deadlines, soonest first. Each row shows the due date, client, description, and a `Done` button. A date in the past is red. A date within two days is amber.
4. **Live context panel** — the selected setting, in place. It shows:
   - the action bar: `Log Outcome`, `+ Note`, `Contacted`, `Open Case`, `Copy`
   - the court, courtroom, and judge
   - client alerts, uncharged conduct, and the recorded outcome
   - each client contact (phone, email, address) with `Copy`
   - each matter: the case number with `Copy` and `Open`, charges, bond and credit for time held, and clickable custody and offer chips
   - open gaps and live disputes, or `No discovery linked` when the matter has no evidence case
   - setting notes, with author and preview

`Log Outcome` records the result and the next setting in one action.
`Contacted` records client contact for today.
`Open Case` switches to the Cases screen with that matter open.

### Cases screen

The first view is the caseload.

- A filter field, `+ New Client`, and `+ New Matter` sit above the list.
- Each row is either an **Office Matter** (with a client and a calendar) or an **Evidence Case** (a standalone case with discovery but no office matter).
- Click a row to open it. An empty office offers `Load Demo Docket & Discovery`.

When a matter or case is open, the workspace shows a header and four underlined tabs.

The header carries `< Caseload`, the client and caption with the court number, custody and offer chips (click a chip to advance it), `+ Add Files`, and `+ Add Folder`.

#### Tab 1: Client Sheet

The client sheet is one person's whole file on one page.

- Alerts and flags, then the coverage note.
- One block per cause number: bond, credit for time held, facts with cited passages, discovery received, flagged issues, and deadlines.
- A dated case log. Enter one line at a time, for example `9/3 APT: Met with client at jail.` The log shows both the day the thing happened and the day it was written.
- A cause filter: `All` or `This cause`.
- `Print Sheet` produces the one-page printable sheet.
- `Judgment` opens the resolution dialog.
- `Checklists` opens the procedural stage list for the matter.
- `Revise` or `Edit` corrects a field in place. `Clear` clears one. Every field is optional.

#### Tab 2: Discovery & Viewer

This tab is the intake and reading surface.

- `+ Add Files`, `+ Add Folder`, and drag-and-drop anywhere on the window add discovery.
- The source list shows each original, its review badge, and its processing state: `QUEUED`, `PROCESSING`, `FAILED`, or `COMPLETED`.
- A failed job offers `Retry Processing`. A processed source offers `Run Processing Now`.
- The viewer follows the selected source:
  - PDF pages render through `exprim`, with locator boxes drawn over the exact passage.
  - Audio plays in the embedded `rodio` deck. It has Play/Pause, Stop, `-5s`, `+5s`, scrub, and bounded segment playback for a selected transcript line.
  - Video opens at the exact millisecond in MPC-HC, `mpv`, or `vlc`. The video panel also shows retained keyframe stills with a step-through viewer.
- Passage search finds text across the case. The `Visual` / `Text` switch chooses the finder. A visual hit is a candidate still, ordered chronologically, not by a reported similarity number.
- Actions on a selected passage: `Reviewed`, `Verify`, `Reject`, `Link to Prop.`, `Cite on Sheet`, and `+ Priv. Note`.
- `Enrichment Sweep` opens the keyboard-driven passage classifier beside the live PDF or audio viewer.
- `Run Processing Now` and **Deep Analysis** start the queued media passes: cross-camera sync, visual finder indexing, diarization, scene OCR, acoustic events, and scene captions. Each pass shows its own hardware readiness.

#### Tab 3: Case Analysis

Five views share this tab:

- **Proof Outline** — each charge, its statutory elements, the propositions mapped to each element, and the source passages behind them. It shows independent reporting-lineage counts and structural readiness flags. `Print Proof Outline` produces the podium version.
- **Standing & Gaps** — what each element rests on, the sole source when there is one, live disputes, and analyzer gaps ordered by whether they touch a charge. `Find Tensions` runs the deterministic analyzers.
- **Timeline** — lanes stay separate. Raw time sits beside a proposed normalized time and its basis.
- **Witnesses & Cross** — each witness with their statements and the records that contradict, impeach, qualify, or corroborate them. `Print Cross Sheet` prints the Witness Statement and Impeachment Chart. `Cross Chapters` opens the privileged chapter builder. `Print Cross Plan` prints the prepared plan.
- **Privileged Issues** — issues, cross-examination points, investigation tasks, negotiation notes, mitigation themes, theories, and conclusions. This view is work product. `Open Statute` resolves a citation to an external official or LII page.

#### Tab 4: Brief & Export

This tab produces the files that leave the workspace.

- `Print Disclosable (HTML)` — a printable disclosable case report, with the protective-order banner.
- `Print Work File (Priv.)` — the printable complete file, for the defense team only.
- `Save Disclosable JSON` — a source-linked case export that never reads privileged tables.
- `Save Work File JSON` — the defense team's complete file, privileged analysis included.
- `Print Motion Timeline` — the filtered multi-lane timeline.
- `Print Witness Impeachment Sheet` — the podium impeachment chart.
- `Print Proof Outline` — the courtroom outline.

Every export header states what it left out and what it left unchecked: rejected material, unreviewed material, and sources under a protective order or redaction tier.

### Deadlines screen

The Deadlines screen lists every open deadline: due date, client, court number, description, and origin (`Statutory`, `Court Ordered`, or `Self Imposed`).
`+ New Deadline` records one. `Done` satisfies one.

### Enrichment Sweep

The sweep is a focused mode, not a tab.
It places the live PDF or audio viewer beside one passage at a time, so you can classify passages with the keyboard without leaving the original.
`F2` through `F8` set form, speaker, attributed person, temporal stance, time, location, and perception basis.
It closes back to the matter workspace.

### Dialogs

Every write opens a modal and returns to the same place:

- New Client, New Matter, New Setting, New Deadline
- Log Outcome, Quick Note
- Import Media, Link Evidence
- New Charge, New Proposition for an Element
- Record Judgment, Matter Checklists
- Cross Chapters, Mention Triage, Reference Binder
- Deep Analysis, Setup & Hardware
- Edit Field, Add Alert, Custody Period, Revise Note, New Issue, Add Contact, Switch Acting User

A first-run welcome dialog sets the acting user.

## Command-line interface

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

```sh
./target/debug-release/gideon --help
./target/debug-release/gideon view --help
```

### Cases and productions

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

Additional views take an extra identifier:

```sh
./target/debug-release/gideon view CASE_ID witness ENTITY_ID
./target/debug-release/gideon view CASE_ID proposition PROPOSITION_ID
./target/debug-release/gideon view CASE_ID brief trial
./target/debug-release/gideon view CASE_ID notes content CONTENT_ID
./target/debug-release/gideon view CASE_ID work-history ITEM_ID
```

See [`docs/standing.md`](docs/standing.md).

### Search, suggestions, review, and export

```sh
./target/debug-release/gideon search CASE_ID 'hatchback'
./target/debug-release/gideon suggest CASE_ID
./target/debug-release/gideon review CASE_ID queue
./target/debug-release/gideon review CASE_ID apply --target content --id CONTENT_ID --state verified --actor "A. Reyes" --locator "LOCATOR"
./target/debug-release/gideon export CASE_ID
./target/debug-release/gideon export CASE_ID --audience work-file
```

Courtroom export targets:

```sh
./target/debug-release/gideon export CASE_ID witness-cross ENTITY_ID --html
./target/debug-release/gideon export CASE_ID cross-plan ENTITY_ID --html
./target/debug-release/gideon export CASE_ID proof-outline --html
```

`export` defaults to the **disclosable** file, which never reads privileged tables.
`--audience work-file` produces the defense team's complete file.

See [`docs/export.md`](docs/export.md), [`docs/search.md`](docs/search.md), [`docs/review-workflow.md`](docs/review-workflow.md), and [`docs/suggestions.md`](docs/suggestions.md).

### Authoring and ingest

```sh
./target/debug-release/gideon author CASE_ID proposition --text "Morgan did not perceive the impact." --author "A. Reyes"
./target/debug-release/gideon author CASE_ID link \
  --from-kind content --from CONTENT_ID --relation supports \
  --to-kind proposition --to PROPOSITION_ID \
  --rationale "Morgan disputes awareness of any impact." \
  --author "A. Reyes"
./target/debug-release/gideon author CASE_ID charge \
  --label "Disorderly conduct" --element "..." --element "..." \
  --posture charged --citation "RCW 9A.84.030"
./target/debug-release/gideon ingest CASE_ID batch.json
```

### Office commands

```sh
./target/debug-release/gideon office init
./target/debug-release/gideon office seed
./target/debug-release/gideon office docket
./target/debug-release/gideon office sheet CLIENT_ID
./target/debug-release/gideon office mentions --tag immigration
./target/debug-release/gideon office list-templates --jurisdiction WA
./target/debug-release/gideon office import-templates examples/wa-sample-charge-pack.json --author "A. Reyes"
./target/debug-release/gideon office --help
```

The office layer is a sibling of the evidence kernel.
Only `office docket` and `office matter show` open the evidence database, and then only to read the standing of a linked case.

## Optional adapters and local inference

The adapters are separate binaries that emit `NormalizedBatch` JSON for `gideon ingest`:

```sh
cargo build --profile debug-release -p evidence-document --bin evidence-document
cargo build --profile debug-release -p evidence-audio --bin evidence-audio
cargo build --profile debug-release -p evidence-video --bin evidence-video
cargo build --profile debug-release -p evidence-trt --bin evidence-trt-broker
cargo build --profile debug-release -p evidence-trt --bin evidence-trt-speech-worker
```

Audio transcription runs natively on the CPU through `sherpa-onnx-offline` inside `evidence-trt-speech-worker`, with zero Python and no GPU required:

- **Default pack (`parakeet-tdt-0.6b-v3`, int8 ONNX):** fast CPU transcription across **25 European languages, including English (`en`) and Spanish (`es`)**, with automatic language detection and exact word timestamps.
- **Optional multilingual pack (`whisper-multilingual`, int8 ONNX):** runs through the *same* worker (`--model-kind whisper`) and the same bundled binary. It covers **99 languages** (including Mandarin and Cantonese `zh`, Arabic `ar`, Vietnamese `vi`, Korean `ko`, Tagalog `tl`, and Haitian Creole `ht`) and accepts explicit language forcing and code-switching.

For OCR, speech, diarization, visual-finder, acoustic, caption, and video packs on Windows (and local isolated developer installs through `scripts/install_dev.ps1`), see [`runtime/tensorrt/README.md`](runtime/tensorrt/README.md), [`scripts/package_windows_tensorrt.ps1`](scripts/package_windows_tensorrt.ps1), and [`scripts/build_windows_installer.ps1`](scripts/build_windows_installer.ps1).

## Windows installer and GPU OCR onboarding

Gideon ships a per-user Windows installer (`installer/`, built with `liminalkit`) in four editions:

- **CPU Edition (`Gideon-Setup-x64.exe`)** — a lean ~60 MB installer with `gideon`, `gideon-desktop`, the adapters, LGPL `ffmpeg`/`ffprobe`, `sherpa-onnx`, and an app-local `onnxruntime.dll` beside each worker binary (to avoid Windows `System32\onnxruntime.dll` collisions). It also offers optional portable **MPC-HC (`clsid2/mpc-hc`, GPLv3, with built-in LAV Filters)** for millisecond video seeking without admin rights. SHA-256-pinned model weights (`parakeet-tdt-0.6b-v3`, `siglip2-base-patch16-384`, `speaker-turns`) download on demand at install time. Quiet installs accept `--skip-speech-download`, `--skip-visual-download`, `--skip-diarization-download`, `--skip-acoustic-download`, and `--skip-caption-download`.
- **CPU Offline Edition (`Gideon-Offline-Setup-x64.exe`)** — bundles the CPU model packs inside the installer for air-gapped machines.
- **NVIDIA GPU OCR Edition (`Gideon-NVIDIA-Setup-x64.exe`)** — adds the TensorRT OCR broker, `lege-ocr`, and the `models/turbo-ocr` pack. When it finds an NVIDIA GPU, it offers to download NVIDIA's TensorRT runtime for that GPU (about 370 MB for an RTX 40) from NVIDIA's public package index. It checks every file against hashes pinned when the installer was built, then compiles the OCR engines. The PC needs **only an NVIDIA display driver** (R580 or newer) and one internet connection: no CUDA toolkit, TensorRT, OpenCV, or Visual C++ Redistributable.
- **NVIDIA Offline Edition (`Gideon-NVIDIA-Offline-Setup-x64.exe`)** — the same, with TensorRT and the weights inside the installer, for PCs that cannot reach the internet.

For local developer testing without touching your end-user `%LOCALAPPDATA%\Gideon` install, run `.\scripts\install_dev.ps1`. It stages an isolated `[DEV]` install under `.dev-install\`.

Every edition carries the Visual C++ runtime beside its programs, so it starts on a PC that never installed the VC++ Redistributable.

### Who needs what

| | Uses the NVIDIA edition | Builds the NVIDIA edition |
| --- | --- | --- |
| NVIDIA GPU, Turing (GTX 16 / RTX 20) or newer, and its display driver | yes | to run the packaging doctor (else `-SkipDoctor`) |
| Visual Studio 2022 with C++ (already needed for Rust) | — | yes |
| CUDA toolkit (`nvcc`, for TurboOCR's own `.cu` kernels) | — | yes, same major version as TensorRT |
| TensorRT SDK zip (free NVIDIA developer login) | — | yes |
| OpenCV `core`/`imgproc`/`imgcodecs` | — | built for you, statically |
| Ninja | — | fetched for you if Visual Studio has none |

Only the TensorRT SDK zip cannot be scripted from scratch, because NVIDIA puts it behind a free developer login.
Log in at <https://developer.nvidia.com/tensorrt>, choose **Download**, and take the **Windows ZIP** whose name matches your CUDA major version (`...-cuda-13.x...` for CUDA 13).
Save it to your Downloads folder or the repository root.

### Building and testing it locally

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

Step 1 keeps everything in `.sdk\` (gitignored; `$env:GIDEON_SDK_DIR` moves it) and writes `.sdk\windows-nvidia.json`, which steps 2 and the installer script read.
No SDK paths need passing.
Re-running it is cheap.
`-TensorRTZip`, `-TensorRTUrl` (a download link you copied while logged in), `-TensorRTDir`, `-CudaDir`, and `-OpenCVDir` override what it finds.

Step 2 fetches Lege at the `rev` that `Cargo.toml` pins, with its TurboOCR submodule, into `target\lege-src\<rev>`, and builds:

- **`turboocr-text.exe`**, TurboOCR's native C++ worker, with CMake and Ninja against the recorded SDKs, whatever the TensorRT major version. Its PP-OCRv6 tiny models come from the TurboOCR release and are SHA-256 checked. Every DLL it imports is found by walking its import table and copied beside it, along with TensorRT's engine builder for the chosen GPU architectures (`-TensorRTBuilderArchitectures`, `host` by default here). The result is cached in `target\turboocr\` and reused.
- **`lege-ocr`**, the Rust CLI, with `cargo install --git` at the same `rev`. It needs no GPU SDK, because it reaches TensorRT only through the broker.

The doctor then compiles the TensorRT engines and runs real OCR through the broker with the CUDA toolkit, TensorRT, and OpenCV removed from `PATH`.
A DLL the package lacks therefore fails on your machine instead of a user's.
Pass `-TurboOcrPayload` with a prebuilt TurboOCR bundle (or payload root) to skip building TurboOCR.

### Building the installers

```powershell
# The lean CPU installer (runs a quiet smoke install and a safe-uninstall check):
.\scripts\build_windows_installer.ps1 -Flavor cpu

# The NVIDIA installer, after step 1 above (TensorRT downloaded at install time):
.\scripts\build_windows_installer.ps1 -Flavor nvidia

# The NVIDIA offline installer (TensorRT inside):
.\scripts\build_windows_installer.ps1 -Flavor nvidia -TensorRTRuntime bundle
```

**How the download works.**
NVIDIA publishes the TensorRT runtime as a Python wheel on `pypi.nvidia.com` (no login): `tensorrt_cu13_libs-<version>-py3-none-win_amd64.whl`, about 2 GB because it holds an engine builder for every GPU generation.
When the installer is built, the script downloads that wheel once (cached in `.sdk\downloads`, checked against the SHA-256 on NVIDIA's index page), runs the packaging doctor on the wheel's own DLLs (a different signed build from the SDK zip's), then leaves them out of the payload and writes `tensorrt-runtime-lock.json`.
That file holds the wheel's URL and size, and the size and SHA-256 of `nvinfer`, `nvonnxparser`, and every engine builder.
At install time, the installer reads the wheel's zip directory with HTTP range requests and streams only the members the user's GPU needs (`nvidia-smi` gives its compute capability; a GPU TensorRT has no builder for gets the PTX builder).
It uses Windows' own TLS and proxy settings.
Each file must match the lock before it is moved into place and added to the OCR pack's checksummed `manifest.json`, which the broker verifies again before every load.
If the download fails or is declined, Gideon installs without GPU OCR, and **Tools → Setup & Hardware...** says to run Setup again.
A quiet install takes `--skip-trt-download` and `--skip-trt-compile`.

For the offline installer: TensorRT 11 splits its engine builder into one 120–460 MB DLL per GPU generation, and a GPU without its builder cannot compile its first engine.
The installer therefore ships the builders for Turing, Ampere, Ada, and Blackwell (`-TensorRTBuilderArchitectures 75,86,89,120`) by default.
`host` makes a much smaller installer for your own GPU only.
NVIDIA's TensorRT license allows redistributing its runtime `.dll` files inside an application. The package records the notice in `lege-ocr\licenses\`.

Both NVIDIA installers compile TurboOCR's CUDA kernels for each of those generations (`-CudaArchitectures`), so no driver has to compile PTX, which would need a driver as new as the CUDA toolkit used here.

The installer places program files in `%LOCALAPPDATA%\Programs\Gideon` (no UAC prompt) and initializes `evidence.sqlite` and `office.sqlite` in `%LOCALAPPDATA%\Gideon` (preserved untouched on upgrade and uninstall).
When it detects an NVIDIA GPU through `nvidia-smi`, it writes a machine-specific `runtime-config.json` and runs `evidence-trt-broker doctor` to compile and cache the TensorRT engines once per GPU and driver.
Inside `gideon-desktop`, **Tools → Setup & Hardware...** shows GPU and OCR readiness and lets you compile or re-verify engines after a driver or GPU change.
Scanned PDFs dropped into Gideon start the local broker on demand and queue for GPU OCR when it is ready.

## Tests and checks

```sh
cargo fmt --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --all-features
```

The tests are written as assertions about the domain rules.
For example, `a_disclosable_export_carries_no_privileged_material` and `timeline_keeps_competing_lanes_and_raw_time`.
Every integration file builds an in-memory store and seeds a fixture.

GitHub Actions runs the same checks on Windows and Ubuntu for every push to `main` and every pull request (`.github/workflows/ci.yml`).
A `v*` tag runs the release workflow, which builds the Windows portable zip and CPU installer, the macOS app and DMG, and one `SHA256SUMS` file (`.github/workflows/release.yml`).

## License and third-party notices

Gideon source code is licensed under **AGPL-3.0-or-later** (see [`LICENSE`](LICENSE)).

Bundled and optional third-party runtimes and downloadable model weights keep their upstream licenses (copied into `licenses/` in packaged Windows builds):

| Component | Purpose | License |
| --- | --- | --- |
| FFmpeg (`ffmpeg` / `ffprobe` LGPL shared) | Audio and video demuxing, keyframe extraction | LGPL-2.1+ |
| MPC-HC (`clsid2/mpc-hc` portable + built-in LAV Filters) | Optional bundled external video player with `/start <ms>` seeking | GPL-3.0 |
| `sherpa-onnx` + ONNX Runtime | Native CPU speech and diarization engine | Apache-2.0 / MIT |
| NVIDIA `parakeet-tdt-0.6b-v3` (int8 ONNX) | Default 25-language CPU speech pack (including English and Spanish) | CC-BY-4.0 |
| OpenAI Whisper ONNX (`whisper-multilingual`, optional) | Optional 99-language CPU speech pack | MIT |
| Google `siglip2-base-patch16-384` (int8 ONNX) | Visual keyframe finder embeddings | Apache-2.0 |
| PyAnnote Segmentation 3.0 + WeSpeaker VoxCeleb | Anonymous `SPEAKER_nn` diarization turns | MIT / Apache-2.0 / CC-BY-4.0 |
| CED-Small AudioSet (optional) | Non-speech acoustic event tagging | Apache-2.0 |
| `llama.cpp` + Qwen2.5-VL-3B-Instruct GGUF (optional) | Bounded VLM scene skim captions | MIT / Apache-2.0 |
| NVIDIA TensorRT Runtime DLLs (NVIDIA edition only) | Local GPU OCR acceleration (`turbo-ocr`) | NVIDIA TensorRT SLA |

*Local research checkouts such as `lingbot-map/` and `siglip/` are excluded through `.gitignore` and are not shipped in the repository or the installers.*

## Further reading

- [`docs/domain-rules.md`](docs/domain-rules.md) — the rules that constrain the program
- [`docs/standing.md`](docs/standing.md) — what each charge element rests on
- [`docs/review-workflow.md`](docs/review-workflow.md) — review states and verification rules
- [`docs/authoring.md`](docs/authoring.md) — writing propositions and links into a case
- [`docs/export.md`](docs/export.md) — disclosable versus work-file export
- [`docs/search.md`](docs/search.md) — full-text search
- [`docs/suggestions.md`](docs/suggestions.md) — deterministic analyzers
- [`docs/normalized-input.md`](docs/normalized-input.md) — the adapter input contract
- [`docs/enrichment.md`](docs/enrichment.md) — the enrichment sweep
- [`collation-first-plan.md`](collation-first-plan.md) — the design thesis
