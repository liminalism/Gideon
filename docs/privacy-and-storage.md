# Privacy, Storage, and Licensing

Gideon is local-first case management and evidence software for public
defenders. This document explains where your information lives, what protects
it, what does not, and which third-party components are involved.

## Where your files live

### Standard install (Windows)

| Location | What is there |
| --- | --- |
| `%LOCALAPPDATA%\Gideon\evidence.sqlite` | Case records, discovery metadata, passages, and privileged work product. |
| `%LOCALAPPDATA%\Gideon\office.sqlite` | Office administration: clients, matters, settings, and deadlines. It is a separate database from the case work product. |
| `%LOCALAPPDATA%\Gideon\exports-temp\` | Temporary HTML print previews with random names. Files are removed after use, and stale ones are swept automatically. |
| `~/gideon-files\` (`C:\Users\<you>\gideon-files`) | The managed copies of originals you imported with **Keep a local copy** or **Move into Gideon storage**. |

On macOS the data folder is `~/Library/Application Support/Gideon`; on Linux it
is `~/.local/share/gideon`.

### Portable install

When a `.portable` marker sits beside the executables, Gideon keeps everything
in that folder instead:

- `data\` - the databases and `exports-temp\`,
- `gideon-files\` - the managed originals.

Nothing is written to AppData or the Windows Registry. The program's footprint
is the folder itself, which is why a portable install can run from a USB drive
with no administrator rights.

### What leaves the computer

Nothing leaves automatically. Gideon runs offline and sends no telemetry,
analytics, or crash uploads. Case information leaves only when you export a file
and choose to share it.

## Confidentiality and security disclosures

These are honest limits, not marketing. Read them before storing real client
material.

1. **No application-level encryption in v0.4.** Gideon does not encrypt its
   databases or managed originals itself yet. Anyone who can read the disk can
   read the case data. Protect the computer with full-disk encryption
   (BitLocker on Windows, FileVault on macOS, LUKS on Linux) and a
   password-protected operating-system account. Treat backups and USB drives
   the same way.

2. **"Acting As" is authorship, not authentication.** The name you choose is
   recorded as the author of a change. It is not a login and does not separate
   users from one another. Where real separation between people is needed, use
   separate operating-system accounts.

3. **External applications can leave traces.** Opening a file in an external
   viewer (PDF reader, video player) or printing through a browser may create
   recent-file entries, thumbnails, or browser caches outside Gideon's control.
   Gideon's own temporary exports are randomized and cleaned up, but the
   operating system and other programs keep their own history.

4. **Offline operation.** There is no account and no cloud. No automatic
   crash reports or case-data telemetry are sent. Anything shared leaves only
   because you export or send it.

5. **Post-quantum encryption is a planned follow-up.** When at-rest encryption
   is added to Gideon, it is intended to use post-quantum-ready primitives.
   That work is not in this release; do not assume it is present.

### Practical advice

- Use full-disk encryption on every laptop, desktop, and backup drive.
- Lock the screen when you step away.
- Keep portable drives physically secure and copy them only while Gideon is
  closed.
- Verify exported disclosable files before sending; Gideon labels what each
  export left out or left unchecked.

## Third-party components and licensing

Gideon's own source is licensed under the **GNU Affero General Public License
v3.0 or later** (AGPL-3.0-or-later). See `LICENSE`.

Third-party components keep their upstream licenses. Before publishing a build,
verify each item below.

### Licensing verification checklist

- [ ] **AGPLv3 (Gideon itself)** - `LICENSE` is present and the build's source
      availability obligations are met. Modifications offered over a network
      must offer corresponding source.
- [ ] **SQLite (bundled through `rusqlite`)** - SQLite is in the public domain.
      Confirm the `bundled` feature is what the build links and that no other
      SQLite copy is shipped.
- [ ] **Exprim (PDF rendering/extraction)** - Apache-2.0. Confirm the pinned
      revision's license file is included.
- [ ] **Lege OCR** - AGPL-3.0-or-later. Confirm the pinned revision matches the
      one Gideon builds against and that its notice is included.
- [ ] **FFmpeg / FFprobe (optional media pack)** - LGPL-2.1+ shared build.
      Confirm the LGPL notice and that users can replace the library.
- [ ] **MPC-HC (optional portable video player)** - GPL-3.0. Include its source
      offer and license text when bundled.
- [ ] **Model weights (optional packs)** - each pack's license is shown during
      setup and in the lock file, for example parakeet-tdt-0.6b-v3
      (CC-BY-4.0), SigLIP 2 (Apache-2.0), speaker-turns
      (MIT/Apache-2.0/CC-BY-4.0), and Qwen2.5-VL (Apache-2.0). Do not redistribute
      weights whose license forbids it.
- [ ] **NVIDIA TensorRT (optional GPU pack)** - covered by the NVIDIA TensorRT
      Software License Agreement. It is downloaded from NVIDIA or shipped under
      that agreement, never relicensed as Gideon's.
- [ ] **Bundled `licenses/` folder** - packaged Windows builds copy the
      upstream texts here. Confirm it exists in the artifact you publish.

When in doubt, keep the upstream license text with the component and do not
strip notices from the packaged build.
