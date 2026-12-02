# Evidence TensorRT runtime

`evidence-trt-broker` is the single local inference boundary used by the
document, audio, and video adapters. On Windows its namespaced endpoint is a named pipe. The
broker verifies every installed model pack before serving, supervises one
native worker process per resident model, and evicts least-recently-used models
to stay within the configured VRAM budget. It never selects another backend
after an error. A pack's `runtime` names its worker family: `tensor_rt`,
`tensor_rt_llm`, or `native_cpu` for a worker that owns no GPU engine at all
(the speech pack). Every family is checksummed, revision-pinned, probed and
admitted the same way; `estimated_vram_bytes` is simply resident memory for a
CPU pack.

Each worker speaks the versioned `evidence.trt` framed protocol over standard
input/output. A frame is a little-endian `u32` JSON length, a little-endian
`u64` payload length, the JSON request envelope, and the binary payload. A
worker must perform a real engine load and inference probe before answering a
`load` request successfully. Inference operations are typed: page OCR, image
and text embedding, image detection, audio transcription, and bounded image
captioning.

## Model packs

Every direct child of the models directory is one pack with a `manifest.json`:

```json
{
  "schema_version": 1,
  "id": "siglip2-base-patch16-384",
  "revision": "immutable-export-revision",
  "provider": "Google",
  "license": "Apache-2.0",
  "runtime": "tensor_rt",
  "worker": "bin/siglip-worker.exe",
  "worker_args": [],
  "operations": ["embed_image", "embed_text"],
  "estimated_vram_bytes": 2147483648,
  "artifacts": [
    {
      "role": "worker",
      "path": "bin/siglip-worker.exe",
      "sha256": "64-lowercase-hex-digits"
    },
    {
      "role": "engine",
      "path": "models/image.engine",
      "sha256": "64-lowercase-hex-digits"
    }
  ]
}
```

The worker and every engine/tokenizer/dictionary asset must be pack-relative
and checksummed. Absolute paths and parent-directory traversal are rejected.
The caller supplies the expected revision on every inference; the broker
rejects a request if it differs from the verified manifest.

The intended installed packs are:

- TurboOCR/PP-OCR for `page_ocr`;
- SigLIP for `embed_image` and `embed_text`;
- YOLO for `detect_image`;
- NVIDIA `parakeet-tdt-0.6b-v3` (int8 ONNX via `sherpa-onnx-offline`) for
  `transcribe_audio` (default CPU pack, covering English, Spanish, and 23
  other European languages; an optional `whisper-multilingual` ONNX pack via
  the same worker handles 99 languages including non-European languages and
  Spanglish);
- Qwen-VL through TensorRT-LLM for `caption_image`.

## Speech: Parakeet v3 and optional Whisper ONNX packs

`parakeet-tdt-0.6b-v3` (`int8` ONNX, CC-BY-4.0 weights) is the default CPU
speech pack served by `evidence-trt-speech-worker` via `sherpa-onnx-offline`.
It runs locally on CPU with word/token timestamps across 25 European languages
(including English and Spanish), and reports `speaker: None` and
`confidence: None` because the transducer engine emits neither.

For cases requiring languages outside those 25 European languages (for example
Arabic, Mandarin, Haitian Creole, Vietnamese, or mixed-language Spanglish),
install an optional Whisper ONNX pack using the same `evidence-trt-speech-worker`
binary with `--model-kind whisper`:

```sh
evidence-trt-speech-worker pack \
  --model-kind nemo-transducer \
  --model-dir parakeet-tdt-0.6b-v3-int8 \
  --sherpa-bin /path/to/sherpa-onnx-offline.exe \
  --out models/parakeet-tdt-0.6b-v3

# Optional 99-language Whisper ONNX pack:
evidence-trt-speech-worker pack \
  --model-kind whisper \
  --id whisper-multilingual \
  --model-dir whisper-small-onnx \
  --sherpa-bin /path/to/sherpa-onnx-offline.exe \
  --out models/whisper-multilingual
```

`pack` copies the ONNX weights, token vocabulary, `sherpa-onnx-offline`
executable, license files, and `evidence-trt-speech-worker` into the pack,
computes the content revision hash, writes `manifest.json` with
`"runtime": "native_cpu"`, and verifies the manifest the way the broker does.
The load probe runs a real one-second silent WAV decode end to end before the
broker admits the pack. The resulting directory is handed to
`package_windows_tensorrt.ps1` through `-ModelPacks` like any other pack.

## Windows package

Run `scripts\setup_windows_nvidia_sdk.ps1` once first: it finds or prepares
the TensorRT SDK, CUDA toolkit and OpenCV that TurboOCR's native worker builds
against, and records them in `.sdk\windows-nvidia.json` (see the root README,
"Who needs what").

The OCR payload is then built from GitHub: the script fetches Lege at the `rev`
`Cargo.toml` pins for `rfd`, with its TurboOCR submodule
(`liminalism/TurboOCR`), compiles `turboocr-text.exe` with CMake and Ninja,
fetches its release models, copies every DLL its import table names plus
TensorRT's engine builders for `-TensorRTBuilderArchitectures`, and builds
`lege-ocr`. Pass `-TurboOcrPayload` instead to use a prebuilt bundle. Gideon
converts the payload into the checksummed `turbo-ocr` broker pack
automatically; pass only the other exported model packs:

```powershell
.\scripts\package_windows_tensorrt.ps1 `
  -Flavor nvidia `
  -OutputDirectory target\gideon-nvidia -ReplaceOutput `
  -ModelPacks D:\models\siglip,D:\models\yolo,D:\models\parakeet-tdt-0.6b-v3,D:\models\qwen `
  -TensorRTLLMVersion 1.1

# Or build the self-extracting Windows installer (CPU or NVIDIA flavor):
.\scripts\build_windows_installer.ps1 -Flavor cpu
.\scripts\build_windows_installer.ps1 -Flavor nvidia
```

`-TensorRTRuntime download` leaves NVIDIA's TensorRT DLLs out of the package
and writes `tensorrt-runtime-lock.json` instead: the doctor runs on the DLLs of
NVIDIA's `tensorrt-cu<major>-libs` wheel from `pypi.nvidia.com`, and the lock
pins the wheel and each member's size and SHA-256, for `gideon-installer` to
fetch the runtime and the one engine builder the user's GPU needs, and add
them to this pack's manifest once they match. `build_windows_installer.ps1
-Flavor nvidia` uses it by default.

`-TensorRTVersion` and `-Gpu` default to the bundled TensorRT and this PC's GPU.
The doctors run with the CUDA toolkit, TensorRT and OpenCV taken off `PATH`, as
on an end user's PC.

Staging fails if either doctor fails. The Lege doctor runs real OCR inference;
the Evidence doctor verifies every manifest and requires every worker's real
load probe. On end-user machines, `gideon-installer` probes the local NVIDIA GPU
via `nvidia-smi` (no CUDA Toolkit required — only the NVIDIA display driver),
writes a host-specific `runtime-config.json`, and runs `evidence-trt-broker doctor`
to compile and cache the TensorRT engines once per GPU/driver/path (re-runnable
later in `gideon-desktop` under **Tools → Setup & Hardware...**). `gideon-desktop`
starts `evidence-trt-broker` on demand when a scanned PDF is queued and stops it
on exit. `run_windows_tensorrt.ps1` starts the packaged broker manually. No Python
runtime or network model lookup is included. `run_windows_document.ps1`
invokes the packaged document adapter and points Lege at that same `turbo-ocr`
pack, avoiding a second copy of TensorRT, OpenCV, and the OCR graphs.
