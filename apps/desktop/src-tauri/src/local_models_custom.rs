//! Custom local speech models: user-imported `.gguf` / whisper `.bin` files
//! and read-only discovery of ASR models already cached in the local Hugging
//! Face Hub directory.
//!
//! Files are validated through `transcribe-cpp`'s `metadata_only` loader
//! before registration, so non-ASR GGUFs (such as LLMs or VAD models) are
//! cleanly rejected without loading any weights into RAM/VRAM.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::Mutex,
};
use transcribe_cpp::{Backend, Feature, Model, ModelOptions, Role};

const CUSTOM_PREFIX: &str = "custom-";
const CUSTOM_DIGITS: usize = 16;
const MANIFEST_FILE: &str = "custom-models.json";
const CUSTOM_SUBDIR: &str = "custom";
const MAX_NAME_CHARS: usize = 80;
/// `custom-models.json` lives in a user-chosen folder; never parse an unbounded file.
const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;
const MAX_MANIFEST_ENTRIES: usize = 256;
/// Bounds for the on-demand Hugging Face cache scan (each probe reads a GGUF header).
const MAX_HF_DIR_ENTRIES: usize = 4_096;
const MAX_HF_PROBES: usize = 128;
const COPY_BUFFER_BYTES: usize = 1024 * 1024;

static MANIFEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomModelEntry {
    pub id: String,
    pub name: String,
    pub path: String,
    /// `"import"` (copied into `<models_dir>/custom/`) or `"huggingface"` (used in-place, never deleted).
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub architecture: String,
    #[serde(default)]
    pub variant: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub supports_language_hint: bool,
    #[serde(default)]
    pub supports_language_detect: bool,
    #[serde(default)]
    pub supports_vocabulary: bool,
    #[serde(default)]
    pub supports_streaming: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HfFoundModel {
    pub path: String,
    pub name: String,
    pub repository: String,
    pub revision: String,
    pub file_name: String,
    pub bytes: u64,
    pub architecture: String,
    pub variant: String,
    pub languages: Vec<String>,
    pub supports_vocabulary: bool,
    pub supports_streaming: bool,
    pub catalog_id: Option<String>,
    pub already_imported: bool,
}

#[derive(Clone, Debug)]
pub struct ProbedModel {
    pub architecture: String,
    pub variant: String,
    pub languages: Vec<String>,
    pub supports_language_hint: bool,
    pub supports_language_detect: bool,
    pub supports_vocabulary: bool,
    pub supports_streaming: bool,
}

pub fn is_custom_id(id: &str) -> bool {
    let Some(hex) = id.strip_prefix(CUSTOM_PREFIX) else {
        return false;
    };
    hex.len() == CUSTOM_DIGITS
        && hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn custom_id_from_sha256(sha256: &str) -> Option<String> {
    if sha256.len() < CUSTOM_DIGITS {
        return None;
    }
    let prefix = sha256[..CUSTOM_DIGITS].to_ascii_lowercase();
    let id = format!("{CUSTOM_PREFIX}{prefix}");
    is_custom_id(&id).then_some(id)
}

pub fn validate_models_dir_setting(value: &str) -> Result<(), String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed.len() > 400 {
        return Err("La ruta de carpeta de modelos es demasiado larga".into());
    }
    let path = Path::new(trimmed);
    if !path.is_absolute() {
        return Err("La carpeta de modelos debe ser una ruta absoluta".into());
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err("La carpeta de modelos no puede contener '..'".into());
    }
    if fs::metadata(path).is_ok_and(|m| !m.is_dir()) {
        return Err("La ruta de modelos apunta a un archivo, no a una carpeta".into());
    }
    Ok(())
}

fn manifest_path(models_dir: &Path) -> PathBuf {
    models_dir.join(MANIFEST_FILE)
}

pub fn load_manifest(models_dir: &Path) -> Vec<CustomModelEntry> {
    let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    load_manifest_unlocked(models_dir)
}

enum ManifestRead {
    Missing,
    Corrupt,
    Entries(Vec<CustomModelEntry>),
}

fn valid_entry(entry: &CustomModelEntry) -> bool {
    is_custom_id(&entry.id)
        && matches!(entry.source.as_str(), "import" | "huggingface")
        && !entry.path.trim().is_empty()
        && Path::new(&entry.path).is_absolute()
        && entry.bytes > 0
}

/// Parses the manifest entry by entry, so one malformed or future-format
/// entry does not hide the rest, and caps size and count.
fn read_manifest_unlocked(models_dir: &Path) -> ManifestRead {
    let path = manifest_path(models_dir);
    let Ok(file) = File::open(&path) else {
        return ManifestRead::Missing;
    };
    let mut raw = String::new();
    if file
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_string(&mut raw)
        .is_err()
        || raw.len() as u64 > MAX_MANIFEST_BYTES
    {
        return ManifestRead::Corrupt;
    }
    let Ok(values) = serde_json::from_str::<Vec<serde_json::Value>>(&raw) else {
        return ManifestRead::Corrupt;
    };
    let mut seen = HashSet::new();
    let entries = values
        .into_iter()
        .filter_map(|value| serde_json::from_value::<CustomModelEntry>(value).ok())
        .filter(valid_entry)
        .filter(|entry| seen.insert(entry.id.clone()))
        .map(|mut entry| {
            entry.name = entry.name.chars().take(MAX_NAME_CHARS).collect();
            entry
        })
        .take(MAX_MANIFEST_ENTRIES)
        .collect();
    ManifestRead::Entries(entries)
}

fn load_manifest_unlocked(models_dir: &Path) -> Vec<CustomModelEntry> {
    match read_manifest_unlocked(models_dir) {
        ManifestRead::Entries(entries) => entries,
        ManifestRead::Missing | ManifestRead::Corrupt => Vec::new(),
    }
}

/// Like `load_manifest_unlocked`, but before a write moves an unreadable
/// manifest aside instead of silently replacing every registered model.
fn load_manifest_for_write(models_dir: &Path) -> Vec<CustomModelEntry> {
    match read_manifest_unlocked(models_dir) {
        ManifestRead::Entries(entries) => entries,
        ManifestRead::Missing => Vec::new(),
        ManifestRead::Corrupt => {
            let backup = models_dir.join(format!("{MANIFEST_FILE}.corrupt-{}", uuid::Uuid::new_v4()));
            let _ = fs::rename(manifest_path(models_dir), backup);
            Vec::new()
        }
    }
}

fn save_manifest_unlocked(models_dir: &Path, entries: &[CustomModelEntry]) -> Result<(), String> {
    fs::create_dir_all(models_dir).map_err(|e| format!("No se pudo crear la carpeta de modelos: {e}"))?;
    let target = manifest_path(models_dir);
    let pending = models_dir.join(format!("{MANIFEST_FILE}.{}.tmp", uuid::Uuid::new_v4()));
    let json = serde_json::to_string_pretty(entries).map_err(|e| e.to_string())?;
    let write_result = fs::write(&pending, json)
        .and_then(|_| fs::rename(&pending, &target));
    if let Err(err) = write_result {
        let _ = fs::remove_file(&pending);
        return Err(format!("No se pudo guardar el registro de modelos propios: {err}"));
    }
    Ok(())
}

pub fn find_entry(models_dir: &Path, id: &str) -> Option<CustomModelEntry> {
    if !is_custom_id(id) {
        return None;
    }
    load_manifest(models_dir).into_iter().find(|e| e.id == id)
}

pub fn entry_file_ready(entry: &CustomModelEntry) -> bool {
    let path = Path::new(&entry.path);
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == entry.bytes && m.len() > 0)
}

