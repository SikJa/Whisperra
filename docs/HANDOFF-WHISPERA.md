# Whispera v2 — Handoff y contexto completo

Documento de continuidad para retomar el trabajo de Whispera v2 en el chat original.
Fecha: 2026-12-18. Rama actual: `v2/engine-and-ui`. Último commit al escribirlo: `7323dc7`.

> Estado al 2026-12-20: los cambios de la Fase 3C quedaron commiteados en `e45d2f7`, y el
> rediseño de Configuración, la píldora de dictado, la rotación de claves y los respaldos de
> transcripción de archivos en `50f2b0b`. La app ahora se muestra como **Whisperra**; el
> identificador, el ejecutable y la carpeta de datos siguen usando `whispera`. La documentación
> para usuarios está en `README.md`, `README.en.md` y `docs/PRIVACY.md`; este documento queda
> como contexto técnico de esa fase.

---

## 1. Qué es y cómo está armado

- **Proyecto:** `E:\Code Apps\whispera-v2`
- **App de escritorio:** Tauri v2. Backend en Rust (`apps/desktop/src-tauri`), frontend en React + TypeScript + Vite (`apps/desktop/src`).
- **Bundle de video:** vendorizado en `apps/desktop/vendor/edge-drop`; se compila con `node build-library.mjs` dentro de `npm run build` y se sirve desde `apps/desktop/public/library`.
- **Funciones principales:** dictado por micrófono (mantener/release o toggle), transcripción con proveedores remotos o modelo local, transcripción incremental, transcripción de video, post-procesado (`local_cleanup`, correcciones/diccionario), portapapeles, atajos, bandeja, actualizaciones.

### Entornos de compilación en esta máquina

Si Rust está instalado fuera de la ubicación por defecto, apuntá `CARGO_HOME`, `RUSTUP_HOME`
y `PATH` a esa instalación antes de correr `cargo`:

```powershell
$env:CARGO_HOME = "<carpeta de cargo>"
$env:RUSTUP_HOME = "<carpeta de rustup>"
$env:PATH = "<carpeta de cargo>\bin;$env:PATH"
```

Comandos usados:

```powershell
# Chequeo de tipos Rust con tests
cargo check --manifest-path apps/desktop/src-tauri/Cargo.toml --tests

# Tests completos (en esta máquina la suite activa es de ~352 tests, correr con 2 hilos)
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml -- --test-threads=2

# Test manual contra sesiones reales (Codex/Claude)
$env:WHISPERA_LIVE_SUBSCRIPTIONS = "1"
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml live_subscription_connections -- --ignored --nocapture

# Frontend: compila vendor (edge-drop) + typecheck + Vite a dist
cd apps/desktop
npm run build

# Typecheck aislado
.\node_modules\.bin\tsc.cmd --noEmit

# Release (embeber el dist nuevo)
cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml --release --features custom-protocol
```

- Ejecutable de release: `apps/desktop/src-tauri/target/release/whispera-desktop.exe`.
- Al recompilar release hay que cerrar antes la instancia abierta de `whispera-desktop.exe` (Windows no deja sobrescribir el exe en uso). Después se abre con `explorer.exe` o `Start-Process`.
- Nota de PowerShell: cuando se hace `cargo ... 2>&1 | Tee-Object` o `Select-Object`, PowerShell puede devolver exit code 1 por los warnings en stderr aunque Cargo haya terminado bien; confirmar siempre con la línea `Finished ...` y los resultados de test.
- La primera compilación de `transcribe-cpp-sys` (dependencia nativa) tarda varios minutos; después queda cacheada. En esta máquina puede haber builds de otros proyectos (Syka) consumiendo CPU/RAM y hacer más lentos los chequeos.

---

## 2. Decisión clave de Fase 3C: STT por suscripción

Se agregó transcripción usando las cuentas de **Codex (ChatGPT)** y **Claude** a través de las sesiones que ya tienen iniciadas los CLIs en la computadora. Reglas fijadas por el usuario:

1. **Solo suscripción.** No se usa ninguna clave API para Codex ni para Claude. En particular:
   - Codex: si `auth.json` está en modo `apikey`/`apiKey` o tiene `OPENAI_API_KEY` sin token de ChatGPT, Whispera **rechaza** la sesión con un mensaje que pide `codex login` con cuenta ChatGPT. No hay endpoint de OpenAI ni variante de API key en `cli_stt.rs`.
   - Claude: solo se lee `claudeAiOauth` de las credenciales de Claude Code; no existe camino de API key de Anthropic.
   - Los demás proveedores (Groq/custom, Deepgram, ElevenLabs) siguen usando claves normalmente; la restricción aplica únicamente a Codex y Claude.
