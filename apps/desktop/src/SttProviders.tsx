import { useEffect, useMemo, useRef, useState } from "react";
import { Check, ChevronDown, ChevronRight, Eye, EyeOff, LoaderCircle, Plus, Plug, Trash2 } from "lucide-react";
import * as api from "./client";
import type { Settings, SttAuthMode, SttProfile, SttProviderKind, SttTestResult } from "./client";
import GroqKeyGuide from "./GroqKeyGuide";
import WhisperaSelect from "./WhisperaSelect";
import { credentialStore } from "./platform";
import "./stt-providers.css";

const GROQ_ID = "groq";

const GROQ_MODELS = [
  { value: "whisper-large-v3-turbo", label: "Whisper Large v3 Turbo" },
  { value: "whisper-large-v3", label: "Whisper Large v3" },
] as const;

const PROVIDER_KINDS: { value: SttProviderKind; label: string }[] = [
  { value: "openai_compat", label: "OpenAI-compatible (/audio/transcriptions)" },
  { value: "deepgram", label: "Deepgram (/listen)" },
  { value: "elevenlabs", label: "ElevenLabs (/speech-to-text)" },
];

const AUTH_MODES: { value: SttAuthMode; label: string }[] = [
  { value: "bearer", label: "Bearer token" },
  { value: "token", label: "Token (Deepgram)" },
  { value: "xi_api_key", label: "xi-api-key (ElevenLabs)" },
  { value: "header", label: "Cabecera personalizada" },
  { value: "none", label: "Sin autenticación" },
];

const RESPONSE_FORMATS = [
  { value: "auto", label: "Automático" },
  { value: "verbose_json", label: "verbose_json (con tiempos)" },
  { value: "json", label: "json (GPT-4o / simple)" },
  { value: "text", label: "text (texto plano)" },
] as const;

type PresetKey = "openai" | "deepgram" | "elevenlabs" | "local_http" | "custom";

