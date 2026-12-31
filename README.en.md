<p align="right"><a href="README.md">Español</a> · <strong>English</strong></p>

<p align="center">
  <img src="docs/assets/logo.svg" width="96" alt="Whisperra logo" />
</p>

<h1 align="center">Whisperra</h1>

<p align="center">
  Voice dictation for Windows, Linux and macOS (beta). Press a shortcut, speak, and the text is pasted where you are typing.<br/>
  With local models on your PC, your own key in the cloud, or your Claude or ChatGPT subscription.
</p>

<p align="center">
  <a href="https://github.com/SikJa/Whisperra/releases/latest/download/Whispera-setup.exe"><img src="docs/assets/download-windows-en.svg" height="56" alt="Download for Windows" /></a>
</p>
<p align="center">
  <a href="https://github.com/SikJa/Whisperra/releases/latest/download/Whispera-linux-amd64.deb"><img src="docs/assets/download-linux-en.svg" height="48" alt="Download for Linux (.deb)" /></a>
  <a href="https://github.com/SikJa/Whisperra/releases/download/v0.3.0-beta.6/Whispera_0.3.0-beta.6_aarch64.dmg"><img src="docs/assets/download-mac-arm-en.svg" height="48" alt="Download for macOS on Apple Silicon (beta)" /></a>
  <a href="https://github.com/SikJa/Whisperra/releases/download/v0.3.0-beta.6/Whispera_0.3.0-beta.6_x86_64.dmg"><img src="docs/assets/download-mac-intel-en.svg" height="48" alt="Download for macOS on Intel (beta)" /></a>
</p>

<p align="center">
  <a href="#downloads">All downloads</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#transcription-engines">Engines and models</a> ·
  <a href="docs/PRIVACY.md">Privacy</a>
</p>

<p align="center">
  <img src="docs/screenshots/pildora-en-vivo.gif" width="860" alt="The dictation pill showing text while speaking" />
</p>

<p align="center"><strong>Works with</strong></p>

<p align="center">
  <img src="docs/assets/icons/claude.svg" width="36" alt="Claude" title="Claude (subscription)" />&nbsp;
  <img src="docs/assets/icons/codex.svg" width="36" alt="Codex" title="Codex (ChatGPT account)" />&nbsp;
  <img src="docs/assets/icons/openai.svg" width="36" alt="OpenAI" title="OpenAI and Whisper" />&nbsp;
  <img src="docs/assets/icons/groq.svg" width="36" alt="Groq" title="Groq" />&nbsp;
  <img src="docs/assets/icons/elevenlabs.svg" width="36" alt="ElevenLabs" title="ElevenLabs Scribe" />&nbsp;
  <img src="docs/assets/icons/nvidia.svg" width="36" alt="NVIDIA" title="Parakeet and Nemotron" />&nbsp;
  <img src="docs/assets/icons/qwen.svg" width="36" alt="Qwen" title="Qwen3-ASR" />&nbsp;
  <img src="docs/assets/icons/cohere.svg" width="36" alt="Cohere" title="Cohere Transcribe" />&nbsp;
  <img src="docs/assets/icons/ibm.svg" width="36" alt="IBM" title="Granite Speech" />
</p>
<p align="center"><sub>Claude · Codex · OpenAI · Groq · ElevenLabs · Deepgram · Parakeet · Nemotron · Qwen3-ASR · Cohere · Granite · Whisper</sub></p>

> The app was called **Whispera** and is now **Whisperra**. For compatibility, the installer
> (`Whispera-setup.exe`), the executable and the data folder still use the previous name.
> Your settings, history and keys are kept.

## Screenshots

The screenshots show the Spanish interface and use sample data.

<p align="center">
  <img src="docs/screenshots/inicio.png" width="860" alt="Whisperra settings home" />
  <br/><sub>Home: engine, model, language, shortcuts, appearance and dictionary at a glance.</sub>