2. **No ejecutar los CLIs** para transcribir audio.
3. **Reusar el login existente** leyendo las credenciales en cada request. Los tokens nunca se guardan en settings, SQLite, keyring ni logs.
4. **No refrescar ni reescribir credenciales ajenas.** Si el token venció o falta permiso, se muestra una instrucción para renovar con `codex login` / `claude` (y `/voice call` para Claude).

### 2.1 Codex (cuenta ChatGPT)

Archivo: `$CODEX_HOME/auth.json` o `%USERPROFILE%\.codex\auth.json`.

Formato esperado:
- `tokens.access_token` (JWT de ChatGPT), `tokens.account_id` (o fallback al claim JWT `https://api.openai.com/auth.chatgpt_account_id`).
- `auth_mode`: si es `apikey`/`apiKey` se rechaza (ver arriba).
- Se verifica `exp` del JWT con margen de 30 segundos (`CODEX_TOKEN_MARGIN_SECS`). Si venció: error pidiendo `codex login`.

Request de transcripción:
- `POST https://chatgpt.com/backend-api/transcribe`
- Headers: `Authorization: Bearer <access_token>`, `chatgpt-account-id: <account_id>`, `originator: whispera`.
- Multipart: `file` (`audio.wav`, `audio/wav`) + `model=gpt-transcribe`. No se mandan `language`, `prompt` ni `response_format` porque el backend de ChatGPT usa solo archivo + modelo.
- Respuesta: JSON con `text` (o `transcript`) → normalizado a `{ "text": ..., "words": [], "segments": [] }`.

Audio:
- Si ya es WAV PCM16 mono 16 kHz, se usa tal cual **sin copiarlo** (`prepare_codex_wav` recibe `Vec<u8>` y lo devuelve en zero-copy).
- Si no, se decodifica con ffmpeg endurecido a PCM16 mono 16 kHz y se envuelve en WAV.
- Límite: `MAX_CODEX_WAV_BYTES = 24_000_000` bytes (~24 MB). Error 413 con mensaje claro.

Prueba de conexión (`test_codex`): manda 0,5 s de silencio (WAV) al endpoint de transcripción con los headers reales y mide latencia. La prueba en vivo contra Codex dio HTTP 200 correctamente.

Errores:
- 401/403 → mensaje pidiendo `codex login`.
- 413 → límite de 24 MB.
- Otros → `stt_providers::http_reason("Codex", status, body)`.
- Todos los errores pasan por `redact_all` con el token y el account id.

### 2.2 Claude (Claude Code / suscripción)

Credenciales:
- `$CLAUDE_CONFIG_DIR/.credentials.json` o `~/.claude/.credentials.json`; en macOS se lee primero el Llavero (`Claude Code-credentials`, con sufijo hash si hay `CLAUDE_CONFIG_DIR`).
- Se lee `claudeAiOauth`: `accessToken`, `expiresAt` (ms), `organizationUuid`, `scopes`.
- Se exige el scope `user:voice`; si falta, se indica abrir Claude Code y ejecutar `/voice call` una vez.
- `expiresAt` con margen de 60 s; si venció, pide ejecutar `claude` para renovar.
- Cache en memoria de 2 segundos (`CLAUDE_CREDENTIALS_TTL`) para no releer el archivo varias veces en el mismo instante; no se persiste nada.

WebSocket de dictado:
- URL: `wss://api.anthropic.com/api/ws/speech_to_text/voice_stream` con query:
  `encoding=linear16`, `sample_rate=16000`, `channels=1`, `language=<lang>` (si no es `auto`), `endpointing_ms=300`, `utterance_end_ms=1000`, `use_conversation_engine=true`, `client_platform=desktop_app`, `forward_interims=typed`, `use_case=dictation`, `organization_uuid=<org>` (si existe).