const PRESETS: { key: PresetKey; label: string; build: (id: string) => SttProfile }[] = [
  {
    key: "openai",
    label: "OpenAI",
    build: (id) => ({
      id,
      name: "OpenAI",
      kind: "openai_compat",
      baseUrl: "https://api.openai.com/v1",
      model: "gpt-4o-transcribe",
      authMode: "bearer",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "deepgram",
    label: "Deepgram",
    build: (id) => ({
      id,
      name: "Deepgram Nova-3",
      kind: "deepgram",
      baseUrl: "https://api.deepgram.com/v1",
      model: "nova-3",
      authMode: "token",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "elevenlabs",
    label: "ElevenLabs",
    build: (id) => ({
      id,
      name: "ElevenLabs Scribe",
      kind: "elevenlabs",
      baseUrl: "https://api.elevenlabs.io/v1",
      model: "scribe_v2",
      authMode: "xi_api_key",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "local_http",
    label: "Servidor local",
    build: (id) => ({
      id,
      name: "Servidor local HTTP",
      kind: "openai_compat",
      baseUrl: "http://127.0.0.1:8000/v1",
      model: "whisper-1",
      authMode: "none",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
  {
    key: "custom",
    label: "Personalizado",
    build: (id) => ({
      id,
      name: "Endpoint propio",
      kind: "openai_compat",
      baseUrl: "https://api.example.com/v1",
      model: "whisper-1",
      authMode: "bearer",
      authHeader: "",
      extraHeaders: {},
      responseFormat: "auto",
      timeoutSecs: 120,
    }),
  },
];

const MAX_PROFILES = 32;

/** Default endpoint of each protocol, used when switching protocol on a profile
 * that still points at another protocol's default endpoint. */
const KIND_DEFAULTS: Record<SttProviderKind, { baseUrl: string; model: string }> = {
  openai_compat: { baseUrl: "https://api.openai.com/v1", model: "gpt-4o-transcribe" },
  deepgram: { baseUrl: "https://api.deepgram.com/v1", model: "nova-3" },
  elevenlabs: { baseUrl: "https://api.elevenlabs.io/v1", model: "scribe_v2" },
};

type TextField = "name" | "baseUrl" | "model" | "authHeader" | "timeoutSecs";

/** Same limits the backend enforces in `SttProfile::validate`, checked before
 * committing so a half-typed value never reaches `save_settings` and blocks
 * every other pending setting. Returns the normalized value or an error. */
export function normalizeProfileField(field: TextField, raw: string): { value: string | number } | { error: string } {
  const text = raw.trim();
  switch (field) {
    case "name":
      if (!text || [...text].length > 80) return { error: "El nombre debe tener entre 1 y 80 caracteres" };
      return { value: text };
    case "model":
      // eslint-disable-next-line no-control-regex
      if (!text || text.length > 160 || /[\u0000-\u001f\u007f]/.test(text)) return { error: "Indicá un modelo válido" };
      return { value: text };
    case "authHeader":
      if (!/^[A-Za-z0-9!#$%&'*+.^_`|~-]{1,100}$/.test(text)) return { error: "Nombre de cabecera inválido" };
      return { value: text };
    case "timeoutSecs": {
      const n = Number(text.replace(",", "."));
      if (!text || !Number.isFinite(n)) return { error: "Indicá un número de segundos" };
      return { value: Math.min(300, Math.max(10, Math.round(n))) };
    }
    case "baseUrl": {
      let url: URL;
      try {
        url = new URL(text);
      } catch {
        return { error: "URL inválida" };
      }
      if (url.protocol !== "https:" && url.protocol !== "http:") return { error: "La URL debe empezar con https://" };
      if (url.search || url.hash) return { error: "La URL base no puede llevar ? ni #" };
      if (url.username || url.password) return { error: "La URL no puede incluir usuario ni contraseña" };
      if (text.length > 500) return { error: "URL demasiado larga" };
      return { value: text.replace(/\/+$/, "") };
    }
  }
}

export function defaultGroqProfile(model?: string): SttProfile {
  return {
    id: GROQ_ID,
    name: "Groq",
    kind: "openai_compat",
    baseUrl: "https://api.groq.com/openai/v1",
    model: model?.trim() || "whisper-large-v3-turbo",
    authMode: "bearer",
    authHeader: "",
    extraHeaders: {},
    responseFormat: "auto",
    timeoutSecs: 120,
  };
}

export function resolveActiveSttProfile(settings: Settings): SttProfile {
  const activeId = (settings.activeSttProfile ?? "").trim() || GROQ_ID;
  const custom = (settings.sttProfiles ?? []).find((p) => p.id === activeId);
  return custom ?? defaultGroqProfile(settings.model);
}

function kindBadge(profile: SttProfile): string {
  if (profile.id === GROQ_ID) return "Groq";
  if (profile.kind === "deepgram") return "Deepgram";
  if (profile.kind === "elevenlabs") return "ElevenLabs";
  if (profile.baseUrl.startsWith("http://")) return "Local HTTP";
  return "OpenAI-compatible";
}

function hostFromUrl(raw: string): string {
  try {
    return new URL(raw).host;
  } catch {
    return raw;
  }
}

export function SttProviders({
  settings,
  patch,
  keyConfigured,
  onNotice,
  onRefresh,
  onReadyChange,
  compact = false,
}: {
  settings: Settings;
  patch: (value: Partial<Settings>) => void;
  keyConfigured: boolean;
  onNotice: (message: string) => void;
  onRefresh: () => Promise<unknown>;
  /** Live readiness of the active provider (key saved or keyless), so sibling
   * panels do not show the stale `keyConfigured` of the last snapshot. */
  onReadyChange?: (ready: boolean) => void;
  compact?: boolean;
}) {
  const [expanded, setExpanded] = useState(!compact);
  useEffect(() => {
    setExpanded(!compact);
  }, [compact]);

  const [keyMap, setKeyMap] = useState<Record<string, boolean>>({});
  const [statusesLoaded, setStatusesLoaded] = useState(false);
  const [keyDraft, setKeyDraft] = useState("");
  const [showKey, setShowKey] = useState(false);
  const [savingKey, setSavingKey] = useState(false);
  const [testing, setTesting] = useState(false);
  const [testResult, setTestResult] = useState<SttTestResult | null>(null);
  const [showAdvanced, setShowAdvanced] = useState(false);
  // Uncommitted text of the active profile's fields, committed on blur / Enter.
  const [edits, setEdits] = useState<Partial<Record<TextField, string>>>({});
  const [fieldErrors, setFieldErrors] = useState<Partial<Record<TextField, string>>>({});
  const statusRequest = useRef(0);

  const customProfiles = settings.sttProfiles ?? [];
  const activeId = (settings.activeSttProfile ?? "").trim() || GROQ_ID;
  const profiles = useMemo<SttProfile[]>(() => {
    const groqEntry = customProfiles.find((p) => p.id === GROQ_ID) ?? defaultGroqProfile(settings.model);
    const others = customProfiles.filter((p) => p.id !== GROQ_ID);
    return [groqEntry, ...others];
  }, [customProfiles, settings.model]);

  const active = profiles.find((p) => p.id === activeId) ?? profiles[0];
  const isGroq = active.id === GROQ_ID;

  const refreshStatuses = () => {
    if (!api.native) return;
    // Only the newest request may write: an older reply must not undo a key
    // that was saved or deleted while it was in flight.
    const request = ++statusRequest.current;
    void api
      .sttProfileStatuses()
      .then((list) => {
        if (request !== statusRequest.current) return;
        // Profiles not saved yet are absent from the backend: keep what we know.
        setKeyMap((prev) => {
          const next: Record<string, boolean> = { ...prev };
          for (const item of list) next[item.id] = item.hasKey;
          return next;
        });
        setStatusesLoaded(true);
      })
      .catch(() => {});
  };

  useEffect(() => {
    refreshStatuses();
  }, [customProfiles.length, keyConfigured]);

  useEffect(() => {
    setKeyDraft("");
    setShowKey(false);
    setTestResult(null);
    setEdits({});
    setFieldErrors({});
  }, [active.id]);

  const hasSavedKey = (id: string) => {
    if (id in keyMap) return keyMap[id];
    // Until the keyring statuses arrive, the snapshot's flag is the best guess
    // for the active profile; afterwards a missing id is a profile that has
    // not been saved yet, so it cannot have a key.
    return !statusesLoaded && id === active.id ? keyConfigured : false;
  };

  const activeHasKey = hasSavedKey(active.id);
  const activeReady = active.authMode === "none" || activeHasKey;

  useEffect(() => {
    onReadyChange?.(activeReady);
  }, [activeReady, onReadyChange]);

  const nextProfileId = (prefix: string) => {
    const existing = new Set(profiles.map((p) => p.id));
    if (!existing.has(prefix)) return prefix;
    for (let i = 2; i < 64; i += 1) {
      const candidate = `${prefix}-${i}`;
      if (!existing.has(candidate)) return candidate;
    }
    return `${prefix}-${Date.now()}`;
  };

  const addPreset = (key: PresetKey) => {
    const preset = PRESETS.find((p) => p.key === key);
    if (!preset) return;
    if (customProfiles.length >= MAX_PROFILES) {
      onNotice(`Podés tener hasta ${MAX_PROFILES} proveedores; eliminá alguno para agregar otro`);
      return;
    }
    const created = preset.build(nextProfileId(key));
    const nextList = [...customProfiles, created];
    patch({ sttProfiles: nextList, activeSttProfile: created.id });
    setExpanded(true);
  };

  const updateActiveProfile = (change: Partial<SttProfile>) => {
    if (isGroq) return;
    const nextList = customProfiles.map((p) => (p.id === active.id ? { ...p, ...change } : p));
    patch({ sttProfiles: nextList });
  };

  const fieldValue = (field: TextField) => edits[field] ?? String(active[field]);

  const editField = (field: TextField, value: string) => {
    setEdits((prev) => ({ ...prev, [field]: value }));
    setFieldErrors((prev) => (prev[field] ? { ...prev, [field]: undefined } : prev));
  };

  const commitField = (field: TextField) => {
    const raw = edits[field];
    if (raw === undefined) return;
    const result = normalizeProfileField(field, raw);
    if ("error" in result) {
      setFieldErrors((prev) => ({ ...prev, [field]: result.error }));
      return;
    }
    setEdits((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
    setFieldErrors((prev) => ({ ...prev, [field]: undefined }));
    if (result.value !== active[field]) updateActiveProfile({ [field]: result.value } as Partial<SttProfile>);
  };

  const revertField = (field: TextField) => {
    setEdits((prev) => {
      const next = { ...prev };
      delete next[field];
      return next;
    });
    setFieldErrors((prev) => ({ ...prev, [field]: undefined }));
  };

  const fieldProps = (field: TextField) => ({
    value: fieldValue(field),
    "aria-invalid": fieldErrors[field] ? true : undefined,
    "aria-describedby": fieldErrors[field] ? `stt-${field}-error` : undefined,
    onChange: (e: React.ChangeEvent<HTMLInputElement>) => editField(field, e.target.value),
    onBlur: () => commitField(field),
    onKeyDown: (e: React.KeyboardEvent<HTMLInputElement>) => {
      if (e.key === "Enter") {
        e.preventDefault();
        commitField(field);
      } else if (e.key === "Escape" && edits[field] !== undefined) {
        e.preventDefault();
        revertField(field);
      }
    },
  });

  const fieldError = (field: TextField) =>
    fieldErrors[field] ? (
      <span className="stt-field-error" id={`stt-${field}-error`} role="alert">
        {fieldErrors[field]}
      </span>
    ) : null;

  /** The active profile as currently typed, for the connection test. */
  const typedProfile = (): SttProfile => {
    const typed: SttProfile = { ...active };
    for (const field of Object.keys(edits) as TextField[]) {
      const result = normalizeProfileField(field, edits[field] ?? "");
      if ("value" in result) (typed as unknown as Record<string, unknown>)[field] = result.value;
    }
    return typed;
  };

  const removeProfile = async (id: string) => {
    if (id === GROQ_ID) return;
    const nextList = customProfiles.filter((p) => p.id !== id);
    const nextActive = activeId === id ? GROQ_ID : activeId;
    patch({ sttProfiles: nextList, activeSttProfile: nextActive });
    setKeyMap((prev) => {
      const next = { ...prev };
      delete next[id];
      return next;
    });
    if (api.native) {
      try {
        await api.deleteSttProfileKey(id);
        refreshStatuses();
      } catch {
        /* Profile was removed; missing keyring entry is harmless. */
      }
    }
  };

  const saveKeyForActive = async (automatic = false) => {
    const trimmed = keyDraft.trim();
    if (!trimmed || !api.native || savingKey) return;
    // Capture the target now: the user may pick another profile while it saves.
    const targetId = active.id;
    setSavingKey(true);
    try {
      if (targetId === GROQ_ID) {
        await api.saveKey(trimmed);
      } else {
        await api.saveSttProfileKey(targetId, trimmed);
      }
      setKeyDraft((draft) => (draft.trim() === trimmed ? "" : draft));
      setKeyMap((prev) => ({ ...prev, [targetId]: true }));
      await onRefresh();
      onNotice(
        automatic
          ? `Clave guardada automáticamente en ${credentialStore}`
          : `Clave guardada en ${credentialStore}`
      );
    } catch (e) {
      onNotice(String(e));
    } finally {
      setSavingKey(false);
    }
  };

  const removeKeyForActive = async () => {
    if (!api.native || savingKey) return;
    const targetId = active.id;
    setSavingKey(true);
    try {
      await api.deleteSttProfileKey(targetId);
      setKeyMap((prev) => ({ ...prev, [targetId]: false }));
      await onRefresh();
      onNotice("Clave eliminada del almacén seguro");
    } catch (e) {
      onNotice(String(e));
    } finally {
      setSavingKey(false);
    }
  };

  const runTest = async () => {
    if (!api.native || testing) return;
    setTesting(true);
    setTestResult(null);
    try {
      const result = await api.testSttProfile(typedProfile(), keyDraft);
      setTestResult(result);
    } catch (e) {
      setTestResult({ ok: false, status: 0, latencyMs: 0, message: String(e) });
    } finally {
      setTesting(false);
    }
  };

  if (compact && !expanded) {
    return (
      <div className="stt-section">
        <h3>Respaldo remoto y endpoints</h3>
        <div className="swift-group">
          <div className="stt-compact-toggle">
            <span>
              Proveedor de respaldo: <strong>{active.name}</strong> ({active.model})
            </span>
            <button
              type="button"
              className="local-model-action"
              data-variant="subtle"
              onClick={() => setExpanded(true)}
            >
              Configurar
            </button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="stt-section">
      <div className="stt-head">
        <h3>{compact ? "Respaldo remoto y endpoints" : "Proveedores y endpoints"}</h3>
        <div className="stt-presets" role="group" aria-label="Agregar proveedor">
          {PRESETS.map((preset) => (
            <button
              key={preset.key}
              type="button"
              className="stt-preset-btn"
              onClick={() => addPreset(preset.key)}
            >
              <Plus size={12} />
              {preset.label}
            </button>
          ))}
        </div>
      </div>

      <div className="swift-group" role="radiogroup" aria-label="Proveedor de transcripción activo">
        {profiles.map((profile) => {
          const selected = profile.id === active.id;
          const keyless = profile.authMode === "none";
          const ready = keyless || hasSavedKey(profile.id);
          return (
            <div className="stt-row" key={profile.id} data-selected={selected}>
              <button
                type="button"
                className="stt-row-pick"
                role="radio"
                aria-checked={selected}
                onClick={() => patch({ activeSttProfile: profile.id })}
              >
                <span className="stt-row-radio">{selected && <Check size={12} />}</span>
                <span className="stt-row-copy">
                  <span className="stt-row-title">
                    <span>{profile.name}</span>
                    <span className="local-model-tag">{kindBadge(profile)}</span>
                  </span>
                  <small>
                    {profile.model} · {hostFromUrl(profile.baseUrl)}
                  </small>
                </span>
              </button>
              <span className="swift-status" data-tone={ready ? "ok" : "warn"}>
                <i />
                {keyless ? "Sin clave" : ready ? "Conectado" : "Falta clave"}
              </span>
              {profile.id !== GROQ_ID ? (
                <button
                  type="button"
                  className="stt-row-remove"
                  aria-label={`Eliminar proveedor ${profile.name}`}
                  onClick={() => void removeProfile(profile.id)}
                >
                  <Trash2 size={14} />
                </button>
              ) : (
                <span aria-hidden="true" />
              )}
            </div>
          );
        })}
      </div>

      <div className="swift-group">
        {isGroq ? (
          <>
            <div className="form-row">
              <label htmlFor="model">Modelo</label>
              <WhisperaSelect
                id="model"
                label="Modelo"
                value={settings.model}
                onChange={(model) => patch({ model })}
                options={GROQ_MODELS}
              />
            </div>
            <div className="swift-row">
              <label htmlFor="key">
                Clave API de Groq
                <span>{activeHasKey ? `Almacenada en ${credentialStore}` : credentialStore}</span>
              </label>
              <div className="swift-key-controls">
                <input
                  id="key"
                  aria-label="Clave API de Groq"
                  type={showKey ? "text" : "password"}
                  autoComplete="off"
                  value={keyDraft}
                  placeholder={activeHasKey ? "••••••••••••••••" : "gsk_…"}
                  onChange={(e) => setKeyDraft(e.target.value)}
                  onBlur={() => {
                    if (keyDraft.trim() && api.native) void saveKeyForActive(true);
                  }}
                />
                <button
                  type="button"
                  aria-label={showKey ? "Ocultar clave" : "Mostrar clave"}
                  title={showKey ? "Ocultar clave" : "Mostrar clave"}
                  onClick={() => setShowKey((v) => !v)}
                >
                  {showKey ? <EyeOff size={15} /> : <Eye size={15} />}
                </button>
                {keyDraft.trim() && (
                  <button
                    type="button"
                    className="swift-primary"
                    disabled={savingKey || !api.native}
                    onClick={() => void saveKeyForActive()}
                  >
                    Guardar
                  </button>
                )}
              </div>
            </div>
            {!compact && (
              <div className="swift-guide-wrap">
                <GroqKeyGuide />
              </div>
            )}
          </>
        ) : (
          <>
            <div className="form-row">
              <label htmlFor="stt-name">
                Nombre
                {fieldError("name")}
              </label>
              <input
                id="stt-name"
                className="stt-field-input"
                type="text"
                maxLength={80}
                {...fieldProps("name")}
              />
            </div>
            <div className="form-row">
              <label htmlFor="stt-kind">Protocolo</label>
              <WhisperaSelect
                id="stt-kind"
                label="Protocolo"
                value={active.kind}
                onChange={(kind) => {
                  const defaultAuth: SttAuthMode =
                    kind === "deepgram"
                      ? "token"
                      : kind === "elevenlabs"
                        ? "xi_api_key"
                        : active.authMode === "token" || active.authMode === "xi_api_key"
                          ? "bearer"
                          : active.authMode;
                  const change: Partial<SttProfile> = { kind, authMode: defaultAuth };
                  // Still on the previous protocol's default endpoint: move to the new one's.
                  const previous = KIND_DEFAULTS[active.kind];
                  if (kind !== active.kind && active.baseUrl.replace(/\/+$/, "") === previous.baseUrl) {
                    change.baseUrl = KIND_DEFAULTS[kind].baseUrl;
                    if (active.model === previous.model) change.model = KIND_DEFAULTS[kind].model;
                    revertField("baseUrl");
                    if (change.model) revertField("model");
                  }
                  updateActiveProfile(change);
                }}
                options={PROVIDER_KINDS}
              />
            </div>
            <div className="form-row">
              <label htmlFor="stt-url">
                URL base
                <span>HTTPS en internet; HTTP permitido en localhost o red local</span>
                {fieldError("baseUrl")}
              </label>
              <input
                id="stt-url"
                className="stt-field-input"
                type="url"
                spellCheck={false}
                placeholder="https://api.openai.com/v1"
                {...fieldProps("baseUrl")}
              />
            </div>
            <div className="form-row">
              <label htmlFor="stt-model">
                Modelo
                {fieldError("model")}
              </label>
              <input
                id="stt-model"
                className="stt-field-input"
                type="text"
                spellCheck={false}
                placeholder="gpt-4o-transcribe"
                {...fieldProps("model")}
              />
            </div>
            <div className="form-row">
              <label htmlFor="stt-auth">Autenticación</label>
              <WhisperaSelect
                id="stt-auth"
                label="Autenticación"
                value={active.authMode}
                onChange={(authMode) =>
                  // A custom header with no name would fail validation and block autosave.
                  updateActiveProfile(
                    authMode === "header" && !active.authHeader.trim()
                      ? { authMode, authHeader: "api-key" }
                      : { authMode }
                  )
                }
                options={AUTH_MODES}
              />
            </div>
            {active.authMode === "header" && (
              <div className="form-row">
                <label htmlFor="stt-auth-header">
                  Cabecera de clave
                  {fieldError("authHeader")}
                </label>
                <input
                  id="stt-auth-header"
                  className="stt-field-input"
                  type="text"
                  spellCheck={false}
                  placeholder="api-key"
                  {...fieldProps("authHeader")}
                />
              </div>
            )}
            {active.authMode !== "none" && (
              <div className="swift-row">
                <label htmlFor="stt-api-key">
                  Clave API
                  <span>{activeHasKey ? `Almacenada en ${credentialStore}` : credentialStore}</span>
                </label>
                <div className="swift-key-controls">
                  <input
                    id="stt-api-key"
                    aria-label={`Clave API de ${active.name}`}
                    type={showKey ? "text" : "password"}
                    autoComplete="off"
                    value={keyDraft}
                    placeholder={activeHasKey ? "••••••••••••••••" : "Pegá tu clave…"}
                    onChange={(e) => setKeyDraft(e.target.value)}
                  />
                  <button
                    type="button"
                    aria-label={showKey ? "Ocultar clave" : "Mostrar clave"}
                    onClick={() => setShowKey((v) => !v)}
                  >
                    {showKey ? <EyeOff size={15} /> : <Eye size={15} />}
                  </button>
                  {keyDraft.trim() ? (
                    <button
                      type="button"
                      className="swift-primary"
                      disabled={savingKey || !api.native}
                      onClick={() => void saveKeyForActive()}
                    >
                      Guardar
                    </button>
                  ) : activeHasKey ? (
                    <button
                      type="button"
                      disabled={savingKey || !api.native}
                      onClick={() => void removeKeyForActive()}
                      aria-label="Borrar clave guardada"
                      title="Borrar clave guardada"
                    >
                      <Trash2 size={14} />
                    </button>
                  ) : null}
                </div>
              </div>
            )}
            <div className="stt-advanced-wrap">
              <button
                type="button"
                className="stt-advanced-toggle"
                aria-expanded={showAdvanced}
                onClick={() => setShowAdvanced((v) => !v)}
              >
                {showAdvanced ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                Opciones avanzadas
              </button>
              {showAdvanced && (
                <div className="stt-advanced-body">
                  {active.kind === "openai_compat" && (
                    <div className="form-row">
                      <label htmlFor="stt-response-format">Formato de respuesta</label>
                      <WhisperaSelect
                        id="stt-response-format"
                        label="Formato de respuesta"
                        value={active.responseFormat}
                        onChange={(responseFormat) => updateActiveProfile({ responseFormat })}
                        options={RESPONSE_FORMATS}
                      />
                    </div>
                  )}
                  <div className="form-row">
                    <label htmlFor="stt-timeout">
                      Tiempo máximo (seg.)
                      <span>Entre 10 y 300 segundos</span>
                      {fieldError("timeoutSecs")}
                    </label>
                    <input
                      id="stt-timeout"
                      className="stt-field-input-sm"
                      type="number"
                      inputMode="numeric"
                      min={10}
                      max={300}
                      {...fieldProps("timeoutSecs")}
                    />
                  </div>
                </div>
              )}
            </div>
          </>
        )}

        <div className="stt-test-bar">
          <div className="stt-test-actions">
            <button
              type="button"
              className="local-model-action"
              data-variant="subtle"
              disabled={!api.native || testing}
              onClick={() => void runTest()}
            >
              {testing ? <LoaderCircle size={14} className="update-spinner" /> : <Plug size={14} />}
              Probar conexión
            </button>
            {compact && (
              <button
                type="button"
                className="local-model-action"
                data-variant="ghost"
                onClick={() => setExpanded(false)}
              >
                Ocultar
              </button>
            )}
          </div>
          {testResult && (
            <span className="stt-test-result" role="status" data-ok={testResult.ok}>
              {testResult.message}
            </span>
          )}
        </div>
      </div>
    </div>
  );
}
