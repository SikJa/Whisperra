// Dedicated light entry for the floating dictation indicator: avoids loading
// Settings, Onboarding, ScreenEditor, VideoTrim and react-aria.
import { createRoot } from "react-dom/client";
import "@fontsource-variable/instrument-sans";
import FloatingRecorder from "./FloatingRecorder";
import { native } from "./client";
import { startHeartbeat } from "./ui-heartbeat";
import "./style.css";
import "./desktop.css";

document.documentElement.dataset.floating = "true";
if (native) {
  const stopHeartbeat = startHeartbeat();
  import.meta.hot?.dispose(stopHeartbeat);
}
createRoot(document.getElementById("root")!).render(<FloatingRecorder />);
