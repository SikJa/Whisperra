import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AlertTriangle, Check, Cloud, Download, FolderOpen, HardDrive, LoaderCircle, Plus, RotateCcw, Search, Trash2, X } from "lucide-react";
import { gpuHealthReset, gpuHealthStatus, native, type GpuFailure, type Settings } from "./client";
import "./local-engine.css";

type LocalModel = {
  id: string;
  name: string;
  description: string;
  bytes: number;
  installed: boolean;
  architecture?: string;
  source?: "catalog" | "import" | "huggingface";
  languages?: string[];
  supportsVocabulary?: boolean;
  supportsStreaming?: boolean;
  origin?: string;
};
type HfFoundModel = {
  path: string;
  name: string;
  repository: string;
  revision: string;
  fileName: string;
  bytes: number;
  architecture: string;
  variant: string;
  languages: string[];
  supportsVocabulary: boolean;
  supportsStreaming: boolean;
  catalogId?: string | null;
  alreadyImported: boolean;
};
type Install = { phase: "" | "downloading" | "verifying" | "error"; model: string; downloaded: number; total: number; error: string };
type Status = { models: LocalModel[]; install: Install; device: string; loaded: string; error: string; modelsDir?: string; customModelsDir?: string; loading?: boolean };

const size = (bytes: number) => bytes >= 1e9 ? `${(bytes / 1e9).toFixed(1)} GB` : `${Math.round(bytes / 1e6)} MB`;

/** Minimal monochrome Groq mark (clean geometry, no colored tile). */
export function GroqMark({ size: px = 15 }: { size?: number }) {
  return (
    <svg width={px} height={px} viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <circle cx="12" cy="12" r="8.25" stroke="currentColor" strokeWidth="2.2" />
      <path d="M12 12h8.25" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" />
    </svg>
  );
}

