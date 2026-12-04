# Gideon Quick-Start Guide

Gideon keeps your cases, discovery, and notes on your own computer. You do not
need an account, an internet connection, or any developer tools to use it.
This guide is written for public defenders and support staff, not programmers.

## 1. Installing Gideon

### What you need

- A Windows computer (Windows 10 or 11) for the ready-made installer.
- At least 8 GB of memory is comfortable. A graphics card is **not** required:
  built-in CPU OCR reads scanned pages on any computer.
- No administrator password for the standard per-user install. Gideon installs
  into your own user profile.

### Standard installation (Windows)

1. Download `Gideon-Setup-x64.exe`.
2. Double-click it. Windows may ask whether you want to run it; see the note
   about unsigned programs below.
3. On the welcome screen you normally only need to press **Install Gideon**.
   - **Standard installation** is always included: case management, court
     calendar, the embedded PDF viewer, document search, and CPU OCR.
   - **Optional media processing** adds offline audio transcription, speaker
     separation, and video indexing. Leave it checked unless you are short on
     disk space.
   - **Optional NVIDIA GPU acceleration** appears only when your computer has a
     supported NVIDIA graphics card. It makes OCR faster; it is never required.
   - Everything technical (install folder, individual model packs, diagnostics)
     lives under **Advanced settings & diagnostics**, which is collapsed by
     default. You can ignore it.
4. When setup finishes, press **Launch Gideon**.

Upgrading or uninstalling never deletes your case databases or the files Gideon
manages for you. Setup preserves existing data on purpose.

### Portable Windows ZIP

Use the portable ZIP when you want Gideon on a USB drive or in a plain office
folder without installing anything.

1. Unzip `gideon-<version>-windows-portable.zip`.
2. Open the unzipped folder and double-click `gideon-desktop.exe`.

The folder contains a `.portable` marker. Because of it, Gideon creates:

