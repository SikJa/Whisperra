import { useEffect, useRef } from 'react';
import { AlertCircle, X } from 'lucide-react';

/** A notice that nobody touches closes itself after this long (hovering keeps it open). */
const AUTO_DISMISS_MS = 12_000;

type Props = {
  message: string;
  /** Clicking the message opens the take's details. */
  onDetails: () => void;
  onDismiss: () => void;
};

/**
 * Error notice of the floating recorder. It closes with its X, a right click, Esc
 * (when the window has focus), the dictation shortcut (handled in Rust) or by itself.
 */
export default function RecorderNotice({ message, onDetails, onDismiss }: Props) {
  const hovered = useRef(false);
  const dismiss = useRef(onDismiss);
  dismiss.current = onDismiss;

  useEffect(() => {
    let timer = 0;
    const arm = (ms: number) => {
      timer = window.setTimeout(() => {
        if (hovered.current) arm(4_000);
        else dismiss.current();
      }, ms);
    };
    arm(AUTO_DISMISS_MS);
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Escape') dismiss.current();
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('keydown', onKey);
    };
  }, [message]);

  return (
    <div className="float-error" role="alert" data-hit=""
      onMouseEnter={() => { hovered.current = true; }}
      onMouseLeave={() => { hovered.current = false; }}
      onContextMenu={event => { event.preventDefault(); dismiss.current(); }}>
      <button type="button" className="float-error-open" title={`${message}\nClic para ver el detalle`} onClick={onDetails}>
        <AlertCircle size={14} aria-hidden="true" /><span>{message}</span>
      </button>
      <button type="button" className="float-error-close" aria-label="Cerrar aviso" title="Cerrar aviso" onClick={() => dismiss.current()}>
        <X size={14} aria-hidden="true" />
      </button>
    </div>
  );
}
