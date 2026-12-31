# Third-party notices / Atribuciones

## Local transcription / Transcripción local

- transcribe.cpp and its Rust bindings `transcribe-cpp` 0.6.0 (Handy Computer), with ggml: MIT.
  https://github.com/handy-computer/transcribe.cpp . Linked statically; Vulkan backend on Windows and Linux, Metal on macOS,
  CPU as the fallback.
- TinyASR (`apps/desktop/src-tauri/vendor/tinyasr`, commit `c2e03f26442ab2e4b9e14c3919a85eede2f86d84`): Apache-2.0.
  https://github.com/dkaraush/tinyasr . License retained in `apps/desktop/src-tauri/vendor/tinyasr/LICENSE`.
- Vulkan loader (`vulkan-1.dll`, provided by the graphics driver; import library from the LunarG Vulkan SDK): Apache-2.0.
- Models are not bundled; users download them from Hugging Face on demand (pinned revision, SHA-256 checked).
  Each model keeps its own license, as stated on its model card:
  - Parakeet TDT 0.6B v3 (NVIDIA), CC-BY-4.0. GGUF: `handy-computer/parakeet-tdt-0.6b-v3-gguf`.
  - Whisper large-v3-turbo (OpenAI), MIT. GGUF: `handy-computer/whisper-large-v3-turbo-gguf`.
  - Cohere Transcribe 2.0 and 2.0 Nano (Cohere Labs), Apache-2.0. GGUF: `handy-computer/cohere-transcribe-2.0-gguf`,
    `handy-computer/cohere-transcribe-2.0-nano-gguf`.
  - Qwen3-ASR 0.6B and 1.7B (Qwen), Apache-2.0 as stated by the GGUF cards. GGUF: `handy-computer/Qwen3-ASR-0.6B-gguf`,
    `handy-computer/Qwen3-ASR-1.7B-gguf`.
  - Nemotron 3.5 ASR Streaming 0.6B (NVIDIA), OpenMDW-1.1. GGUF: `handy-computer/nemotron-3.5-asr-streaming-0.6b-gguf`.
  - Parakeet Unified English 0.6B (NVIDIA), NVIDIA Open Model License. GGUF: `handy-computer/parakeet-unified-en-0.6b-gguf`.
  - Granite Speech 5.0 470M TurboCTC (IBM Granite), Apache-2.0. GGUF conversion by a third party, not an official IBM
    release: `17slever17/granite-speech-5.0-470m-turboctc-multilingual-GGUF`.
  - Silero VAD v6.2 (Silero Team), MIT. GGUF: `handy-computer/silero-vad-v6.2-gguf`.
  - TinyASR model packs (`en-es-it-pt.tzf`, `silero_vad.onnx`, `tinylid.bin`, `tinypar.tpar`), Apache-2.0:
    `TelegramMessenger/TinyASR`.
  - Models the user imports or picks from the Hugging Face cache are the user's responsibility.
