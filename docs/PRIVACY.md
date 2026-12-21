# Privacy / Privacidad

Whisperra (formerly Whispera) has no server of its own: no analytics, no telemetry and no
account. What leaves your computer depends on the transcription engine you choose.

Whisperra (antes Whispera) no tiene servidor propio: sin analíticas, sin telemetría y sin
cuenta. Lo que sale de tu equipo depende del motor de transcripción que elijas.

## Español

### Motores de transcripción

- **Local:** el modelo corre en esta computadora (placa de video o procesador). El audio no se
  envía a ningún lado y funciona sin internet. Los modelos se descargan una sola vez desde
  Hugging Face (revisiones fijas, verificadas con SHA-256) en
  `%USERPROFILE%\.whispera\desktop\models` o en la carpeta que elijas. Los modelos importados
  por vos y los de la caché de Hugging Face se leen de su carpeta; la caché no se modifica.
- **Nube con tu clave (Groq, OpenAI, Deepgram, ElevenLabs, servidor local o endpoint propio):**
  al transcribir se envía el audio al proveedor por HTTPS con tu cuenta. Según el proveedor y
  el modelo también se envía el vocabulario activo del diccionario (como prompt en Groq,
  OpenAI y compatibles, y como términos clave en Deepgram Nova-3). Las condiciones, la
  facturación y la retención las define tu cuenta con ese proveedor. Por ejemplo, para Groq:
  https://console.groq.com/docs/your-data
- **Suscripción (Codex y Claude):** se envía el audio a ChatGPT (Codex) o a Anthropic (Claude)
  usando la sesión que ya iniciaste en esos programas. Whisperra lee las credenciales en cada
  pedido desde `$CODEX_HOME/auth.json` o `%USERPROFILE%\.codex\auth.json`, y desde
  `~/.claude/.credentials.json` (en macOS, primero el Llavero). No las copia, no las guarda en
  ajustes, base de datos, almacén de credenciales ni registros, no las renueva y no ejecuta los
  CLIs. No se usan claves API de OpenAI ni de Anthropic. Claude recibe hasta 50 términos del
  diccionario; Codex recibe solo el audio.
- **Detector de voz Silero:** se descarga igual que los modelos locales y corre en tu equipo
  con todos los motores. Si no detecta voz, el audio no se transcribe ni se envía.

Con **Transcribir mientras grabo** activado, algunos proveedores reciben partes del audio
mientras seguís hablando; cancelar no retira lo que ya se envió. La comprobación de una clave
no envía tu voz (Codex se prueba con medio segundo de silencio).

### Respaldos al transcribir archivos

Al transcribir un archivo (no al dictar), si el motor elegido no puede con una parte, esa
parte se manda al modelo local si hay uno instalado y después a **Groq si tenés una clave de
Groq guardada**. Esto vale también con el motor local. Si un archivo no debe salir de tu
equipo, no guardes una clave de Groq mientras lo transcribís.

### Claves

Las claves de los proveedores se guardan en el Administrador de credenciales de Windows
(servicio `Whispera.Desktop.Preview`, cuentas `groq`, `stt:<perfil>` y, para la rotación,
`<cuenta>#2` a `#8`). En macOS, en el Llavero. Nunca se escriben en archivos ni en
`settings.json`, y la interfaz solo muestra los últimos cuatro caracteres. La app no incluye
ninguna clave compartida.

### Datos locales y limpieza

Los datos están en `%APPDATA%\app.whispera.desktop.preview`. El audio se guarda en disco
mientras grabás para poder recuperarlo. En **Configuración → Aplicación → Almacenamiento** se
configura la limpieza automática; por defecto se borran los audios de dictado a las 48 horas,
el texto del historial a los 30 días y se aplica un tope de 2 GB. Se conservan las
grabaciones pendientes, los ajustes y el diccionario.

Para pegar, se recuerda la ventana y el control donde estabas escribiendo. Para las reglas por
aplicación solo se identifica el nombre del ejecutable y, en navegadores, el dominio del sitio;
no se guardan títulos de ventana, rutas ni contenido de páginas. Si activás restaurar el
portapapeles, lo que había antes del dictado se conserva solo en memoria, por poco tiempo, y
nunca se captura el contenido que un gestor de contraseñas marca como excluido.

Desinstalar no garantiza borrar los datos. Para borrar todo: salí desde la bandeja, respaldá
lo que necesites, eliminá esa carpeta y la de modelos, y borrá las credenciales
`Whispera.Desktop.Preview` del Administrador de credenciales. Desactivá el inicio automático
antes de desinstalar.

### Portapapeles

El portapapeles (`Alt+C`) vigila los cambios del portapapeles de Windows y guarda texto,
enlaces, imágenes y referencias a archivos en SQLite local. También recibe las capturas y los
videos de la app. Ese historial no se envía a ningún proveedor y no está cifrado. Por defecto
conserva 48 horas y 250 elementos sin fijar; los fijados no vencen. Puede censurar o descartar
contraseñas, claves y tokens detectados, pero la detección no es perfecta: usá **Pausar el
historial** para contenido sensible. Borrar elementos no borra los archivos originales.
Más detalles en [LIBRARY-INTEGRATION.md](LIBRARY-INTEGRATION.md).

