# Whispera en Linux

Probado en Ubuntu 24.04 con GNOME 46, x64. Otras distribuciones y escritorios pueden variar.

## Instalar

Descargá el paquete [Whispera-linux-amd64.deb](https://github.com/SikJa/Whisperra/releases/latest/download/Whispera-linux-amd64.deb) desde la última release e instalalo con `apt`:

```bash
sudo apt install ./Whispera-linux-amd64.deb
```

`apt` instala las dependencias (FFmpeg, Vulkan, PulseAudio utils). Para dictar sin conexión,
elegí **Motor → Local** y descargá **TinyASR** (liviano en CPU, ~35 MB en disco y ~80 MB de RAM,
con streaming en vivo en español, inglés, italiano y portugués sin necesidad de GPU/Vulkan) o
**Nemotron** desde la app. Las claves van al llavero del escritorio (Secret Service) y los datos
a `~/.local/share/whispera`.

## X11 y Wayland

| Función | X11 (Xorg) | Wayland (GNOME) |
| --- | --- | --- |
| Dictar y pegar | Sí | Sí; GNOME pide permiso la primera vez |
| Atajos globales | Sí | Sí, como atajos personalizados de GNOME (solo al presionar) |
| Mantener para hablar (Hold-to-Talk) | Sí | No: los atajos personalizados de GNOME solo avisan al presionar |
| Captura de imagen | Sí | Sí; GNOME pide permiso la primera vez |
| Grabar pantalla y repetición | Sí | No: iniciá sesión con **Ubuntu en Xorg** |
| Reglas por aplicación | Sí | No: Wayland no informa la ventana activa |

- Al pedir permiso para pegar, activá **Permitir la interacción remota**, dejá marcado
  **Recordar esta decisión** y pulsá **Compartir**. Solo se pide acceso al teclado.
- En otros escritorios Wayland, creá a mano un atajo que ejecute
  `whispera-desktop --shortcut control+shift+Space` (la misma combinación configurada en la app).
- Todavía no funcionan **Dictar y enviar**, **Reemplazar la selección** ni la restauración del portapapeles.
- Antes de desinstalar en Wayland, si queda algún atajo «Whispera», borralo en
  Configuración → Teclado → Atajos personalizados.

## Compilar

Necesitás Node, Rust y los [requisitos de Tauri](https://v2.tauri.app/start/prerequisites/#linux), además de
`cmake`, `libclang-dev`, `libasound2-dev`, `libvulkan-dev`, `spirv-headers` y `glslc`.

```bash
cd apps/desktop
npm ci
export TRANSCRIBE_CMAKE_ARGS="-DGGML_NATIVE=OFF -DGGML_AVX=ON -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON -DGGML_BMI2=ON"
npm run tauri build -- --bundles deb
```

`GGML_NATIVE=OFF` evita que el paquete dependa del procesador donde se compiló.
El `.deb` queda en `src-tauri/target/release/bundle/deb`. El canal de actualizaciones
`linux-preview` todavía no está publicado: por ahora se actualiza instalando un `.deb` nuevo.
