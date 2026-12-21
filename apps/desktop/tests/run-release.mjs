import {createServer} from 'vite';
import {spawn} from 'node:child_process';
import {mkdirSync,realpathSync} from 'node:fs';

mkdirSync('../../.local', {recursive:true});
const server = await createServer({server:{host:'127.0.0.1',port:0,strictPort:false,fs:{allow:[process.cwd(),realpathSync('node_modules')]}}});
await server.listen();
const base = `http://127.0.0.1:${server.httpServer.address().port}`;
const suites = ['screen','capture-loading','selection-ready','selection-recovery','screen-frozen','adjustable-frame','editor','editor-races','capture-events','editor-paint','line-toolbar','capture-controls','history','hotkeys','hotkey-accessibility','setup','updates','settings-layout','sounds','autosave','application','file-import','file-convert','recorders','replay','native-library','library-settings','library-loading','library-media'];
suites.push('dictionary');
suites.push('macos-ui');
suites.push('capture-startup');
suites.push('window-lifecycle');
suites.push('performance');
suites.push('copy-export');
suites.push('realistic-folder');
suites.push('copy-early');
suites.push('app-themes','settings-controls');
suites.push('palette-stability');
suites.push('capture-docks');
suites.push('capture-fullscreen');
suites.push('video-recovery');
suites.push('video-processing');
suites.push('whats-new');
suites.push('idle-heartbeat','ink-performance','ink-layer','capture-entry');
suites.push('local-engine','stt-providers','ram-cleanup-privacy');
suites.push('dictation-options');
const failures=[];
try {
  for (const name of suites) {
    const code=await new Promise((resolve,reject)=>{
      const child=spawn(process.execPath,[`verify-${name}.mjs`],{stdio:'inherit',windowsHide:true,env:{...process.env,WHISPERA_TEST_URL:base}});
      child.once('error',reject);
      const timer=setTimeout(()=>child.kill(),120000);
      child.once('exit',code=>{clearTimeout(timer);resolve(code);});
    });
    if(code!==0)failures.push(name);
  }
} finally { await server.close(); }
if(failures.length)throw Error(`Failed suites: ${failures.join(', ')}`);
console.log(`PASS: ${suites.length} silent headless suites. Native IPC is mocked.`);
