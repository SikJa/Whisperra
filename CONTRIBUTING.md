# Contributing / Colaborar

Use a branch and pull request. Describe behavior changes, include tests, and preserve original recordings.
Use public audio fixtures or explicitly consented recordings; never attach private audio, keys, database
files or raw memory dumps. Run the source scanner, TypeScript build and Rust tests before submitting.
No provider fallback or automatic cloud upload without user consent. UI should respect reduced motion.

Usá una rama y un pull request, describí los cambios y agregá pruebas. No adjuntes audios privados,
claves, bases de datos ni volcados de memoria. Conservá los originales y el consentimiento para envíos.

## Build / Compilar

Requirements: Windows, Node.js 22+, Rust stable (MSVC), Visual Studio C++ Build Tools, WebView2,
CMake and the Vulkan SDK (`VULKAN_SDK` must point to it). The first build of `transcribe-cpp`
(the local speech engine) takes several minutes and is cached afterwards.

```bash
cd apps/desktop
npm ci
npm ci --ignore-scripts --prefix vendor/edge-drop
npm run build                              # clipboard renderer + tsc --noEmit + Vite
npm run desktop                            # tauri dev
npm run tauri build -- --bundles nsis      # installer in src-tauri/target/release/bundle/nsis/
```

CI builds ggml for a portable CPU (`TRANSCRIBE_CMAKE_ARGS` in `.github/workflows/windows.yml`).
Use the same flags for installers meant for other machines: a build tuned to your own CPU can
crash on processors without the same instructions.

Release builds lock `whispera-desktop.exe`: quit the running app from the tray before rebuilding.

## Tests / Pruebas

| Command | Where | What it covers |
|---|---|---|
| `node scripts/check-source.mjs` | repository root | Tracked-file scanner: forbidden files, credential patterns and private paths (not a full secret audit) |
| `cargo test --locked` | `apps/desktop/src-tauri` | Rust unit tests, no desktop or network fixtures |
| `npm test` | `apps/desktop` | Headless UI checks for captures, editor, history, shortcuts and setup |
| `node verify-<area>.mjs` | `apps/desktop` | One headless UI check, for example `verify-dictation-options.mjs` or `verify-stt-providers.mjs` |
| `npx playwright install chromium` then `npm run test:release` | `apps/desktop`, after building | Release regression suite on the production bundle |
| `./apps/desktop/tests/verify-startup-provider.ps1` | repository root, PowerShell | Windows start-up registration on isolated registry keys |

The UI checks use mocked IPC and synthetic files with muted audio: they do not test the real
microphone, pasting into other applications, drag and drop into other apps or the compositor.

Opt-in tests that reach real services are marked `#[ignore]` and never run in CI. For example,
the Codex and Claude subscription check runs only with your own signed-in sessions:

```powershell
$env:WHISPERA_LIVE_SUBSCRIPTIONS = "1"
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml live_subscription_connections -- --ignored --nocapture
```

Never commit or paste the credentials, tokens or audio those tests use.

## Rules for transcription providers / Reglas para proveedores

- Codex and Claude are subscription only: never add an OpenAI or Anthropic API-key path for them,
  never run their CLIs to send audio, and never store, log or refresh their credentials.
- Keys live only in the OS credential store. Errors that may contain a token must go through the
  existing redaction helpers.
- Keep the capture tail margin, the final padding and the last-phrase protections; check that the
  last word is not lost after changing latency.