- Headers: `Authorization: Bearer <accessToken>`, `anthropic-beta: oauth-2025-04-20`, y opcional `x-config-keyterms` con un array JSON ASCII de hasta 50 términos de hasta 50 caracteres (los no-ASCII van como `\uXXXX`).
- Audio: PCM16 LE mono 16 kHz en tramas de 100 ms (`CLAUDE_FRAME_BYTES = 3200`); la última trama puede ser más corta.
- Al terminar se envía `{"type":"CloseStream"}` y se leen eventos:
  - `TranscriptInterim` / `TranscriptText` → texto actual.
  - `TranscriptEndpoint` → si había texto pendiente, lo commitea (`Endpoint(true)`); si no había texto es un endpoint viejo de un silencio (`Endpoint(false)`).
  - `TranscriptError` / `error` → error sanitizado y truncado a 180 caracteres.
- Texto final: utterances commiteadas + texto actual unidos con espacio.

Fin de stream y última frase:
- Después de `CloseStream`, se espera hasta `endpoint_seen_at + 500 ms` si hubo endpoint commiteado, o hasta `1500 ms` sin datos si no hubo endpoint; tope de seguridad 5 s (`CLAUDE_SAFETY_WINDOW`) y deadline del perfil.
- Un `Endpoint(false)` (stale de una pausa anterior) **no** corta la espera; se ignora y se sigue esperando el texto final. Esto evita comerse la última frase.
- El audio se limita a 20 minutos de PCM (`MAX_SUBSCRIPTION_PCM_BYTES`).

### 2.3 Optimizaciones de velocidad aplicadas (último round)

- **Codex:** `prepare_codex_wav` es zero-copy para WAV PCM16 16 kHz (antes hacía una copia completa de hasta 24 MB); `warm_for` ya precalienta DNS/TLS y deja una conexión HTTP pooled contra `https://chatgpt.com/` al empezar/terminar grabación.
- **Claude:**
  - El drenaje de mensajes entrantes durante el envío ya no usa `timeout(2ms, ...)`: usa `ws.next().now_or_never()`, así no pausa 2 ms cada 5 tramas (antes podía sumar ~240 ms por minuto de audio enviado).
  - Un solo `tokio::time::timeout` cubre todo el envío (audio + `CloseStream`) en vez de crear un timer por cada trama de 100 ms.
  - La espera final calcula el tiempo restante exacto (espera como máximo lo que falta para los 500 ms / 1500 ms, con polls de hasta 100 ms), reduciendo hasta ~100 ms de latencia al cerrar.
  - `to_pcm16_16k` sigue en `spawn_blocking` para no bloquear el runtime de Tokio; WAV 16k usa el atajo de `local_asr::wav_to_pcm16_16k`.
- **UI/validación:** el proveedor Codex aclara que no se pide ni se usa ninguna clave API de OpenAI.

---

## 3. Revisión general: bugs y mejoras corregidas además de Fase 3C

### 3.1 Última frase comida (problema sistémico, todos los transcriptores)

Se atacó en toda la cadena, no solo en Claude:

- `engine.rs`: al soltar el botón (`stop`) se duplicó el margen de cola de captura de 90 ms a **250 ms** para que la última palabra llegue al worker de captura; además se precalienta la conexión durante esa cola.
- `upload_tail.rs`: nueva función `pad_tail` que agrega **0,5 s de silencio** al final de WAV PCM16 mono y actualiza los largos RIFF/data; los modelos ASR que terminan al soltar ahora no cortan la cola. `groq.rs` la aplica al final de `analyze_and_prepare_wav` en la rama PCM16.
- `groq.rs::drop_silent_segments`: protege la última frase si tiene más de 2 letras y no es una alucinación conocida, para que un segmento final bajito no se descarte. Test actualizado con frase final silenciosa "Ya está.".
- `incremental.rs::owned_text`: tolerancia para la última ventana (`final_window`) de modo que una palabra cuyo inicio cae dentro de la ventana pero su punto medio se pasa por poco no se pierda. Test agregado.
- `audio.rs::trim_pcm16_mono`: umbral bajado de `0.005` a `0.0015` (≈ -56 dB) para no cortar colas suaves; se mantiene la lógica de bloques audibles + vecinos (sin bloques extra) para no romper el test de duración.
- `local_asr.rs`: en streaming local (`run_live_stream`) se alimentan dos buffers de `[0.0f32; 4000]` antes de `finalize()` para dar silencio final; el loop de stop detecta falla de lectura y devuelve `None` para caer al fallback completo en vez de perder audio.
- `cli_stt.rs` (Claude): manejo de `Endpoint(true/false)` descripto arriba; un endpoint stale no corta el texto final.

