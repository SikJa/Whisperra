# Publicación

La app se llama **Whisperra** (antes Whispera). Los nombres de archivo de las publicaciones
siguen usando `Whispera`: `Whispera-setup.exe` (enlace directo de descarga),
`Whispera_<versión>_x64-setup.exe` con su `.sig`, `SHA256SUMS.txt` y `latest.json`.

## Windows estable

Cada push a `main` en `SikJa/Whisperra` ejecuta «Publicar actualización»
(`.github/workflows/release.yml`), salvo los commits marcados `[publish macos]`:

1. Calcula una versión estable mayor que las publicadas (`scripts/release-version.mjs`) y la
   aplica a Cargo y a la configuración del build, sin crear commits en `main`.
2. Revisa la fuente (`scripts/check-source.mjs`), corre las pruebas nativas, la prueba de inicio
   automático en claves aisladas y las pruebas de interfaz y publicación.
3. Compila ggml para una CPU portable (`TRANSCRIBE_CMAKE_ARGS`) y firma con el secreto cifrado
   `TAURI_SIGNING_PRIVATE_KEY`.
4. Sube instalador, firma, checksum y `latest.json`, y verifica tamaños y hashes en GitHub antes
   de anunciarla como última versión.

El mensaje corto de la actualización sale de `docs/update-message.txt` (hasta 280 caracteres y
cuatro líneas) y se redacta con el dueño del proyecto antes de publicar. Las notas largas van
en `docs/releases/`. Detalles del actualizador en [in-app-updates.md](in-app-updates.md).

## macOS (beta)

`.github/workflows/macos-preview.yml` compila y valida los paquetes de Apple Silicon e Intel;
la beta solo se publica desde `main` al ejecutar el workflow a mano con `publish` activado o
con un commit que incluya `[publish macos]` o `[publish all]`. Ver [MACOS.md](MACOS.md).

## Distribución

El código no incluye claves, datos de la aplicación, grabaciones, bases de datos,
dependencias instaladas ni archivos de compilación. Los instaladores y sus SHA-256
se distribuyen como archivos adjuntos de una release, fuera del historial Git.

El instalador de Windows no tiene firma de código (Authenticode); las actualizaciones sí se
verifican con la firma de Tauri. FFmpeg se distribuye con su propia licencia y referencias a su
código fuente; ver [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md).

## Pendientes

- [x] NSIS per-user installer with English/Spanish and WebView2 bootstrapper.
- [x] Signed in-app updates from this repository's releases.
- [ ] Full settings translation (setup and documentation are bilingual; settings are in Spanish).
- [ ] Code signing identity/certificate (currently unsigned; no purchase authorized).
- [ ] Complete dependency/license review, including the licenses of each downloadable model.
- [ ] Fresh Windows installation/uninstallation and restart-at-login validation.
- [ ] Microphone signal test, mixed-DPI drag, shortcut conflicts, long capture and recovery on a test PC.

## Archivo: Whispera (K) 0.1.6

Notas históricas de 0.2.27 en [releases/v0.2.27.md](releases/v0.2.27.md).

Esta versión redondea el recuadro de captura y agrega una luz que recorre el
borde. Conserva el color configurable, la resolución original y la exclusión
del indicador del archivo exportado. El movimiento reducido desactiva el efecto.

Las herramientas quedan fijas en una barra vertical a la derecha. Los controles
de imagen y video se anclan debajo de la selección y no se desplazan al contraer
la barra o la carpeta. Los grosores se eligen mediante muestras visuales y los
botones usan el estilo redondeado de la grabadora.

Se corrigió el bloqueo al intentar cambiar de herramienta después de dibujar:
las ventanas de controles ahora pertenecen a la ventana de anotaciones, por lo
que Windows mantiene sus botones por encima del lienzo.

## Verificación

- Compilación TypeScript/Vite y 30 pruebas Rust aprobadas.
- Cinco suites de interfaz aprobadas: selección, edición, historial, atajos y setup.
- Captura nativa PNG 800×500 idéntica a la referencia (error RGB medio 0).
- MP4 800×500 con error RGB medio 1,85/255 fuera de la anotación; marca incluida,
  indicador y controles excluidos, sin recargar el selector entre capturas.
- Pausa, reanudación, detención desde pausa, cancelación y copia automática de PNG
  comprobadas en Windows; no se incluyeron cuadros del intervalo pausado.
- Posición de ambos paneles verificada en bordes, orígenes negativos y escalas de
  100, 125, 150 y 200 %. Contraer no desplaza el control que permite expandir.
- El cambio de herramienta y sus acciones se verificaron con eventos e IPC; la
  comprobación final con clics físicos quedó interrumpida por Escape. La herramienta
  de automatización también tuvo problemas para dirigir clics a ventanas secundarias.
- Ejecutable instalado igual a la compilación probada salvo el marcador de
  empaquetado de Tauri. Preferencias e historial del usuario restaurados.

Instalador: `Whispera_0.1.6_x64-setup.exe` (28.475.324 bytes).
SHA-256: `82719195bacfe16b837abd9427070dc24d9dbeef666c6dd903f76ad02a54d5f9`.