</p>

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/modelos-locales.png" alt="Local model menu" /><br/><sub><strong>Local models</strong>: Parakeet, Whisper, Cohere, Qwen3-ASR, Nemotron and Granite.</sub></td>
    <td width="50%"><img src="docs/screenshots/motores.png" alt="Engine picker" /><br/><sub><strong>Engines</strong>: Local, Groq, Codex and Claude, plus any providers you add.</sub></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/apariencia-carpeta.png" alt="Appearance with the animated folder" /><br/><sub><strong>Appearance</strong>: the original animated folder.</sub></td>
    <td><img src="docs/screenshots/apariencia-metalica.png" alt="Appearance with the metallic folder" /><br/><sub>The metallic folder, with its own color and size.</sub></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/apariencia-pildora.png" alt="Appearance with the live pill" /><br/><sub>The <strong>live pill</strong>, with text flowing in as you speak.</sub></td>
    <td><img src="docs/screenshots/proveedores.png" alt="Cloud providers" /><br/><sub><strong>Cloud</strong>: provider profiles with up to 8 keys each.</sub></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/portapapeles.png" alt="Clipboard history with video player" /><br/><sub><strong>Clipboard</strong> (<code>Alt+C</code>): history of text, images and videos, with a player.</sub></td>
    <td><img src="docs/screenshots/transcribir-archivo.png" alt="Transcribe file" /><br/><sub><strong>Transcribe file</strong>: long audio and video, in parts, with retries.</sub></td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/sonidos.png" alt="Start and stop sounds" /><br/><sub><strong>Sounds</strong>: ten start and stop pairs, with volume.</sub></td>
    <td></td>
  </tr>
</table>

## Downloads

