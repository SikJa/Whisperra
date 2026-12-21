import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Plus, Trash2 } from "lucide-react";
import { native } from "./client";
import { credentialStore } from "./platform";

type KeySlot = {
  slot: number;
  /** Only the last four characters, never the key. */
  hint: string;
  restingUntil: number | null;
  reason: "rateLimited" | "rejected" | null;
};

const MAX_KEYS = 8;
const time = new Intl.DateTimeFormat("es-AR", { hour: "2-digit", minute: "2-digit" });

function state(slot: KeySlot, now: number) {
  if (!slot.restingUntil || slot.restingUntil <= now) return { tone: "ok", label: "Lista" };
  if (slot.reason === "rejected") return { tone: "warn", label: "Rechazada por el proveedor" };
  return { tone: "warn", label: `En límite hasta las ${time.format(slot.restingUntil)}` };
}

/**
 * Extra API keys for one provider profile. When a key hits its rate limit or
 * quota (HTTP 429), Whispera retries the same audio with the next key and
 * keeps the limited one aside until the provider says it frees up.
 */
export default function KeyRotation({ profileId, providerName, onChanged }: {
  profileId: string;
  providerName: string;
  onChanged?: () => void;
}) {
  const [slots, setSlots] = useState<KeySlot[]>([]);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [now, setNow] = useState(() => Date.now());

  const load = useCallback(async () => {
    if (!native) return;
    try {
      setSlots(await invoke<KeySlot[]>("stt_key_slots", { profileId }));
    } catch (e) {
      setError(String(e));
    }
  }, [profileId]);

  useEffect(() => {
    setSlots([]);
    setDraft("");
    setError("");
    void load();
    // Rest periods end on their own: refresh what is shown now and then.
    const timer = setInterval(() => {
      setNow(Date.now());
      if (!document.hidden) void load();
    }, 30_000);
    return () => clearInterval(timer);
  }, [load]);

  const add = async () => {
    const key = draft.trim();
    if (!key || busy) return;
    setBusy(true);
    setError("");
    try {
      await invoke<number>("add_stt_key", { profileId, key });
      setDraft("");
      await load();
      onChanged?.();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const remove = async (slot: number) => {
    if (busy) return;
    setBusy(true);
    setError("");
    try {
      await invoke("remove_stt_key", { profileId, slot });
      await load();
      onChanged?.();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!native || slots.length === 0) return null;
  return (
    <div className="swift-row key-rotation" role="group" aria-labelledby={`keys-${profileId}`}>
      <div className="key-rotation-head">
        <strong id={`keys-${profileId}`}>Claves de {providerName}</strong>
        <span>
          Si una llega a su límite, Whispera sigue sola con la siguiente. Se guardan en {credentialStore}.
        </span>
      </div>
      <ul className="key-rotation-list">
        {slots.map((slot, index) => {
          const status = state(slot, now);
          return (
            <li key={slot.slot}>
              <span className="key-rotation-name">Clave {index + 1}</span>
              <code>{slot.hint}</code>
              <span className="swift-status" data-tone={status.tone}>{status.label}</span>
              <button
                type="button"
                disabled={busy}
                onClick={() => void remove(slot.slot)}
                aria-label={`Quitar la clave ${index + 1} (${slot.hint})`}
                title="Quitar clave"
              >
                <Trash2 size={14} />
              </button>
            </li>
          );
        })}
      </ul>
      {slots.length < MAX_KEYS && (
        <form
          className="swift-key-controls"
          onSubmit={(event) => {
            event.preventDefault();
            void add();
          }}
        >
          <input
            type="password"
            autoComplete="off"
            aria-label={`Otra clave de ${providerName}`}
            placeholder="Pegá otra clave para rotar…"
            value={draft}
            onChange={(event) => setDraft(event.target.value)}
          />
          <button type="submit" className="swift-primary" disabled={busy || !draft.trim()}>
            <Plus size={14} aria-hidden="true" /> Agregar
          </button>
        </form>
      )}
      {error && <p className="key-rotation-error" role="alert">{error}</p>}
    </div>
  );
}