### Voz de los videos

Con **Transcribir el micrófono** activado en Portapapeles, la voz del micrófono de los videos
nuevos grabados con Micrófono o Ambos se transcribe al terminar con el motor y el modelo
activos. Si ese motor es en la nube o por suscripción, el audio del micrófono se envía al
proveedor; las imágenes del video y el audio de la PC nunca se envían. Las partes terminadas se
guardan para reintentar. Al copiar el video se puede adjuntar un `.transcript.txt` local.

### Otras conexiones

- Actualizaciones: la app consulta las releases de GitHub de este repositorio y verifica la
  firma antes de instalar. La instalación siempre requiere tu confirmación.
- Descarga de modelos: Hugging Face, solo cuando elegís un modelo.

## English

### Transcription engines

- **Local:** the model runs on this computer (graphics card or CPU). Audio is never sent
  anywhere and it works offline. Models are downloaded once from Hugging Face (pinned
  revisions, verified with SHA-256) into `%USERPROFILE%\.whispera\desktop\models` or the folder
  you choose. Imported models and models in the Hugging Face cache are read in place; the
  cache is not modified.
- **Cloud with your key (Groq, OpenAI, Deepgram, ElevenLabs, local server or custom endpoint):**
  audio is sent to the provider over HTTPS with your account. Depending on the provider and
  model, active dictionary vocabulary is sent too (as a prompt for Groq, OpenAI and compatible
  endpoints, and as keyterms for Deepgram Nova-3). Terms, billing and retention are set by your
  account with that provider. For Groq, see https://console.groq.com/docs/your-data
- **Subscription (Codex and Claude):** audio is sent to ChatGPT (Codex) or Anthropic (Claude)
  using the session you already signed in to. Whisperra reads the credentials on every request
  from `$CODEX_HOME/auth.json` or `%USERPROFILE%\.codex\auth.json`, and from
  `~/.claude/.credentials.json` (macOS Keychain first on Mac). It never copies them, stores them
  in settings, the database, the credential store or logs, refreshes them, or runs the CLIs.
  OpenAI and Anthropic API keys are never used. Claude receives up to 50 dictionary terms;
  Codex receives only the audio.
- **Silero voice detector:** downloaded like the local models and run on your computer with
  every engine. Audio without detected speech is not transcribed or sent.

With **Transcribe while recording** enabled, some providers receive parts of the audio while
you keep speaking; cancelling cannot retract parts already sent. Checking a key does not send
your voice (Codex is tested with half a second of silence).

### File transcription fallbacks

When transcribing a file (not when dictating), if the chosen engine cannot take a part, that
part goes to the local model if one is installed and then to **Groq if a Groq key is saved**.
This also applies with the local engine. If a file must not leave your computer, do not keep a
Groq key saved while transcribing it.

### Keys

Provider keys are stored in Windows Credential Manager (service `Whispera.Desktop.Preview`,
accounts `groq`, `stt:<profile>` and, for rotation, `<account>#2` to `#8`), or macOS Keychain.
They are never written to files or `settings.json`, and the interface only shows the last four
characters. The app ships no shared key.

### Local data and cleanup

Data lives in `%APPDATA%\app.whispera.desktop.preview`. Audio is written to disk while
recording so it can be recovered. Automatic cleanup is configured in **Settings → Application
→ Storage**; by default dictation audio is removed after 48 hours, history text after 30 days,
with a 2 GB cap. Pending recordings, settings and the dictionary are kept.

For pasting, the window and control you were typing in are remembered. Per-app rules only use
the executable name and, in browsers, the site's host; window titles, paths and page contents
are not kept. If clipboard restore is on, the previous clipboard is held only in memory, for a
short time, and content marked as excluded by password managers is never captured.

Uninstalling does not guarantee data removal. To erase everything: quit from the tray, back up
what you need, delete that folder and the models folder, and remove the
`Whispera.Desktop.Preview` credentials from Credential Manager. Turn off start-up before
uninstalling.

### Clipboard

The clipboard (`Alt+C`) watches Windows clipboard changes and stores text, links, images and
file references in local SQLite. It also receives the app's screenshots and videos. This
history is never sent to any provider and is not encrypted. By default it keeps 48 hours and
250 unpinned items; pinned items do not expire. It can mask or skip detected passwords, keys
and tokens, but detection is not perfect: use **Pause history** for sensitive content.
Deleting items does not delete original files. See [LIBRARY-INTEGRATION.md](LIBRARY-INTEGRATION.md).

### Video speech

With **Transcribe the microphone** enabled in Clipboard settings, microphone speech from new
videos recorded with Microphone or Both is transcribed after recording with the active engine
and model. If that engine is cloud or subscription based, the microphone audio is sent to the
provider; video frames and PC audio are never sent. Finished parts are kept for retry. A local
`.transcript.txt` can accompany the video when copying.

### Other connections

- Updates: the app checks this repository's GitHub releases and verifies the signature before
  installing. Installing always requires your confirmation.
- Model downloads: Hugging Face, only when you pick a model.