| System | Download | No installer | Status |
| --- | --- | --- | --- |
| Windows 10 and 11 · x64 | [`.exe` installer](https://github.com/SikJa/Whisperra/releases/latest/download/Whispera-setup.exe) | Not included | Stable, updates from the app |
| macOS 13+ · Apple Silicon | [`.dmg`](https://github.com/SikJa/Whisperra/releases/download/v0.3.0-beta.6/Whispera_0.3.0-beta.6_aarch64.dmg) | [`.app.zip`](https://github.com/SikJa/Whisperra/releases/download/v0.3.0-beta.6/Whispera_0.3.0-beta.6_aarch64.app.zip) | Beta 6 |
| macOS 13+ · Intel | [`.dmg`](https://github.com/SikJa/Whisperra/releases/download/v0.3.0-beta.6/Whispera_0.3.0-beta.6_x86_64.dmg) | [`.app.zip`](https://github.com/SikJa/Whisperra/releases/download/v0.3.0-beta.6/Whispera_0.3.0-beta.6_x86_64.app.zip) | Beta 6 |
| Linux · x64 (Ubuntu 24.04) | [`.deb` package](https://github.com/SikJa/Whisperra/releases/latest/download/Whispera-linux-amd64.deb) ([guide](docs/LINUX.md)) | Not included | Available |

Every version is on [Releases](https://github.com/SikJa/Whisperra/releases). If the app is
already installed on Windows, updates appear in **Settings → Updates** and in the tray menu.

The macOS beta 6 uses a separate update channel and does not include the local engine or the
features described below. See [installation and permissions](docs/MACOS.md) and
[the beta notes](docs/releases/0.3.0-beta.6.md).

## What it is

Whisperra is a desktop app that turns your voice into text. Press the shortcut, speak, and
the text is pasted into the field you were typing in. While recording, a floating indicator
appears: an animated folder or the dictation pill, which can show the text live. It also
transcribes long audio and video files, keeps a clipboard history (`Alt+C`), and takes
screenshots with an editor and region video recordings.

It includes the work of Kazu's [Whispera-K](https://github.com/kazu00001/Whispera-K) fork,
with its history and credits.

## Transcription engines

Pick the engine in the first-run guide (Local or Groq), and add or switch providers at any
time in **Settings → Transcription → Engine and models**.

| | Local | Cloud with your key | Your subscription |
|---|---|---|---|
| Providers | Models on your PC | Groq, OpenAI, Deepgram Nova-3, ElevenLabs Scribe, a local HTTP server or a compatible custom endpoint | Codex (ChatGPT account) and Claude (Claude Code) |
| Runs on | Graphics card (Vulkan on Windows) or CPU | The provider | The provider |
| Internet | Not needed | Required | Required |
| Account | None | Your own provider key | The session already signed in to the CLI |
| Audio leaves your computer | No | Yes, over HTTPS | Yes, over HTTPS |

### Local models

Downloaded from the app only when you pick them, from pinned Hugging Face revisions, and
verified with SHA-256 before use.

| Model | Size | Languages | Notes |
|---|---|---|---|
| <img src="docs/assets/icons/nvidia.svg" width="18" alt="" /> Parakeet v3 | 740 MB | 25, auto-detected | Fastest |
| <img src="docs/assets/icons/openai.svg" width="18" alt="" /> Whisper large-v3-turbo | 886 MB | Multilingual | Fixed language, uses your dictionary |
| <img src="docs/assets/icons/cohere.svg" width="18" alt="" /> Cohere Transcribe 2 Nano | 528 MB | 14 | Lightweight |
| <img src="docs/assets/icons/cohere.svg" width="18" alt="" /> Cohere Transcribe 2 | 2.35 GB | 14 | Highest accuracy, needs more VRAM |
| <img src="docs/assets/icons/qwen.svg" width="18" alt="" /> Qwen3-ASR 0.6B | 850 MB | 30 | Uses your dictionary |
| <img src="docs/assets/icons/qwen.svg" width="18" alt="" /> Qwen3-ASR 1.7B | 2.19 GB | 30 | Larger version, uses your dictionary |
| <img src="docs/assets/icons/nvidia.svg" width="18" alt="" /> Nemotron 3.5 ASR | 751 MB | 27 | Live text on the graphics card |
| <img src="docs/assets/icons/ibm.svg" width="18" alt="" /> Granite Speech 5.0 | 506 MB | 7 | Native punctuation |
| <img src="docs/assets/icons/nvidia.svg" width="18" alt="" /> Parakeet Unified English | 731 MB | English only | Live text on the graphics card |

You can also import your own model (`.gguf` or Whisper `.bin`), use speech models already in
your Hugging Face cache, and choose the models folder. If the graphics card fails while
loading or transcribing, Whisperra records it, continues on the CPU and skips that card
until its driver changes or you reset it.

### Cloud and subscription providers

| | Provider | How it connects |
|:---:|---|---|
| <img src="docs/assets/icons/claude.svg" width="24" alt="Claude" /> | **Claude** | Your subscription, through the Claude Code session. Shows live text |
| <img src="docs/assets/icons/codex.svg" width="24" alt="Codex" /> | **Codex** | Your ChatGPT account, through the `codex login` session |
| <img src="docs/assets/icons/groq.svg" width="24" alt="Groq" /> | **Groq** | Whisper Large v3 Turbo or Large v3, with your key from [console.groq.com](https://console.groq.com/keys) |
| <img src="docs/assets/icons/openai.svg" width="24" alt="OpenAI" /> | **OpenAI** | Transcription models such as `gpt-4o-transcribe`, with your key |
| | **Deepgram** | Nova-3 with your key |
| <img src="docs/assets/icons/elevenlabs.svg" width="24" alt="ElevenLabs" /> | **ElevenLabs** | Scribe v2 with your key |
| | **Local server or custom endpoint** | Any OpenAI-compatible API, with its URL, model and key |

- **Key rotation:** add up to 8 keys per provider. When one hits its limit (HTTP 429), it
  rests for as long as the provider asks and the same audio is sent again with the next
  key, with no action on your part.
- **Codex and Claude, subscription only:** Whisperra uses the session you already signed in
  to in Codex (`codex login` with your ChatGPT account) or Claude Code. It never asks for or
  uses OpenAI or Anthropic API keys, never runs the CLIs, and never stores or refreshes their
  credentials: it reads them on every request. Claude needs `/voice call` run once in Claude Code.

### On every engine

- **Silero voice detector:** if you did not speak (a bump, a click, noise), nothing is transcribed.
- **The ending is not cut:** an extra margin is recorded after you release the shortcut and the last phrase is protected.
- **Personal dictionary:** names and terms corrected while transcribing.
- **Spoken formatting:** phrases like "new paragraph" or "new line" are converted without AI (Spanish phrases).
- **Silence auto-stop** (optional) and **smart cuts** in long dictations with local models.

## The dictation pill and live text

In **Settings → Appearance** choose the indicator: the original animated folder, the metallic
folder or the **live pill**. The pill shows waves while you speak and, with compatible
engines, the text as you say it. Its accent colour and size are configurable, and the
preview in Appearance shows it running before you dictate.

Live text is available with Claude and, locally, with Nemotron 3.5 ASR or Parakeet Unified
English running on the graphics card, with "Transcribe while recording" turned on. Other
engines show the waves and the text appears at the end.

## Settings

The window was redesigned with a floating sidebar and these sections:

| Section | Contents |
|---|---|
| Home | Engine, model, language, microphone test, behaviour, shortcuts, indicator and dictionary at a glance. At the bottom, live usage: RAM, CPU, graphics card and disk space |
| Transcription | Engine and models, voice and language, and what happens at the end (paste, copy, spoken formatting, cuts, early transcription) |
| Appearance | Indicator, colour, size and window background: the desktop (transparent), your own image or a colour |
| Shortcuts | Dictation, video, image and clipboard; plus extra dictation shortcuts |
| Screenshots and video | Default audio and frame colour |
| Transcribe file / Convert file | Audio and video tools |
| Sounds | Ten start and stop sound pairs, with volume |
| Dictionary, History, Clipboard | Your corrections, transcripts and copied items |
| Application | Start with the system, low-RAM mode, storage and cleanup, pasting and per-app rules |
| Updates, Diagnostics | Installed version, available updates and event log |

The interface is in Spanish; the first-run guide is also available in English.

### Shortcuts and paste rules

| Action | Default shortcut |
|---|---|
| Dictate (start and stop) | `Ctrl+Shift+Space` |
| Record a region video | `Ctrl+Shift+F9` |
| Take a screenshot | `Ctrl+Shift+F10` |
| Open the clipboard | `Alt+C` |

In **Shortcuts → Dictation** you can add: hold to talk, dictate and send (pastes and presses
Enter only after confirming the text arrived), replace the selection, and paste or copy the
last dictation. **Application** has per-program or per-website rules to paste, copy or only
save, which keys to paste with (terminals that do not accept `Ctrl+V` get the right chord),
and whether to restore what was on the clipboard before the dictation.

## Transcribing long files and videos

**Transcribe file** accepts audio (WAV, MP3, M4A, OGG, Opus, FLAC, AAC, WMA, MPGA) and video
(MP4, MKV, MOV, AVI, WebM, MPEG) of any length on any engine:

- The file is decoded once and split into parts of up to 10 minutes, cut at the quietest pause.
- Each part gets one retry on a network hiccup.
- **Fallbacks:** when the chosen engine cannot take a part (size, minute cap, quota or session), that part goes to the local model if one is installed, then to Groq if a Groq key is saved. This also applies with the local engine: if a file must not leave your computer, do not save a Groq key.
- Finished parts are kept, so **Retry** resumes where it stopped.
- The text goes to History and is copied if copy-on-finish is enabled.

## Clipboard (`Alt+C`)

- Local history of text, links, images, videos and files, with filters, search and pinned items.
- Preview with a **video player** and **video transcription**: videos recorded with the microphone are transcribed with the active engine, and others have a **Transcribe** button. Engines without timestamps (local, Codex, Claude) get approximate timings, labelled as such.
- Option to attach the transcript as a `.txt` when copying the video.
- Image editor with composition and backgrounds.
- Automatic masking of detected passwords, keys and tokens, with an option not to store them.
- Pause history for sensitive content.

## Screenshots and screen recording

| | |
|---|---|
| PNG screenshots | Native resolution, annotation editor, optional copy on release |
| Region video | MP4/H.264 at 30 FPS with hardware encoding when available, PC audio and/or microphone |
| Controls | Screen picker, countdown, pause, cancel, editable frame while recording and double `Esc` to finish |
| Replay | Keeps the last seconds of the screen, off by default |
| History | Recent screenshots and videos, to copy them again |

The MP4 is copied as a file: pasting it with **Ctrl+V** depends on the destination app
accepting files. [Screenshots and video guide (Spanish)](docs/SCREEN_RECORDING.md).

## Install on Windows

1. Download the [installer](https://github.com/SikJa/Whisperra/releases/latest/download/Whispera-setup.exe).
2. Install for your user; no administrator rights needed.
3. The first time, a four-step guide opens:

| Step | What you do |
|:---:|---|
| 1. Privacy | See what happens to your audio with each engine |
| 2. Engine | Choose **Local** and install a model, or **Groq** and save your key (with an illustrated guide) |
| 3. Preferences | Microphone, language, shortcut, auto-paste and start with Windows |
| 4. Ready | See your shortcut; the app stays in the tray |

4. Click a text field, press the shortcut (`Ctrl+Shift+Space` by default), speak and press it again.

Other providers (OpenAI, Deepgram, ElevenLabs, Codex, Claude) are added later in
**Settings → Transcription**. Local mode uses the graphics card when its driver supports
Vulkan (NVIDIA, AMD or an up-to-date Intel); otherwise it uses the CPU.

<details>
<summary>How to get a Groq key, step by step</summary>

<br/>

**1. Create an account.** Go to [console.groq.com](https://console.groq.com) and sign up with Google or your email.

<img src="docs/groq-setup/01-login.png" width="520" alt="GroqCloud login page" />

**2. Open API Keys** from the navigation menu.

<img src="docs/groq-setup/02-api-keys.png" width="520" alt="Groq API Keys page" />

**3. Create a new key** with the **Create API Key** button.

<img src="docs/groq-setup/03-create-key.png" width="520" alt="Create API Key button" />

**4. Name it**, for example "Whisperra", and confirm.

<img src="docs/groq-setup/04-name-key.png" width="520" alt="Dialog to name the API key" />

**5. Copy the key** and paste it into the app. It starts with `gsk_` and Groq shows it only once.

<img src="docs/groq-setup/05-copy-key.png" width="520" alt="Generated API key ready to copy" />

</details>

## Privacy

- **Local:** audio is processed on your PC and never leaves it.
- **Cloud and subscription:** audio (and, depending on the provider, dictionary vocabulary) is sent to the chosen provider over HTTPS with your account.
- Keys are stored in Windows Credential Manager (macOS Keychain on Mac), never in files. Codex and Claude sessions are read from their own files and never copied.
- Local data in `%APPDATA%\app.whispera.desktop.preview` and models in `%USERPROFILE%\.whispera\desktop\models` (or the folder you choose).
- Configurable automatic cleanup: by default, dictation audio after 48 hours, history text after 30 days and a 2 GB cap.
- There is no server of our own: no analytics, no telemetry, no account.

More in [docs/PRIVACY.md](docs/PRIVACY.md).

## Development

Requirements: Windows, Node.js 22+, Rust stable (MSVC), C++ Build Tools, WebView2,
[CMake](https://cmake.org) and the [Vulkan SDK](https://vulkan.lunarg.com) to build the local engine.

```bash
cd apps/desktop
npm ci
npm ci --ignore-scripts --prefix vendor/edge-drop
npm run build          # clipboard renderer, type check and Vite
npm run desktop        # development with reload
```

```bash
npm run tauri build -- --bundles nsis    # installer
cd src-tauri && cargo test --locked      # Rust tests
```

`VULKAN_SDK` must point to the installed SDK. The first build of the local engine
(`transcribe-cpp`) takes several minutes. The installer ends up in
`src-tauri/target/release/bundle/nsis/`. More in [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE). Third-party attributions, including local models, provider
icons, sounds and fonts, in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