- `data\` for your case databases, and
- `gideon-files\` for the original discovery files it manages,

right beside the program. Nothing is written to AppData or the Windows
Registry, so moving or backing up the whole folder moves your cases with it.
Close Gideon before copying or unplugging the drive.

### "Windows protected your PC": unsigned executables

Gideon's Windows programs are not signed with a commercial code-signing
certificate. Microsoft SmartScreen may therefore show a blue **"Windows
protected your PC"** screen the first time you run the installer or the
portable program. This is a reputation warning about an unsigned program, not a
virus alert.

- Choose **More info**, then **Run anyway**.
- If your office requires approval, an administrator can verify the download
  against the SHA-256 checksum published beside it.

### Platform support status

| Platform | Status |
| --- | --- |
| Windows 10/11 | Primary platform. Installer and portable ZIP are provided. |
| macOS | Supported when built from source. The app is unsigned, so the first launch needs right-click → **Open**. |
| Linux | Supported when built from source. |

## 2. Your first launch: the Demo Case

The first time Gideon opens you are asked to choose an **Acting As** name. This
is the name recorded as the author of notes and work product; it is not a login.

Gideon includes a built-in Demo Case so you can try every screen with realistic
material. Use **Load Demo Caseload** (on the caseload screen or under
**Tools**) to open it. The demo includes conflicting witness accounts, a
superseding report, an interrupted recording, missing referenced evidence, and
a charged offense beside a lesser offense. Nothing in the demo is real, and you
can delete it when you are done.

## 3. Creating your first case

Work from the main window. Each step opens a short form; every field is
optional, so you can add detail later.

1. **New Client** records the person you represent.
2. **New Matter** (case) records the court, case number, charges, and links
   the client to the case.
3. **New Setting** (court date) records an appearance, its date, time, and
   courtroom.
4. **New Deadline** records a due date. Deadlines appear on the Deadlines
   screen with their origin: `Statutory`, `Court Ordered`, or `Self Imposed`.
   Mark one **Done** when it is satisfied.
5. **Quick Note** or the Notes panel records a case note. Notes are part of
   your privileged work product.

Open the case from the caseload list and you will see the four working tabs:
Client & Case, Discovery & Viewer, Case Analysis, and Brief & Export.

## 4. Importing discovery

Open your case and go to **Discovery & Viewer**.

- **+ Add Files** imports individual files. **+ Add Folder** imports a whole
  folder. You can also drag files onto the window.
- Gideon handles PDFs (scanned, text, or a mix), images (TIFF, JPEG, PNG), plain
  text and sidecar files, DOCX, and ZIP archives.

### What happens to your original files

When you import, choose one of these:

- **Keep a local copy** - Gideon copies the original into `~/gideon-files`
  (`C:\Users\<you>\gideon-files` on Windows) and works from that managed copy.
  Your source folder is left untouched. This is the safest choice.
- **Move into Gideon storage** - the original is moved into Gideon's storage.
  Use this when you want one authoritative copy and do not need the file where
  it was.
- **Reference existing files** - Gideon records where the file already lives
  and does not copy it. Use this for large or already-archived material, but be
  aware that moving or deleting the original later breaks that reference.

In portable mode, the managed copy lives in `gideon-files\` next to the program
instead of in your home folder.

### The Production Receipt

Every import writes a **Production Receipt**. It records what came in, when,
from which batch, and what Gideon did with each file (imported, skipped as a
duplicate, or failed). Keep it with the production it came from: it is your
record that a disk was received and processed. A file that arrives again with
identical bytes is recognized and does not create a duplicate case record, but
the receipt still records the event.

### Background OCR

Scanned pages are read by OCR in the background so the window stays usable.

- Each source shows `QUEUED`, `PROCESSING`, `COMPLETED`, or `FAILED`.
- **Pause** stops new OCR work; **Resume** continues it. OCR is CPU work and
  can make a laptop warm and its fan loud, so pausing during a hearing or a
  video call is normal.
- A failed job offers **Retry Processing**.
- On an NVIDIA computer, GPU acceleration speeds this up. Without one, OCR
  simply takes longer; nothing is missing.

## 5. Searching discovery

Use search (or **Ctrl+K** for the global search) to find text across the case.

- Put a phrase in quotation marks for an exact phrase, for example
  `"hands on the wheel"`.
- Narrow results by source, production, date, review badge, or tag.
- Gideon searches only what it has indexed. The coverage line tells you how
  much of the case is indexed, so you know when a result set is partial rather
  than assuming everything was searched.
- Click a result to jump straight to the highlighted page, or to the matching
  timestamp in audio and video.
- Always check an important passage against the original. The viewer shows the
  locator box over the page or the segment in the recording, and **Verify** marks
  that you confirmed it.

Visual search finds keyframe stills in video. It returns candidates in time
order, not a similarity score, so review them yourself.

## 6. Preparing for court

The **Case Analysis** tab holds the courtroom tools:

- **Proof Outline** - each charge, its statutory elements, the propositions
  mapped to each element, and the passages behind them. It flags structural
  gaps, such as an element resting on a single reporting lineage.
- **Standing & Gaps** - what each element rests on, the sole source when there
  is one, live disputes, and gaps ordered by whether they touch a charge.
- **Timeline** - competing accounts stay in separate lanes (recorded, police
  narrative, witness, client), with raw time shown beside any normalized time.
- **Witnesses & Cross** - each witness beside the records that contradict,
  impeach, qualify, or corroborate them, so you can compare witnesses
  side by side. **Print Cross Sheet** produces the witness statement and
  impeachment chart; **Cross Chapters** builds cross-examination chapters;
  **Print Cross Plan** prints the prepared plan.
- **Privileged Issues** - issues, cross points, investigation tasks,
  negotiation notes, mitigation themes, theories, and conclusions. This is work
  product.

Charge and element mapping happens from the charge list: add each charge with
its elements in statutory order, then map propositions to an element as
`supports`, `opposes`, `uncertain`, or `excluded`.

### Keeping privileged work separate from disclosable exports

Go to **Brief & Export** when material leaves the office.

- Disclosable outputs - **Print Disclosable (HTML)** and
  **Save Disclosable JSON** - are built from discovery only. They cannot read
  your privileged work product.
- Work-file outputs - **Print Work File (Priv.)** and **Save Work File JSON** -
  are for the defense team only and include your analysis.
- Every export header states what it left out and what it left unchecked:
  rejected material, unreviewed material, and sources under a protective order
  or redaction tier.

Mark a production or source `redact_before_client_copy` or
`counsel_only_protective_order` before exporting, and read the warning banner.

## 7. Backing up and restoring

Your whole workspace is a small number of files and folders.

### Standard install (Windows)

Close Gideon, then copy your data folder:

- `%LOCALAPPDATA%\Gideon` (the databases), and
- `~/gideon-files` (`C:\Users\<you>\gideon-files`, the managed originals).

### Portable install

Close Gideon, then copy the whole unzipped folder. It contains `data\`,
`gideon-files\`, and the programs.

### Restoring on a new computer

1. Install (or unzip) Gideon on the new computer.
2. Close Gideon completely.
3. Copy the backed-up `data` folder and `gideon-files` folder into the same
   locations, replacing the fresh empty ones.
4. Start Gideon. Your clients, cases, notes, and discovery are back.

Back up to an encrypted drive, and treat every backup as confidential - it
contains the same case information as the original. See
[PRIVACY-AND-STORAGE.md](privacy-and-storage.md) for how Gideon stores data and
what it does and does not protect.