### 3.2 Seguridad, recursos y validación

- **Redacción de secretos:** errores de Codex/Claude pasan por `redact_all`/`stt_providers::redact`; tokens y account ids no aparecen en mensajes (se reemplazan por `***` si tienen ≥6 caracteres). Tests de redacción agregados.
- **Fuga de hilos WebSocket:** conexión y lectura de Claude con `tokio::time::timeout` en connect, envío y waits; al cortar/cerrar se libera el socket correctamente.
- **Validación UI/backend alineada:** `SttProviders.tsx` replica las reglas del backend (URL privada/link-local rechazada, modelo ≤160 bytes y sin controles, cabeceras reservadas, etc.). Se reemplazaron timers de refresco por `savedVersion` incrementado al guardar (`main.tsx`), evitando estados viejos. `stt_providers.rs::validate_base_url` quita `is_link_local` y agrega test para `http://169.254.169.254/latest`.
- **Video con Codex/Claude:** como no devuelven timestamps reales, `video_timing.rs` calcula tiempos aproximados por regiones de energía/pausas y distribuye oraciones; `video_transcript.rs` marca `timing_approximate`; el frontend (`VideoTranscript.tsx` + `media-tools.css`) muestra aviso claro de timing aproximado. Tests nuevos en `video_timing`.
- **Límites de audio local/remoto y ffmpeg:**
  - `cli_stt.rs`: ffmpeg usando `crate::replay::command` (sin ventana de consola), `-nostdin -nostats -loglevel error -protocol_whitelist pipe -f <demuxer>`, `-enable_drefs 0` para `mov`, map de primer audio, salida PCM16 16k, límite de bytes, deadline de 120 s y kill del proceso.
  - `local_asr.rs`: validación de sample rates (8000..=192000), límites en `pcm16_mono_slice`, `pcm_16k`, resamplers (sin reservas absurdas con archivos corruptos), fast-path WAV 16k.
  - `groq.rs` / `stt_providers.rs`: los proveedores de suscripción no comprimen a FLAC; se evita trabajo innecesario.
  - `lossless_upload.rs`: `ffmpeg_binary()` compartido.
- **Otros:** se quitó hardcoded innecesario, tests actualizados; `Cargo.toml` usa `tokio-tungstenite = 0.27` (rustls webpki roots) + `futures-util = 0.3`.

---

## 4. Mapa de archivos relevantes

### Backend Rust (`apps/desktop/src-tauri`)

- `Cargo.toml` / `Cargo.lock`: dependencias de WebSocket (`tokio-tungstenite`, `futures-util`).
- `src/main.rs`: registra `mod cli_stt;`.
- `src/cli_stt.rs` (NUEVO): toda la lógica de Codex y Claude; tests unitarios y tests de socket local (`run_socket_against`).
- `src/stt_providers.rs`: enum `SttProviderKind` con `Codex`/`Claude`, validación, perfiles, rutas de transcripción y test, helpers `http_reason`, `redact`, `http_client_builder`, `active_profile_ready`, etc.
- `src/groq.rs`: cliente HTTP persistent, `warm_for`, preparación de audio, filtros de alucinaciones/silencios, correcciones, limpieza, chunking incremental.
- `src/upload_tail.rs`: utilidades de WAV, `pad_tail`.
- `src/engine.rs`: captura, atajos, start/stop (cola de 250 ms), schedule de transcripción y post-procesado.
- `src/incremental.rs`: transcripción incremental por ventanas; `owned_text` y tolerancia de última ventana.
- `src/audio.rs`: materialización de audio, recorte de silencios, WAV encode.
- `src/local_asr.rs`: motor local (transcribe-cpp/GGUF), streaming local, validaciones y resamplers.
- `src/video_transcript.rs` y `src/video_timing.rs`: transcripción de video y timing aproximado.
- `src/lossless_upload.rs`: `ffmpeg_binary`.
- `src/main.rs`, `src/lib.rs`/módulos de Tauri, `src/storage.rs` (`Settings`, `Rule`), `src/local_cleanup.rs`, `src/paste.rs`, `src/replay.rs`, etc.

### Frontend (`apps/desktop`)