// Apple SwiftUI segmented control (transitions.dev #16) + grouped local model catalog.
export function LocalEngine({
  settings,
  patch,
  onError,
  onReady,
  keyConfigured,
  activeProviderName,
}: {
  settings: Settings;
  patch: (value: Partial<Settings>) => void;
  onError: (message: string) => void;
  onReady?: (ready: boolean) => void;
  keyConfigured?: boolean;
  activeProviderName?: string;
}) {
  const [status, setStatus] = useState<Status>();
  const [gpuFailures, setGpuFailures] = useState<GpuFailure[]>([]);
  const [resettingGpu, setResettingGpu] = useState(false);
  const [importing, setImporting] = useState(false);
  const [scanningHf, setScanningHf] = useState(false);
  const [hfResults, setHfResults] = useState<HfFoundModel[] | null>(null);
  const preview06=!native&&location.pathname.endsWith("/ajustes.html");
  const engine = settings.transcriptionEngine ?? "groq";
  const isLocal = engine === "local";
  const selected = settings.localModel ?? "parakeet-v3";
  const busy = status?.install.phase === "downloading" || status?.install.phase === "verifying";
  const loading = status?.loading === true;
  const refresh = () => { if (native) void invoke<Status>("local_models").then(next => { if (next) setStatus(next); }).catch(() => {}); };
  useEffect(() => {
    if (!native || !isLocal) return;
    let alive = true;
    void gpuHealthStatus().then(list => { if (alive) setGpuFailures(list); }).catch(() => {});
    return () => { alive = false; };
  }, [isLocal]);
  const resetGpuHealth = async () => {
    if (!native || resettingGpu) return;
    setResettingGpu(true);
    try {
      await gpuHealthReset();
      setGpuFailures([]);
      refresh();
    } catch (e) {
      onError(String(e));
    } finally {
      setResettingGpu(false);
    }
  };
  const wantedDir = (settings.modelsDir ?? "").trim();
  // The folder setting reaches the backend through the debounced autosave: re-read
  // until the backend reports it applied (bounded, in case saving is rejected).
  useEffect(() => {
    setHfResults(null);
    refresh();
    if (!native) return;
    let alive = true;
    let tries = 0;
    const timer = setInterval(() => {
      tries += 1;
      void invoke<Status>("local_models").then(next => {
        if (!alive || !next) return;
        setStatus(next);
        if ((next.customModelsDir ?? "") === wantedDir || tries >= 10) clearInterval(timer);
      }).catch(() => { if (tries >= 10) clearInterval(timer); });
    }, 300);
    return () => { alive = false; clearInterval(timer); };
  }, [wantedDir]);

  // Choosing an engine/model saves through autosave and then preloads: look
  // again shortly so the load-in-progress poll below can pick it up.
  useEffect(() => {
    if (!native || engine !== "local") return;
    const timers = [600, 1500].map(ms => setTimeout(refresh, ms));
    return () => timers.forEach(clearTimeout);
  }, [engine, selected]);

  // Poll only while a download runs or a model load is actually in progress
  // (an idle-unloaded model is not "loading" and must not poll forever).
  useEffect(() => {
    if (!busy && !loading) return;
    const id = setInterval(refresh, 400);
    return () => clearInterval(id);
  }, [busy, loading]);

  const install = (id: string) => {
    void invoke("local_model_install", { id }).then(() => { refresh(); patch({ localModel: id }); }).catch(e => { refresh(); if (!String(e).includes("cancelada")) onError(String(e)); });
    setTimeout(refresh, 100);
  };
  const remove = (id: string) => void invoke("local_model_remove", { id }).then(refresh).catch(e => onError(String(e)));
  const importGguf = async () => {
    if (!native || importing) return;
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const picked = await open({
        multiple: false,
        title: "Importar modelo de voz local",
        filters: [{ name: "Modelos GGUF / Whisper", extensions: ["gguf", "bin"] }],
      });
      if (!picked || typeof picked !== "string") return;
      setImporting(true);
      const entry = await invoke<{ id: string }>("local_model_import", { path: picked });
      refresh();
      patch({ localModel: entry.id });
    } catch (e) {
      onError(String(e));
    } finally {
      setImporting(false);
    }
  };
  const scanHf = async () => {
    if (!native || scanningHf) return;
    setScanningHf(true);
    try {
      const found = await invoke<HfFoundModel[]>("local_models_scan_hf");
      setHfResults(found);
    } catch (e) {
      onError(String(e));
    } finally {
      setScanningHf(false);
    }
  };
  const linkHf = async (model: HfFoundModel) => {
    if (!native || importing) return;
    setImporting(true);
    try {
      const entry = await invoke<{ id: string }>("local_model_import_hf", { path: model.path, name: model.name });
      refresh();
      patch({ localModel: entry.id });
      setHfResults(prev => prev ? prev.map(item => item.path === model.path ? { ...item, alreadyImported: true } : item) : prev);
    } catch (e) {
      onError(String(e));
    } finally {
      setImporting(false);
    }
  };
  const pickModelsDir = async () => {
    if (!native) return;
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const picked = await open({ directory: true, multiple: false, title: "Elegir carpeta para modelos locales" });
      if (picked && typeof picked === "string") {
        patch({ modelsDir: picked });
      }
    } catch (e) {
      onError(String(e));
    }
  };
  const selectedModel = status?.models.find(m => m.id === selected);
  const ready = selectedModel?.installed ?? false;
  const isTinyAsr = selectedModel?.architecture === "tinyasr";
  useEffect(() => { onReady?.(ready); }, [ready]);

  // Sliding pill measurement (transitions.dev #16: snap on mount & resize, tween on click)
  const barRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLSpanElement>(null);
  const groqRef = useRef<HTMLButtonElement>(null);
  const localRef = useRef<HTMLButtonElement>(null);
  const mounted = useRef(false);

  useLayoutEffect(() => {
    const pill = pillRef.current;
    const tab = isLocal ? localRef.current : groqRef.current;
    if (!pill || !tab) return;
    const place = (instant: boolean) => {
      if (instant) {
        pill.style.transition = "none";
      }
      pill.style.transform = `translateX(${tab.offsetLeft}px)`;
      pill.style.width = `${tab.offsetWidth}px`;
      if (instant) {
        void pill.offsetWidth;
        pill.style.transition = "";
      }
    };
    place(!mounted.current);
    mounted.current = true;
    const onResize = () => place(true);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, [engine]);

  const engineTabs = <div className="t-tabs" ref={barRef} role="tablist" aria-label="Motor de transcripción">
        <span className="t-tabs-pill" ref={pillRef} aria-hidden="true" />
        <button
          ref={groqRef}
          type="button"
          className="t-tab"
          role="tab"
          aria-selected={!isLocal}
          onClick={() => patch({ transcriptionEngine: "groq" })}
        >
          {(!activeProviderName || activeProviderName === "Groq") ? <GroqMark size={14} /> : <Cloud size={14} />}
          <span>{preview06?"Nube":"Nube y API"}</span>
        </button>
        <button
          ref={localRef}
          type="button"
          className="t-tab"
          role="tab"
          aria-selected={isLocal}
          onClick={() => patch({ transcriptionEngine: "local" })}
        >
          <span>{preview06?"Local":"Local en tu PC"}</span>
        </button>
      </div>;
  if(preview06)return <div className="local-engine">{engineTabs}</div>;
  return (
    <div className="local-engine">
      {engineTabs}
      <div className="engine-summary-line">
        {!isLocal ? null : (
          <>
            <span className="local-hint">
              {status?.loaded && status.loaded === selected
                ? `Activo en ${status.device}. Libera RAM al quedar en reposo.`
                : isTinyAsr
                  ? "Privado y sin internet. Corre directo en CPU (~80 MB RAM), sin placa de video."
                  : "Privado y sin internet. Usa Vulkan si hay placa de video."}
            </span>
            {!status?.loaded && loading && ready ? (
              <span className="swift-status"><LoaderCircle size={12} className="update-spinner" />Cargando…</span>
            ) : (
              <span className="swift-status" data-tone={ready ? "ok" : "warn"}>
                {status?.loaded === selected ? "En memoria" : ready ? "Instalado" : "Sin modelo"}
              </span>
            )}
          </>
        )}
      </div>

      {isLocal && (
        <>
          {gpuFailures.length > 0 && (
            <div className="gpu-health-bar" role="status">
              <AlertTriangle size={16} className="gpu-health-icon" />
              <span className="gpu-health-copy">
                <strong>GPU omitida por fallo previo ({gpuFailures[gpuFailures.length - 1].device})</strong>
                <small>{gpuFailures[gpuFailures.length - 1].reason || "Whispera cambió a CPU automáticamente para evitar cierres."}</small>
              </span>
              <button type="button" className="local-model-action" data-variant="subtle" disabled={resettingGpu} onClick={() => void resetGpuHealth()}>
                <RotateCcw size={14} /><span>Restablecer GPU</span>
              </button>
            </div>
          )}
          {status?.error && <p className="local-model-error">{status.error}</p>}

          <div className="eng-head">
            <h3>Modelos</h3>
            <div className="eng-head-actions">
              <button type="button" className="local-model-action" data-variant="subtle" disabled={busy || importing || !native} onClick={() => void importGguf()}>
                {importing ? <LoaderCircle size={14} className="update-spinner" /> : <Plus size={14} />}
                <span>Importar .gguf</span>
              </button>
              <button type="button" className="local-model-action" data-variant="subtle" disabled={scanningHf || !native} onClick={() => void scanHf()}>
                {scanningHf ? <LoaderCircle size={14} className="update-spinner" /> : <Search size={14} />}
                <span>Buscar en caché Hugging Face</span>
              </button>
            </div>
          </div>
          <div className="swift-group local-model-list">
            {(status?.models ?? []).map(model => {
              const current = status?.install.model === model.id ? status.install : undefined;
              const downloading = current && (current.phase === "downloading" || current.phase === "verifying");
              const percent = current && current.total ? Math.floor(current.downloaded / current.total * 100) : 0;
              const chosen = model.installed && selected === model.id;
              return (
                <div className="local-model" key={model.id} data-selected={chosen} data-installed={model.installed} data-downloading={Boolean(downloading)}>
                  <button
                    className="local-model-pick"
                    disabled={!model.installed}
                    aria-pressed={selected === model.id}
                    onClick={() => patch({ localModel: model.id })}
                  >
                    <span className="local-model-radio" aria-hidden="true">{chosen && <Check size={11} strokeWidth={3} />}</span>
                    <span className="local-model-copy">
                      <strong className="local-model-title">
                        <span>{model.name}</span>
                        {model.supportsVocabulary && <span className="local-model-tag">Vocabulario</span>}
                        {model.supportsStreaming && <span className="local-model-tag">Streaming</span>}
                        {model.source === "import" && <span className="local-model-tag">Propio</span>}
                        {model.source === "huggingface" && <span className="local-model-tag">Hugging Face</span>}
                      </strong>
                      <small>{model.description}</small>
                    </span>
                  </button>
                  <span className="local-model-size">{downloading ? (current.phase === "verifying" ? "Verificando" : `${percent} %`) : size(model.bytes)}</span>
                  {downloading ? (
                    <button className="local-model-action" data-variant="subtle" onClick={() => void invoke("local_model_cancel")} aria-label={`Cancelar descarga de ${model.name}`}>
                      <X size={14} /><span>Cancelar</span>
                    </button>
                  ) : model.installed ? (
                    <button className="local-model-action" data-variant="icon" disabled={busy} onClick={() => remove(model.id)} aria-label={`Borrar ${model.name}`} title="Borrar modelo">
                      <Trash2 size={15} />
                    </button>
                  ) : (
                    <button className="local-model-action" disabled={busy || !native} onClick={() => install(model.id)}>
                      <Download size={14} /><span>Instalar</span>
                    </button>
                  )}
                  {downloading && <progress max={100} value={current.phase === "verifying" ? 100 : percent} aria-label={`Descarga de ${model.name}`} />}
                  {current?.phase === "error" && <p className="local-model-error">{current.error}</p>}
                </div>
              );
            })}
            {!status?.models.length && <p className="local-model-empty">{native ? "Cargando modelos…" : "Los modelos aparecen en la aplicación de escritorio."}</p>}
          </div>

          {hfResults !== null && (
            <div className="local-hf-panel">
              <div className="eng-head">
                <h3>Encontrados en Hugging Face ({hfResults.length})</h3>
                <button type="button" className="local-model-action" data-variant="icon" onClick={() => setHfResults(null)} aria-label="Cerrar resultados de Hugging Face">
                  <X size={15} />
                </button>
              </div>
              {hfResults.length === 0 ? (
                <p className="local-hint local-hf-empty">No se encontraron modelos ASR GGUF compatibles en tu caché local de Hugging Face.</p>
              ) : (
                <div className="swift-group local-model-list">
                  {hfResults.map(item => (
                    <div className="local-model" key={item.path} data-installed="true">
                      <div className="local-model-pick">
                        <span className="local-model-copy">
                          <strong className="local-model-title"><span>{item.name}</span></strong>
                          <small>{item.repository}@{item.revision} · {item.architecture}</small>
                        </span>
                      </div>
                      <span className="local-model-size">{size(item.bytes)}</span>
                      <button
                        type="button"
                        className="local-model-action"
                        data-variant={item.alreadyImported ? "subtle" : undefined}
                        disabled={importing || item.alreadyImported}
                        onClick={() => void linkHf(item)}
                      >
                        {item.alreadyImported ? <><Check size={14} /><span>Agregado</span></> : <span>Usar</span>}
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </div>
          )}

          <div className="local-dir-row">
            <HardDrive size={16} className="local-dir-icon" />
            <span className="local-dir-copy">
              <strong>Carpeta de modelos</strong>
              <small title={status?.modelsDir || settings.modelsDir || ""}>
                {settings.modelsDir || status?.modelsDir || "Perfil predeterminado"}
              </small>
            </span>
            <div className="local-dir-actions">
              {settings.modelsDir && (
                <button type="button" className="local-model-action" data-variant="icon" disabled={busy || importing} onClick={() => patch({ modelsDir: "" })} aria-label="Volver a la carpeta predeterminada" title="Volver a la carpeta predeterminada">
                  <RotateCcw size={15} />
                </button>
              )}
              <button type="button" className="local-model-action" data-variant="subtle" disabled={!native || busy || importing} onClick={() => void pickModelsDir()}>
                <FolderOpen size={14} /><span>Cambiar</span>
              </button>
            </div>
          </div>
        </>
      )}
    </div>
  );
}
