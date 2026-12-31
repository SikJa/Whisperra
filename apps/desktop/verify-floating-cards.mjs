import assert from 'node:assert/strict';
import {createServer} from 'vite';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';

const server = await createServer({server:{host:'127.0.0.1', port:0, strictPort:false}});
await server.listen();
const browser = await launchSilentBrowser();
try {
  for (const [placement, pattern, scale] of [
    ['left','wave',.6], ['top','stairs',1.25], ['bottom','wave',.85], ['right','stairs',1],
  ]) {
    const side = 520 * scale;
    const page = await browser.newPage({viewport:{width:side,height:side}});
    await page.addInitScript(installNativeMock,{windowLabel:'recorder'});
    await page.addInitScript(({placement,pattern,scale}) => {
      const original = window.__TAURI_INTERNALS__.invoke;
      window.phase = 'idle';
      window.regions = 0;
      window.__TAURI_INTERNALS__.invoke = async (command,args) => {
        if (command === 'recording_state') return {phase:window.phase,seconds:1,error:'',text:'',muted:false,progress:''};
        if (command === 'read_settings') return {...(await original('snapshot')).settings,
          dictationArtwork:'original',placement,pattern,recorderScale:scale};
        if (command === 'recorder_size') return;
        if (command === 'recorder_region') {
          window.rects = args.rects;
          window.regions++;
          return;
        }
        return original(command,args);
      };
    },{placement,pattern,scale});
    await page.goto('http://127.0.0.1:'+server.httpServer.address().port+'/recorder.html');
    await page.waitForFunction(() => window.rects && document.querySelectorAll('[data-slot="folder-card"]').length === 3);
    await page.evaluate(() => {window.phase='recording';window.emitNative('recording-changed');});
    await page.waitForSelector('.floating-recorder[data-phase="recording"]');
    const sample = duration => page.evaluate(async duration => {
      const start = performance.now();
      const raised = new Set();
      const back = document.querySelector('[data-hit="folder-back"]').getBoundingClientRect();
      let settled;
      do {
        await new Promise(requestAnimationFrame);
        const elapsed = performance.now()-start;
        if (elapsed > 1600) settled ??= window.regions;
        for (const r of window.rects) {
          if (r.x<0 || r.y<0 || r.x+r.width>innerWidth || r.y+r.height>innerHeight)
            throw Error('Outside recorder_size '+JSON.stringify(r));
        }
        const cards = document.querySelectorAll('[data-slot="folder-card"]');
        cards.forEach((card,i) => {
          const box = card.getBoundingClientRect();
          if (box.top < back.top-back.height*.4) raised.add(i);
          // Require even the rotated bounding box to fit, without Win32's extra 5px.
          for (const x of [box.left, box.right]) for (const y of [box.top, box.bottom]) {
            if (!window.rects.some(r=>x>=r.x && x<=r.x+r.width && y>=r.y && y<=r.y+r.height))
              throw Error('Clipped card '+(i+1)+' '+JSON.stringify({box,rects:window.rects}));
          }
        });
      } while (performance.now()-start < duration);
      return {raised:raised.size,updates:window.regions-settled};
    },duration);
    assert.deepEqual(await sample(4300),{raised:3,updates:0});
    await page.evaluate(() => {window.phase='processing';window.emitNative('recording-changed');});
    await page.waitForSelector('[data-phase="processing"]');
    assert.deepEqual(await sample(3000),{raised:3,updates:0});
    await page.evaluate(() => {window.phase='idle';window.emitNative('recording-changed');});
    await page.waitForSelector('[data-phase="idle"]');
    await page.waitForFunction(() => window.rects.every(r=>r.y>innerHeight*.3),null,{timeout:4000});
    console.log('PASS',placement,pattern,scale);
    await page.close();
  }
} finally {await browser.close();await server.close();}