/// Validates a model file using `transcribe-cpp`'s `metadata_only` header load
/// without reading any model weights into memory.
pub fn probe_model_file(path: &Path) -> Result<ProbedModel, String> {
    if !path.is_file() {
        return Err("El archivo del modelo no existe".into());
    }
    crate::local_asr::ensure_backends_ready();
    let options = ModelOptions {
        backend: Backend::Cpu,
        metadata_only: true,
        ..Default::default()
    };
    let model = Model::load_with(path, &options)
        .map_err(|e| format!("El archivo no es un modelo compatible con transcribe.cpp: {e}"))?;
    if !model.roles().contains(Role::Asr) {
        return Err("El archivo no es un modelo de transcripción de voz (ASR)".into());
    }
    let arch = model.arch();
    let variant = model.variant();
    let caps = model
        .capabilities()
        .map_err(|e| format!("No se pudieron leer las capacidades del modelo: {e}"))?;
    let supports_vocabulary =
        model.supports(Feature::Vocabulary) || model.supports(Feature::ContextPrompt);
    let supports_language_hint = !matches!(
        arch.as_str(),
        "parakeet" | "gigaam" | "granite_speech5_ctc"
    ) || variant.contains("nemotron");
    let supports_language_detect =
        caps.supports_language_detect || arch == "granite_speech5_ctc";
    Ok(ProbedModel {
        architecture: arch,
        variant,
        languages: caps.languages,
        supports_language_hint,
        supports_language_detect,
        supports_vocabulary,
        supports_streaming: caps.supports_streaming,
    })
}