- `src/SttProviders.tsx`: configuración de proveedores, presets Codex/Claude, notas de suscripción, validación espejo.
- `src/main.tsx`: `savedVersion` para refrescar la UI de proveedores al guardar.
- `src/client.ts`: tipos `SttProviderKind` con `codex`/`claude`.
- `src/stt-providers.css`: estilos de la nota de suscripción.
- `vendor/edge-drop/src/components/VideoTranscript.tsx` y `src/styles/media-tools.css`: aviso de timing aproximado en transcripción de video.

### Documentación

- `docs/HANDOFF-WHISPERA.md`: este documento.
- Docs existentes de arquitectura/performance: `docs/CAPTURE-PERFORMANCE.md`, `docs/CAPTURE_DESIGN.md`, `docs/UNIFICATION.md`, `docs/performance-2026-10-22.md`, `docs/PRIVACY.md`, etc.

---

## 5. Estado de tests y verificación

- En la ronda anterior: suite Rust completa con **352 tests activos pasando** (había 1 fallo inicial en el test de preparación de Groq por el padding nuevo; se actualizó la expectativa y pasó).
- En esta ronda (eliminación de API key + optimización Claude):
  - `cargo check --manifest-path apps/desktop/src-tauri/Cargo.toml --tests` terminó OK, solo warning preexistente `capture_docks::Docks::get` sin uso.
  - Tests de `cli_stt`: **10 passed, 1 ignored** (el live test queda ignorado salvo `WHISPERA_LIVE_SUBSCRIPTIONS=1`).
  - Frontend (`npm run build`) OK; release recompilado y app reabierta al cerrar esta ronda (verificar timestamp del exe si se retoma después).
- A tener en cuenta: al correr `cargo test` en esta máquina puede haber procesos de otros proyectos; usar `--test-threads=2` y ser paciente.

---

## 6. Pendientes y próximos pasos

1. **Verificar tests** de `cli_stt` y correr suite completa si se quiere doble check.
2. **Build frontend + release** (`npm run build`, cerrar `whispera-desktop.exe`, cargo release, abrir el exe nuevo).
3. **Claude en vivo:** falta que el usuario ejecute `/voice call` en Claude Code una vez para habilitar `user:voice`; después correr el test manual con `WHISPERA_LIVE_SUBSCRIPTIONS=1`.
4. **Commit:** no se hizo commit ni push. Al commitear, incluir solo los archivos intencionales; **no** commitear `NYXS.md` (untracked), `apps/desktop/src-tauri/gen/schemas/*.json` ni `apps/desktop/vendor/edge-drop/package-lock.json` (modificaciones incidentales de build), salvo que se decida lo contrario.
5. **Opcional a futuro (velocidad):**
   - Evaluar precablear/adelantar el handshake WebSocket de Claude cuando se detecta que el proveedor activo es Claude (con cuidado por sesiones ociosas).
   - Evaluar batching de tramas PCM con `feed`/`flush` si se confirma que el protocolo acepta el patrón sin perder el endpointing.
   - Perfilar con `trace` (`crate::trace::mark`) los tiempos de "cola", "micrófono cerrado", "audio en memoria" y "proveedor respondió" en dictados reales para elegir el próximo cuello de botella con datos.

---

## 7. Invariantes que NO se deben romper

- Codex y Claude son **solo suscripción**: nunca usar claves API de OpenAI/Anthropic para ellos.
- Nunca ejecutar los CLIs para mandar audio.
- Leer credenciales en cada request, no persistir tokens ni mostrarlos en errores/logs/UI; no refrescar ni escribir credenciales de Codex/Claude.
- Mantener el margen de cola de captura (250 ms), el padding final de 0,5 s y las protecciones de la última frase; si se toca la latencia, verificar que no vuelva el bug de comerse la última palabra.
- No romper la redacción de secretos ni los límites de tamaño/tiempo de audio/ffmpeg.
- Tests de socket de Claude dependen del formato de frames (100 ms) y de la lógica `Endpoint(true/false)`; actualizar tests junto con cambios de protocolo.

---

## 8. Cómo retomar rápido en el chat original

Mensaje sugerido para pegar en el chat original:

```text
Leé docs/HANDOFF-WHISPERA.md del proyecto Whispera v2 y continuá desde ahí.
Estado: rama v2/engine-and-ui, cambios de Fase 3C sin commitear.
Ya se eliminó el uso de API keys en Codex (solo cuenta ChatGPT) y Claude es solo OAuth de Claude Code.
Quedan pendientes: verificar tests de cli_stt, rebuild frontend+release, y probar Claude cuando el usuario habilite /voice call.
```
