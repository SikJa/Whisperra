import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./tray-menu.css";

type Keys = string[];
type State = {
  version: string; phase: string; videoBusy: boolean; update: string | null; theme: string; background: string;
  shortcuts: { recorder: Keys; video: Keys; capture: Keys; library: Keys };
};
const native = "__TAURI_INTERNALS__" in window;
const preview: State = {
  version: "0.2.35", phase: "idle", videoBusy: false, update: null, theme: "", background: "",
  shortcuts: { recorder: ["Ctrl", "Shift", "Espacio"], video: ["Alt", "X"], capture: ["Alt", "A"], library: ["Alt", "C"] },
};

function status(state: State) {
  if (state.phase === "recording") return { tone: "live", text: "Grabando" };
  if (state.phase === "paused") return { tone: "warn", text: "En pausa" };
  if (state.phase === "processing") return { tone: "busy", text: "Transcribiendo" };
  if (state.videoBusy) return { tone: "live", text: "Video en curso" };
  return { tone: "ready", text: "" };
}

const menu = document.querySelector<HTMLElement>("#root")!;
const buttons = Array.from(menu.querySelectorAll("button"));
const badge = menu.querySelector<HTMLElement>("[role=status]")!;
const shortcuts: Record<string, keyof State["shortcuts"]> = {
  recorder: "recorder", screen: "video", screenshot: "capture", library: "library"
};

function render(state: State) {
  const now = status(state);
  menu.querySelector("small")!.textContent = "v" + state.version;
  badge.dataset.tone = now.tone;
  badge.textContent = now.text;
  for (const button of buttons) {
    const key = button.dataset.item!;
    const hint = button.querySelector("aside")!;
    if (key === "updates") {
      button.querySelector("span")!.textContent = state.update ? "Actualizar Whisperra" : "Buscar actualizaciones";
      hint.textContent = state.update || "";
    } else if (shortcuts[key]) {
      const keys = state.shortcuts[shortcuts[key]];
      hint.title = keys.join(" + ");
      hint.replaceChildren(...keys.map(text => {
        const cap = document.createElement("kbd");
        cap.textContent = text;
        return cap;
      }));
    }
  }
}
function run(action: string) {
  if (native) void invoke("tray_menu_action", {action}).catch(console.error);
}
for (const button of buttons) button.onclick = () => run(button.dataset.item!);
menu.onkeydown = e => {
  if (e.key === "Escape") return run("close");
  const step = ["ArrowDown","ArrowRight"].includes(e.key) ? 1 : ["ArrowUp","ArrowLeft"].includes(e.key) ? -1 : 0;
  if (!step) return;
  e.preventDefault();
  const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
  buttons[index < 0 ? (step > 0 ? 0 : buttons.length-1) : (index+step+buttons.length)%buttons.length].focus();
};

let revision = 0;
async function refresh() {
  const current = ++revision;
  menu.focus({preventScroll:true});
  const state = await invoke<State>("tray_menu_state");
  if (current === revision) render(state);
}
if (native) {
  const observer = new ResizeObserver(() => {
    void invoke("tray_menu_fit", {height: menu.offsetHeight + 20}).catch(console.error);
  });
  observer.observe(menu);
  void listen("tray-menu-open", () => void refresh().catch(console.error))
    .then(() => invoke("tray_menu_ready")).catch(console.error);
  void refresh().catch(console.error);
} else {
  render(preview);
  menu.focus({preventScroll:true});
}