fn hex_digest(hasher: Sha256) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for b in hasher.finalize() {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn sha256_file(path: &Path) -> Result<(u64, String), String> {
    let mut file = File::open(path).map_err(|e| format!("No se pudo abrir el modelo: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; COPY_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = file
            .read(&mut buf)
            .map_err(|e| format!("No se pudo leer el modelo: {e}"))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        hasher.update(&buf[..read]);
    }
    Ok((total, hex_digest(hasher)))
}

/// Copies `source` into `pending` while hashing it: a multi-GB GGUF is read
/// from disk exactly once during an import.
fn copy_and_hash(source: &Path, pending: &Path) -> Result<(u64, String), String> {
    let mut src = File::open(source).map_err(|e| format!("No se pudo abrir el archivo: {e}"))?;
    let mut dst = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(pending)
        .map_err(|e| format!("No se pudo copiar el modelo: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; COPY_BUFFER_BYTES];
    let mut total = 0u64;
    loop {
        let read = src
            .read(&mut buf)
            .map_err(|e| format!("No se pudo leer el archivo: {e}"))?;
        if read == 0 {
            break;
        }
        total += read as u64;
        hasher.update(&buf[..read]);
        dst.write_all(&buf[..read])
            .map_err(|e| format!("No se pudo escribir el modelo: {e}"))?;
    }
    dst.flush().map_err(|e| e.to_string())?;
    Ok((total, hex_digest(hasher)))
}

/// Deletes a temporary file when dropped unless it was promoted.
struct PendingFile(Option<PathBuf>);

impl PendingFile {
    fn path(&self) -> &Path {
        self.0.as_deref().expect("pending file already promoted")
    }
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for PendingFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

fn sanitize_name(requested: Option<&str>, path: &Path, variant: &str) -> String {
    let raw = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| (!variant.trim().is_empty()).then_some(variant.trim()))
        .or_else(|| path.file_stem().and_then(|s| s.to_str()))
        .unwrap_or("Modelo propio");
    raw.chars().take(MAX_NAME_CHARS).collect()
}

fn validate_model_extension(path: &Path) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext != "gguf" && ext != "bin" {
        return Err("Seleccioná un archivo de modelo .gguf o .bin".into());
    }
    Ok(())
}

fn entry_from_probe(
    id: String,
    name: String,
    path: &Path,
    source: &str,
    origin: Option<String>,
    probed: ProbedModel,
    bytes: u64,
    sha256: String,
) -> CustomModelEntry {
    CustomModelEntry {
        id,
        name,
        path: path.to_string_lossy().into_owned(),
        source: source.into(),
        origin,
        architecture: probed.architecture,
        variant: probed.variant,
        bytes,
        sha256,
        languages: probed.languages,
        supports_language_hint: probed.supports_language_hint,
        supports_language_detect: probed.supports_language_detect,
        supports_vocabulary: probed.supports_vocabulary,
        supports_streaming: probed.supports_streaming,
    }
}

/// Imports a user model file from disk by copying it into `<models_dir>/custom/`.
///
/// The source header is probed first so a non-ASR file is rejected without
/// copying gigabytes; then the file is copied and hashed in one pass, and the
/// copy itself is probed again, so what gets registered is exactly the bytes
/// that were validated even if the source changes meanwhile.
pub fn import_from_disk(
    models_dir: &Path,
    source: &Path,
    display_name: Option<&str>,
) -> Result<CustomModelEntry, String> {
    import_from_disk_with(models_dir, source, display_name, probe_model_file)
}

fn import_from_disk_with(
    models_dir: &Path,
    source: &Path,
    display_name: Option<&str>,
    probe: impl Fn(&Path) -> Result<ProbedModel, String>,
) -> Result<CustomModelEntry, String> {
    validate_model_extension(source)?;
    if !source.is_absolute() {
        return Err("La ruta del modelo debe ser absoluta".into());
    }
    probe(source)?;
    let ext = source
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("gguf")
        .to_ascii_lowercase();
    let custom_dir = models_dir.join(CUSTOM_SUBDIR);
    fs::create_dir_all(&custom_dir)
        .map_err(|e| format!("No se pudo preparar la carpeta de modelos: {e}"))?;
    // Keep the model extension: transcribe.cpp tells GGUF from legacy whisper `.bin` by it.
    let pending = PendingFile(Some(
        custom_dir.join(format!(".import-{}.{ext}", uuid::Uuid::new_v4())),
    ));
    let (bytes, sha256) = copy_and_hash(source, pending.path())?;
    if bytes == 0 {
        return Err("El archivo del modelo está vacío".into());
    }
    let probed = probe(pending.path())?;
    let id = custom_id_from_sha256(&sha256).ok_or("No se pudo generar el identificador del modelo")?;
    let target = custom_dir.join(format!("{id}.{ext}"));
    let entry = entry_from_probe(
        id,
        sanitize_name(display_name, source, &probed.variant),
        &target,
        "import",
        source
            .file_name()
            .and_then(|s| s.to_str())
            .map(str::to_owned),
        probed,
        bytes,
        sha256,
    );
    // Promote the copy and register it atomically with respect to `remove_custom`.
    let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if fs::metadata(&target).is_ok_and(|m| m.is_file() && m.len() == bytes) {
        // Same content-addressed id and size: keep the existing copy (it may be
        // memory-mapped by the loaded model and cannot be replaced on Windows).
        drop(pending);
    } else {
        fs::rename(pending.path(), &target)
            .map_err(|e| format!("No se pudo finalizar la importación: {e}"))?;
        pending.keep();
    }
    upsert_manifest_entry_unlocked(models_dir, entry.clone())?;
    Ok(entry)
}

/// Hugging Face stores LFS files as `blobs/<sha256>`; when the snapshot file
/// resolves to such a blob, its name already is the verified SHA-256 and the
/// multi-GB file does not have to be read again.
fn hf_blob_sha256(canonical_file: &Path) -> Option<String> {
    let name = canonical_file.file_name()?.to_str()?;
    let parent = canonical_file.parent()?.file_name()?.to_str()?;
    (parent == "blobs"
        && name.len() == 64
        && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
    .then(|| name.to_owned())
}

/// Registers a Hugging Face cache GGUF model in-place without copying or modifying
/// anything inside the Hugging Face cache.
pub fn import_from_hf_cache(
    models_dir: &Path,
    cache_file: &Path,
    display_name: Option<&str>,
) -> Result<CustomModelEntry, String> {
    let hub = hf_hub_dir().ok_or("No se encontró la caché local de Hugging Face")?;
    import_from_hub_at(&hub, models_dir, cache_file, display_name, probe_model_file)
}

fn import_from_hub_at(
    hub: &Path,
    models_dir: &Path,
    cache_file: &Path,
    display_name: Option<&str>,
    probe: impl Fn(&Path) -> Result<ProbedModel, String>,
) -> Result<CustomModelEntry, String> {
    validate_model_extension(cache_file)?;
    let canonical_hub = hub
        .canonicalize()
        .map_err(|e| format!("No se pudo leer la caché de Hugging Face: {e}"))?;
    let canonical_file = cache_file
        .canonicalize()
        .map_err(|e| format!("No se pudo acceder al archivo en caché: {e}"))?;
    // Allow symlinked snapshot files whose target blob lives inside the same hub dir.
    if !canonical_file.starts_with(&canonical_hub) || !canonical_file.is_file() {
        return Err("El archivo debe pertenecer a la caché local de Hugging Face".into());
    }
    // Probe and hash the resolved file, not the path the caller sent, so a
    // swapped symlink cannot validate one file and register another.
    let probed = probe(&canonical_file)?;
    let (bytes, sha256) = match hf_blob_sha256(&canonical_file) {
        Some(sha) => (
            fs::metadata(&canonical_file)
                .map_err(|e| format!("No se pudo leer el modelo: {e}"))?
                .len(),
            sha,
        ),
        None => sha256_file(&canonical_file)?,
    };
    if bytes == 0 {
        return Err("El archivo del modelo está vacío".into());
    }
    let id = custom_id_from_sha256(&sha256).ok_or("No se pudo generar el identificador del modelo")?;
    let entry = entry_from_probe(
        id,
        sanitize_name(display_name, cache_file, &probed.variant),
        cache_file,
        "huggingface",
        parse_hf_origin(cache_file),
        probed,
        bytes,
        sha256,
    );
    upsert_manifest_entry(models_dir, entry.clone())?;
    Ok(entry)
}

fn upsert_manifest_entry(models_dir: &Path, entry: CustomModelEntry) -> Result<(), String> {
    let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    upsert_manifest_entry_unlocked(models_dir, entry)
}

fn upsert_manifest_entry_unlocked(models_dir: &Path, entry: CustomModelEntry) -> Result<(), String> {
    let mut entries = load_manifest_for_write(models_dir);
    if let Some(existing) = entries.iter_mut().find(|e| e.id == entry.id) {
        *existing = entry;
    } else {
        if entries.len() >= MAX_MANIFEST_ENTRIES {
            return Err("Se alcanzó el máximo de modelos propios registrados".into());
        }
        entries.push(entry);
    }
    save_manifest_unlocked(models_dir, &entries)
}

/// Removes a custom model from the manifest. Deletes the file on disk ONLY when
/// Whispera owns the copy (`source == "import"` inside `<models_dir>/custom/`).
/// Files linked from the Hugging Face cache are never touched.
///
/// Returns `Ok(false)` when this manifest does not hold the id.
pub fn remove_custom(models_dir: &Path, id: &str) -> Result<bool, String> {
    if !is_custom_id(id) {
        return Err("Modelo propio desconocido".into());
    }
    // The lock spans the file deletion so a concurrent import of the same
    // content cannot re-register the file between unregistering and deleting.
    let _guard = MANIFEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut entries = load_manifest_unlocked(models_dir);
    let Some(pos) = entries.iter().position(|e| e.id == id) else {
        return Ok(false);
    };
    let removed = entries.remove(pos);
    if removed.source == "import" {
        let custom_root = models_dir.join(CUSTOM_SUBDIR);
        let target = PathBuf::from(&removed.path);
        if let (Ok(canon_root), Ok(canon_target)) = (custom_root.canonicalize(), target.canonicalize()) {
            let link = fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink());
            if canon_target.starts_with(&canon_root) && !link {
                match fs::remove_file(&canon_target) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(format!("No se pudo borrar el archivo del modelo: {e}"));
                    }
                    _ => {}
                }
            }
        }
    }
    save_manifest_unlocked(models_dir, &entries)?;
    Ok(true)
}

/// Locates the local Hugging Face Hub cache folder, if it exists.
pub fn hf_hub_dir() -> Option<PathBuf> {
    let from_env = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = from_env("HF_HUB_CACHE")
        .or_else(|| from_env("HF_HOME").map(|h| h.join("hub")))
        .or_else(|| {
            from_env("USERPROFILE")
                .or_else(|| from_env("HOME"))
                .map(|h| h.join(".cache").join("huggingface").join("hub"))
        })?;
    dir.is_dir().then_some(dir)
}

fn parse_hf_origin(path: &Path) -> Option<String> {
    // Expected: .../models--owner--name/snapshots/<rev>/<file>
    let mut rev: Option<String> = None;
    let mut repo: Option<String> = None;
    let components: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    for (i, part) in components.iter().enumerate() {
        if let Some(rest) = part.strip_prefix("models--") {
            repo = Some(rest.replacen("--", "/", 1));
            if components.get(i + 1).map(String::as_str) == Some("snapshots") {
                if let Some(r) = components.get(i + 2) {
                    rev = Some(r.chars().take(7).collect());
                }
            }
        }
    }
    match (repo, rev) {
        (Some(r), Some(v)) => Some(format!("{r}@{v}")),
        (Some(r), None) => Some(r),
        _ => None,
    }
}

/// On-demand, read-only scan of the local Hugging Face Hub cache for ASR GGUF
/// models compatible with `transcribe-cpp`. Never modifies cache contents.
pub fn scan_hf_cache(models_dir: &Path) -> Vec<HfFoundModel> {
    let Some(hub) = hf_hub_dir() else {
        return Vec::new();
    };
    scan_hf_hub_at(&hub, models_dir)
}

pub fn scan_hf_hub_at(hub: &Path, models_dir: &Path) -> Vec<HfFoundModel> {
    scan_hf_hub_with(hub, models_dir, probe_model_file)
}

fn canonical_or_self(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn scan_hf_hub_with(
    hub: &Path,
    models_dir: &Path,
    probe: impl Fn(&Path) -> Result<ProbedModel, String>,
) -> Vec<HfFoundModel> {
    // Compare canonical paths: the manifest stores whatever path was linked,
    // and Windows paths can differ only in case or `\\?\` prefix.
    let imported_paths: HashSet<PathBuf> = load_manifest(models_dir)
        .iter()
        .map(|e| canonical_or_self(Path::new(&e.path)))
        .collect();
    let Ok(repos) = fs::read_dir(hub) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    let mut seen_canon = HashSet::new();
    let mut visited = 0usize;
    let mut probes = 0usize;
    'repos: for repo in repos.flatten() {
        visited += 1;
        if visited > MAX_HF_DIR_ENTRIES {
            break;
        }
        let folder = repo.file_name().to_string_lossy().into_owned();
        let Some(rest) = folder.strip_prefix("models--") else {
            continue;
        };
        let repository = rest.replacen("--", "/", 1);
        let Ok(snapshots) = fs::read_dir(repo.path().join("snapshots")) else {
            continue;
        };
        for snap in snapshots.flatten() {
            visited += 1;
            if visited > MAX_HF_DIR_ENTRIES {
                break 'repos;
            }
            let revision = snap.file_name().to_string_lossy().into_owned();
            let Ok(files) = fs::read_dir(snap.path()) else {
                continue;
            };
            for file in files.flatten() {
                visited += 1;
                if visited > MAX_HF_DIR_ENTRIES || probes >= MAX_HF_PROBES {
                    break 'repos;
                }
                let path = file.path();
                if path
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_none_or(|ext| !ext.eq_ignore_ascii_case("gguf"))
                {
                    continue;
                }
                let Ok(meta) = fs::metadata(&path) else {
                    continue;
                };
                if !meta.is_file() || meta.len() == 0 {
                    continue;
                }
                let canonical = canonical_or_self(&path);
                if !seen_canon.insert(canonical.clone()) {
                    continue;
                }
                probes += 1;
                let Ok(probed) = probe(&path) else {
                    continue;
                };
                let file_name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("model.gguf")
                    .to_owned();
                let catalog_id = crate::local_asr::match_catalog_file(&file_name, meta.len());
                let name = sanitize_name(None, &path, &probed.variant);
                let already_imported = imported_paths.contains(&canonical);
                found.push(HfFoundModel {
                    path: path.to_string_lossy().into_owned(),
                    name,
                    repository: repository.clone(),
                    revision: revision.chars().take(7).collect(),
                    file_name,
                    bytes: meta.len(),
                    architecture: probed.architecture,
                    variant: probed.variant,
                    languages: probed.languages,
                    supports_vocabulary: probed.supports_vocabulary,
                    supports_streaming: probed.supports_streaming,
                    catalog_id,
                    already_imported,
                });
            }
        }
    }
    found.sort_by(|a, b| {
        a.catalog_id
            .is_none()
            .cmp(&b.catalog_id.is_none())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_id_validation_and_generation() {
        let sha = "5859f77944efcd8eafa23a6350731960b2b55b2203df51f319665c807d802cc7";
        let id = custom_id_from_sha256(sha).unwrap();
        assert_eq!(id, "custom-5859f77944efcd8e");
        assert!(is_custom_id(&id));
        assert!(!is_custom_id("custom-short"));
        assert!(!is_custom_id("custom-ZZZZZZZZZZZZZZZZ"));
        assert!(!is_custom_id("parakeet-v3"));
    }

    #[test]
    fn models_dir_setting_validation_rejects_relative_and_traversal() {
        assert!(validate_models_dir_setting("").is_ok());
        assert!(validate_models_dir_setting("relative/path").is_err());
        #[cfg(windows)]
        {
            assert!(validate_models_dir_setting(r"E:\Modelos\Whispera").is_ok());
            assert!(validate_models_dir_setting(r"E:\Modelos\..\Otro").is_err());
        }
        #[cfg(not(windows))]
        {
            assert!(validate_models_dir_setting("/tmp/whispera-models").is_ok());
            assert!(validate_models_dir_setting("/tmp/../etc").is_err());
        }
    }

    #[test]
    fn manifest_roundtrip_and_safe_removal_never_deletes_hf_files() {
        let root = std::env::temp_dir().join(format!("whispera-custom-models-{}", uuid::Uuid::new_v4()));
        let custom_dir = root.join(CUSTOM_SUBDIR);
        let hf_dir = root.join("hf-sim");
        fs::create_dir_all(&custom_dir).unwrap();
        fs::create_dir_all(&hf_dir).unwrap();

        let owned_file = custom_dir.join("custom-0123456789abcdef.gguf");
        let hf_file = hf_dir.join("external.gguf");
        fs::write(&owned_file, b"owned-bytes").unwrap();
        fs::write(&hf_file, b"hf-bytes").unwrap();

        let owned_entry = CustomModelEntry {
            id: "custom-0123456789abcdef".into(),
            name: "Propio".into(),
            path: owned_file.to_string_lossy().into_owned(),
            source: "import".into(),
            origin: Some("mio.gguf".into()),
            architecture: "whisper".into(),
            variant: "whisper-custom".into(),
            bytes: 11,
            sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            languages: vec!["es".into(), "en".into()],
            supports_language_hint: true,
            supports_language_detect: true,
            supports_vocabulary: true,
            supports_streaming: false,
        };
        let hf_entry = CustomModelEntry {
            id: "custom-fedcba9876543210".into(),
            name: "Desde HF".into(),
            path: hf_file.to_string_lossy().into_owned(),
            source: "huggingface".into(),
            origin: Some("owner/repo@1234567".into()),
            architecture: "parakeet".into(),
            variant: "tdt-0.6b".into(),
            bytes: 8,
            sha256: "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210".into(),
            languages: vec!["es".into()],
            supports_language_hint: false,
            supports_language_detect: true,
            supports_vocabulary: false,
            supports_streaming: false,
        };

        upsert_manifest_entry(&root, owned_entry).unwrap();
        upsert_manifest_entry(&root, hf_entry).unwrap();
        assert_eq!(load_manifest(&root).len(), 2);
        assert!(entry_file_ready(&find_entry(&root, "custom-0123456789abcdef").unwrap()));

        // Removing an imported model deletes our owned copy.
        assert!(remove_custom(&root, "custom-0123456789abcdef").unwrap());
        assert!(!owned_file.exists());
        // A second removal reports that this manifest no longer holds it.
        assert!(!remove_custom(&root, "custom-0123456789abcdef").unwrap());
        assert_eq!(load_manifest(&root).len(), 1);

        // Removing a Hugging Face linked model unregisters it without touching the cache file.
        assert!(remove_custom(&root, "custom-fedcba9876543210").unwrap());
        assert!(hf_file.exists());
        assert!(load_manifest(&root).is_empty());

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parse_hf_origin_extracts_repo_and_short_revision() {
        let path = PathBuf::from("/home/u/.cache/huggingface/hub/models--handy-computer--cohere-transcribe-2.0-gguf/snapshots/c5ee570b152bafdede71a08da15a10526d889209/cohere-transcribe-2.0-Q8_0.gguf");
        assert_eq!(
            parse_hf_origin(&path).as_deref(),
            Some("handy-computer/cohere-transcribe-2.0-gguf@c5ee570")
        );
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("whispera-{tag}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn fake_probe(path: &Path) -> Result<ProbedModel, String> {
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        if !bytes.starts_with(b"ASR") {
            return Err("no es ASR".into());
        }
        Ok(ProbedModel {
            architecture: "whisper".into(),
            variant: "whisper-test".into(),
            languages: vec!["es".into()],
            supports_language_hint: true,
            supports_language_detect: true,
            supports_vocabulary: true,
            supports_streaming: false,
        })
    }

    fn sample_entry(id: &str, path: &Path) -> CustomModelEntry {
        CustomModelEntry {
            id: id.into(),
            name: "Modelo".into(),
            path: path.to_string_lossy().into_owned(),
            source: "import".into(),
            origin: None,
            architecture: "whisper".into(),
            variant: String::new(),
            bytes: 4,
            sha256: "0".repeat(64),
            languages: vec![],
            supports_language_hint: true,
            supports_language_detect: false,
            supports_vocabulary: false,
            supports_streaming: false,
        }
    }

    #[test]
    fn corrupt_manifest_is_backed_up_instead_of_silently_overwritten() {
        let root = temp_root("manifest-corrupt");
        fs::write(root.join(MANIFEST_FILE), b"{ not json").unwrap();
        assert!(load_manifest(&root).is_empty());
        upsert_manifest_entry(&root, sample_entry("custom-0123456789abcdef", &root.join("a.gguf"))).unwrap();
        assert_eq!(load_manifest(&root).len(), 1);
        let backups = fs::read_dir(&root)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".corrupt-"))
            .count();
        assert_eq!(backups, 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn manifest_skips_invalid_entries_and_ignores_oversized_files() {
        let root = temp_root("manifest-filter");
        let good = sample_entry("custom-0123456789abcdef", &root.join("a.gguf"));
        let mut bad_id = good.clone();
        bad_id.id = "parakeet-v3".into();
        let mut bad_source = good.clone();
        bad_source.id = "custom-1111111111111111".into();
        bad_source.source = "elsewhere".into();
        let mut relative = good.clone();
        relative.id = "custom-2222222222222222".into();
        relative.path = "relative/model.gguf".into();
        let mut values = vec![
            serde_json::to_value(&good).unwrap(),
            serde_json::to_value(&good).unwrap(),
            serde_json::to_value(&bad_id).unwrap(),
            serde_json::to_value(&bad_source).unwrap(),
            serde_json::to_value(&relative).unwrap(),
        ];
        values.push(serde_json::json!({"id": "custom-3333333333333333", "unexpected": true}));
        fs::write(root.join(MANIFEST_FILE), serde_json::to_vec(&values).unwrap()).unwrap();
        let loaded = load_manifest(&root);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, good.id);

        let huge = vec![b' '; (MAX_MANIFEST_BYTES + 16) as usize];
        fs::write(root.join(MANIFEST_FILE), huge).unwrap();
        assert!(load_manifest(&root).is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn import_copies_once_validates_the_copy_and_is_idempotent() {
        let root = temp_root("import");
        let models = root.join("models");
        let source = root.join("mi-modelo.GGUF");
        fs::write(&source, b"ASR-model-bytes").unwrap();

        let entry = import_from_disk_with(&models, &source, None, fake_probe).unwrap();
        assert!(is_custom_id(&entry.id));
        assert_eq!(entry.bytes, 15);
        assert_eq!(entry.sha256, sha256_file(&source).unwrap().1);
        assert!(Path::new(&entry.path).starts_with(models.join(CUSTOM_SUBDIR)));
        assert!(entry.path.ends_with(".gguf"));
        assert_eq!(fs::read(&entry.path).unwrap(), b"ASR-model-bytes");

        // Re-importing the same content keeps one copy and one manifest entry.
        let again = import_from_disk_with(&models, &source, Some("Otro nombre"), fake_probe).unwrap();
        assert_eq!(again.id, entry.id);
        assert_eq!(load_manifest(&models).len(), 1);
        assert_eq!(load_manifest(&models)[0].name, "Otro nombre");
        let files: Vec<_> = fs::read_dir(models.join(CUSTOM_SUBDIR)).unwrap().flatten().collect();
        assert_eq!(files.len(), 1, "no temporary copies are left behind");

        // Removing during or after an import never leaves a dangling entry.
        assert!(remove_custom(&models, &entry.id).unwrap());
        assert!(!Path::new(&entry.path).exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn import_rejects_when_the_copied_bytes_are_not_asr() {
        let root = temp_root("import-toctou");
        let models = root.join("models");
        let source = root.join("cambia.gguf");
        fs::write(&source, b"ASR-header").unwrap();
        // Simulates the source being swapped after the first probe: the copy fails validation.
        let calls = std::cell::Cell::new(0);
        let probe = |path: &Path| {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                fake_probe(path)
            } else {
                Err("cambió".to_owned())
            }
        };
        assert!(import_from_disk_with(&models, &source, None, probe).is_err());
        assert!(load_manifest(&models).is_empty());
        let leftovers = fs::read_dir(models.join(CUSTOM_SUBDIR)).unwrap().count();
        assert_eq!(leftovers, 0);

        // Non-model extensions and non-ASR files are rejected before copying.
        let text = root.join("notas.txt");
        fs::write(&text, b"ASR").unwrap();
        assert!(import_from_disk_with(&models, &text, None, fake_probe).is_err());
        let llm = root.join("llm.gguf");
        fs::write(&llm, b"GGUF-llm").unwrap();
        assert!(import_from_disk_with(&models, &llm, None, fake_probe).is_err());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hf_import_requires_hub_files_and_reuses_blob_hashes() {
        let root = temp_root("hf-import");
        let hub = root.join("hub");
        let models = root.join("models");
        let blobs = hub.join("models--owner--repo").join("blobs");
        fs::create_dir_all(&blobs).unwrap();
        let sha = "ab".repeat(32);
        let blob = blobs.join(&sha);
        fs::write(&blob, b"ASR-blob").unwrap();
        assert_eq!(hf_blob_sha256(&blob.canonicalize().unwrap()).as_deref(), Some(sha.as_str()));

        let snapshot = hub.join("models--owner--repo").join("snapshots").join("0123456789abcdef");
        fs::create_dir_all(&snapshot).unwrap();
        let file = snapshot.join("model.gguf");
        fs::write(&file, b"ASR-snapshot").unwrap();
        let entry = import_from_hub_at(&hub, &models, &file, None, fake_probe).unwrap();
        assert_eq!(entry.source, "huggingface");
        assert_eq!(entry.sha256, sha256_file(&file).unwrap().1);
        assert_eq!(entry.origin.as_deref(), Some("owner/repo@0123456"));

        let outside = root.join("outside.gguf");
        fs::write(&outside, b"ASR-outside").unwrap();
        assert!(import_from_hub_at(&hub, &models, &outside, None, fake_probe).is_err());
        let escape = snapshot.join("..").join("..").join("..").join("..").join("outside.gguf");
        assert!(import_from_hub_at(&hub, &models, &escape, None, fake_probe).is_err());

        // Removing a linked model never deletes the cache file.
        assert!(remove_custom(&models, &entry.id).unwrap());
        assert!(file.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn hf_scan_marks_imported_models_and_survives_non_ascii_revisions() {
        let root = temp_root("hf-scan");
        let hub = root.join("hub");
        let models = root.join("models");
        let snapshot = hub.join("models--owner--asr").join("snapshots").join("ñandú-revisión");
        fs::create_dir_all(&snapshot).unwrap();
        let asr = snapshot.join("asr.gguf");
        fs::write(&asr, b"ASR-scan").unwrap();
        fs::write(snapshot.join("llm.gguf"), b"GGUF-llm").unwrap();
        fs::write(snapshot.join("readme.md"), b"ASR").unwrap();

        let found = scan_hf_hub_with(&hub, &models, fake_probe);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].repository, "owner/asr");
        assert_eq!(found[0].revision, "ñandú-r");
        assert!(!found[0].already_imported);

        import_from_hub_at(&hub, &models, &asr, None, fake_probe).unwrap();
        let found = scan_hf_hub_with(&hub, &models, fake_probe);
        assert!(found[0].already_imported);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn models_dir_setting_rejects_files() {
        let root = temp_root("models-dir-file");
        let file = root.join("no-es-carpeta.txt");
        fs::write(&file, b"x").unwrap();
        assert!(validate_models_dir_setting(&file.to_string_lossy()).is_err());
        assert!(validate_models_dir_setting(&root.to_string_lossy()).is_ok());
        fs::remove_dir_all(&root).unwrap();
    }
}
