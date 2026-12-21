import React,{Suspense} from 'react'
import {startHeartbeat} from './ui-heartbeat';
import { createRoot } from "react-dom/client";
const RecorderPreview = React.lazy(() => import("./RecorderPreview"));
const Recorder = React.lazy(() => import("./Recorder"));
const FloatingRecorder = React.lazy(() => import("./FloatingRecorder"));
const ScreenOverlay = React.lazy(() => import('./ScreenCaptureViews').then(m => ({ default: m.ScreenOverlay })));
const ScreenIndicator = React.lazy(() => import('./ScreenCaptureViews').then(m => ({ default: m.ScreenIndicator })));
const ScreenInk = React.lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenInk })));
const ScreenTools = React.lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenTools })));
const ScreenHud = React.lazy(() => import('./ScreenEditor').then(m => ({ default: m.ScreenHud })));
const DocksPreview = React.lazy(() => import('./DocksPreview'));
const WhatsNewPreview = React.lazy(() => import('./whats-new/WhatsNewPreview'));
const VideoTrim = React.lazy(() => import('./VideoTrim'));
const ScreenFrozen = React.lazy(() => import('./ScreenFrozen'));
const SoundLab = React.lazy(() => import("./SoundLab"));
import * as api from "./client";
import "./style.css";
import "./desktop.css";
const SettingsRoot=React.lazy(()=>import('./SettingsRoot'))
const view=new URLSearchParams(location.search).get("view");
if(!view||['settings','import','updates'].includes(view))document.documentElement.dataset.settingsShell='true';
if (view?.startsWith('screen-')) document.documentElement.dataset.screenSelect = 'true';
if (view === "record") document.documentElement.dataset.floating = "true";
if(api.native&&view!=='screen-freeze'){ const stopHeartbeat=startHeartbeat(); import.meta.hot?.dispose(stopHeartbeat); }
createRoot(document.getElementById("root")!).render(
  <Suspense fallback={null}>
    {view === 'whats-new-preview' ? <WhatsNewPreview/> : view === 'docks-preview' ? <DocksPreview/> : view === 'video-trim' ? <VideoTrim/> : view === 'screen-freeze' ? <ScreenFrozen/> : view === 'screen-select' ? <ScreenOverlay /> : view === 'screen-ink' ? <ScreenInk/> : view === 'screen-hud' ? <ScreenHud/> : view === 'screen-tools' ? <ScreenTools/> : view === 'screen-indicator' ? <ScreenIndicator /> : view === "sounds" ? <SoundLab /> : view === "recorder" ? <RecorderPreview /> : view === "record" ? <FloatingRecorder /> : view === "details" ? <Recorder /> : <SettingsRoot initialRoute={view==='import'?'file-import':view==='updates'?'updates':'home'}/>}
  </Suspense>
);

import './plum-theme.css';
import './swift-settings.css';
