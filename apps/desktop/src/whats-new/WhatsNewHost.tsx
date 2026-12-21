import { lazy, Suspense, useEffect } from "react";
const SykaWhatsNew=lazy(()=>import("./SykaWhatsNew"));
import { closeWhatsNew, openWhatsNew, shouldShowWhatsNew, useWhatsNew } from "./whats-new-store";
import type { WhatsNewSection } from "./whats-new-pages";

/**
 * Abre «Novedades» una única vez (~0,9 s después de mostrarse Configuración)
 * cuando se instala o actualiza a una versión nueva. Al abrirse se marca vista
 * inmediatamente para no volver a salir; siempre se puede reabrir desde
 * Actualizaciones › Ver novedades.
 */
export function WhatsNewHost({ version, onOpenSettings }: { version: string; onOpenSettings: (section: WhatsNewSection) => void }) {
  const { open, session } = useWhatsNew();
  useEffect(() => {
    if (!shouldShowWhatsNew(version)) return;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const arm = () => {
      clearTimeout(timer);
      if (!document.hidden && shouldShowWhatsNew(version)) {
        timer = setTimeout(() => openWhatsNew(version), 900);
      }
    };
    arm();
    document.addEventListener("visibilitychange", arm);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", arm);
    };
  }, [version]);
  return open?<Suspense fallback={null}><SykaWhatsNew key={session} open={open} onClose={closeWhatsNew} onOpenSettings={onOpenSettings} /></Suspense>:null;
}