- The speech pipeline (VAD thresholds, release tail, minimum padding), the GPU health ledger, pause-aware chunking,
  deterministic transcript cleanup and two-tier retention follow Hex by Anomaly (https://github.com/anomalyco/hex), MIT.
  No Hex source is included from that project.
- Silence auto-stop and orphan temp cleanup are inspired by Lightsper (see the module comments in `autostop.rs` and `temp_sweep.rs`).

## Other components / Otros componentes

- What's new card (`apps/desktop/src/whats-new/`): designed by Kevin for Syka Legacy (commit 13a3419), ported
  with its drawings and CSS unchanged; content and imports adapted for Whisperra (formerly Whispera).

- Rare UI folder: Swami Malode, MIT. Original license: `apps/desktop/vendor/LICENSE`.
  https://github.com/swamimalode07/rare-ui . Preserved source and adapted ControlledFolder.
- Grid Reveal: Swami Malode / [Rare UI](https://www.rareui.com/components/gridreveal),
  MIT + Commons Clause + Attribution (2026). Used inside Whispera, not as a component library.
  Source and full license retained in `apps/desktop/vendor/edge-drop/src/components/grid-reveal.tsx`
  and `grid-reveal.LICENSE`. Local changes adapt styling and pause hidden animations.
- Live dictation pill (`apps/desktop/src/dictation-pill-gl.ts`): WebGL2 port of the "blood" pill from Hex by
  Christopher Langton (https://github.com/kartikkabadi/hex, `src/rune_hud/blood.wgsl` and `blood.rs`), MIT,
  Copyright (c) 2026 Christopher Langton. Shader, geometry and motion constants are kept; the host and colour
  uniforms changed.
- Provider and model icons (`apps/desktop/public/model-icons/`): LobeHub, MIT, Copyright (c) 2023 LobeHub. License:
  `apps/desktop/public/model-icons/LICENSE`. The README uses the same icons placed on a dark tile in
  `docs/assets/icons/`, with a copy of the license. The logos are trademarks of their respective owners and are used
  only to identify each provider or model.
- Dictation sounds (`apps/desktop/public/sound-lab/`): the ten start and stop pairs are generated with Bencho Sounds
  by Lorenzo Cabra (https://github.com/cabralorenzo/bencho), MIT, Copyright (c) 2026 Lorenzo Cabra. License:
  `apps/desktop/public/sound-lab/BENCHO-LICENSE.txt`; generation details in `SOURCES.md` there.
- Earlier Pop and Marimba sounds came from Handy by CJ Pais (2025), MIT. Their files were replaced by the Bencho
  pairs; `HANDY-LICENSE.txt` is still shipped in the same folder.
- Geist font (`apps/desktop/vendor/edge-drop/src/components/geist.woff2`): The Geist Project Authors
  (https://github.com/vercel/geist-font), SIL Open Font License 1.1. License: `Geist-LICENSE` next to the font.
- Instrument Sans: SIL Open Font License 1.1, distributed by @fontsource-variable/instrument-sans.
- Lucide icons: ISC; React: MIT; Tauri: MIT/Apache-2.0; Motion: MIT; React Aria: Apache-2.0; Base UI: MIT;
  three.js: MIT; liquid-gooey: MIT; class-variance-authority: Apache-2.0; tailwind-merge: MIT;
  tokio-tungstenite: MIT; futures-util: MIT OR Apache-2.0.
  npm and Cargo lockfiles identify exact dependency versions. Dependencies retain their own licenses.
- The repository owner's Mirel styles and frontend resource adaptations are included with explicit MIT
  redistribution authorization granted on 2026-09-18. Third-party upstream rights are not overridden.
- The Cristal icon and the dog icon (`apps/desktop/src-tauri/icons/perro/`, `apps/desktop/public/whisperra-dog.svg`)
  are project assets.

Before public release, review the complete dependency license inventory, including transitive packages.
This notice is attribution, not a claim that a complete legal audit has been performed.
# Screen recording

## Clipboard library

Edge Drop renderer: Deepender25, Apache-2.0, revision
469fd0d56d8d4073ed5a6fbcab36953db8203cae.
Source: https://github.com/Deepender25/Edge-Drop . License retained in
apps/desktop/vendor/edge-drop/LICENSE and distributed with library assets.
Whispera modifies filters, settings chrome and the native bridge.
Plus Jakarta Sans and JetBrains Mono fonts: SIL Open Font License 1.1.
Framer Motion and Zustand: MIT; GSAP: see its retained package license.
drag-rs 2.1.1: CrabNebula Ltd., MIT OR Apache-2.0.
Source: https://github.com/crabnebula-dev/drag-rs . No Electron runtime is launched.


The screen recorder launches FFmpeg as a separate executable, obtained through
`ffmpeg-static` 5.3.0. Its Windows binary is the Gyan.dev FFmpeg 6.1.1 essentials
build (GPL v3). Its license and build/source information are included alongside
the executable as `bin/ffmpeg.LICENSE` and `bin/ffmpeg.README`.
FFmpeg source revision: https://github.com/FFmpeg/FFmpeg/commit/e38092ef93
Binary distributor and corresponding build sources: https://www.gyan.dev/ffmpeg/builds/
Preserve these notices and review the binary's GPL redistribution requirements
before distributing an installer containing it.

`clipboard-win` 5.4.1 provides Windows file clipboard access (MIT OR Apache-2.0).
Source and license: https://github.com/DoumanAsh/clipboard-win
