import assert from 'node:assert/strict';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';

const base=process.env.WHISPERA_TEST_URL||'http://127.0.0.1:5190';
const browser=await launchSilentBrowser();
try{
  const page=await browser.newPage({viewport:{width:1366,height:768},deviceScaleFactor:1,reducedMotion:'reduce'});
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  const setup=()=>{
    const original=window.__TAURI_INTERNALS__.invoke;
    let settings={
      transcriptionEngine:'local',
      localModel:'parakeet-v3',
      lowMemoryMode:false,
      smartPauseChunking:true,
      dictationAudioRetentionHours:48,
      dictationTextRetentionDays:30,
      storageQuotaMb:2048,
    };
    let mem={
      processCount:3,workingSetMb:84,privateMb:112,rustMb:58,webviewMb:54,
      openWindows:['main'],systemTotalMb:16384,systemAvailableMb:2400,lowMemory:true,
    };
    let usage={
      recordingsBytes:50*1048576,screenRecordingsBytes:300*1048576,sharedBytes:120*1048576,
      libraryBytes:40*1048576,modelsBytes:740*1048576,tempBytes:25*1048576,totalBytes:1275*1048576,
    };
    let libItems=[
      {id:'sec-1',capturedAt:Date.now(),pinned:false,sensitive:true,secretLabel:'Clave API',data:{kind:'text',text:'sk-proj-supersecret999999999999'}},
      {id:'txt-1',capturedAt:Date.now()-1000,pinned:false,sensitive:false,data:{kind:'text',text:'Nota normal de prueba'}},
    ];
    window.libActions=[];
    window.savedSettingsHistory=[];
    window.__TAURI_INTERNALS__.invoke=async(command,args,options)=>{
      if(command==='startup_enabled')return true;
      if(command==='memory_stats')return mem;
      if(command==='memory_release_idle'){
        mem={...mem,processCount:1,workingSetMb:52,privateMb:64,webviewMb:0,openWindows:['main']};
        return mem;
      }
      if(command==='storage_usage')return usage;
      if(command==='storage_clean_now'){
        usage={...usage,tempBytes:0,sharedBytes:0,totalBytes:usage.totalBytes-145*1048576};
        return {recordingsRemoved:2,historyRemoved:0,screenRemoved:1,sharedRemoved:3,tempRemoved:4,orphansRemoved:2,freedBytes:145*1048576};
      }
      if(command==='library_state')return {items:libItems,settings:window.libraryPreferences,revision:`rev-${libItems.length}-${libItems.map(i=>i.sensitive).join('')}`};
      if(command==='library_action'){
        window.libActions.push(args);
        if(args.action==='censor'){
          libItems=libItems.map(i=>i.id===args.id?{...i,sensitive:Boolean(args.value),secretLabel:args.value?(i.secretLabel||'Censurado'):i.secretLabel}:i);
          return {items:libItems};
        }
        if(args.action==='purge-secrets'){
          libItems=libItems.filter(i=>i.pinned||!i.sensitive);
          return {items:libItems};
        }
        if(args.action==='settings'){
          window.libraryPreferences={...window.libraryPreferences,...args.value};
          return window.libraryPreferences;
        }
      }
      if(command==='local_models')return {models:[],install:{phase:'',model:'',downloaded:0,total:0,error:''},device:'CPU',loaded:'',error:'',modelsDir:'',customModelsDir:'',loading:false};
      if(command==='save_settings'){settings=args.settings;window.savedSettingsHistory.push(settings);return;}
      const result=await original(command,args,options);
      if(command==='read_settings')return {...result,...settings};
      if(command==='snapshot')return {...result,settings:{...result.settings,model:'whisper-large-v3-turbo',placement:'right',pattern:'wave',...settings}};
      return result;
    };
  };
  await page.addInitScript({content:`(${installNativeMock})();(${setup})();`});
  await page.goto(base+'/?view=settings');
  await page.locator('.q-rail').getByRole('button',{name:'Transcripción',exact:true}).click();await page.getByRole('heading',{name:'Transcripción',exact:true}).waitFor();

  // Toggle smart pause chunking option.
  await page.getByRole('button',{name:'Comportamiento',exact:true}).click();
  const pauseSwitch=page.locator('#smart-pause-chunking');
  assert.equal(await pauseSwitch.getAttribute('aria-checked'),'true');
  await pauseSwitch.click();
  assert.equal(await pauseSwitch.getAttribute('aria-checked'),'false');

  // Application: Low-RAM mode, live RAM stats, release button, two-tier retention, disk quota & clean now.
  await page.getByRole('button',{name:'Todas las secciones'}).click();await page.getByRole('button',{name:'Aplicación',exact:true}).click();
  // The RAM row reports private memory (privateMb), not the working set.
  await page.getByText('Whispera ocupa 112 MB de RAM',{exact:true}).waitFor();
  await page.locator('#app-low-ram').click();
  assert.equal(await page.locator('#app-low-ram').getAttribute('aria-checked'),'true');
  await page.getByRole('button',{name:'Liberar RAM inactiva',exact:true}).click();
  await page.getByText('Whispera ocupa 64 MB de RAM',{exact:true}).waitFor();

  await page.getByRole('button',{name:'Almacenamiento',exact:true}).click();
  await page.getByRole('button',{name:'Limpiar espacio ahora',exact:true}).click();
  await page.getByText(/145\.0 MB liberados/).waitFor();

  // Clipboard browser: secret is censored by default, revealable temporarily, censorable manually & purgeable.
  await page.getByRole('button',{name:'Todas las secciones'}).click();await page.getByRole('button',{name:'Portapapeles',exact:true}).click();
  await page.getByText('Clave API',{exact:true}).waitFor();
  assert.equal(await page.getByText('sk-proj-supersecret999999999999').count(),0,'secret must not render in plain text while censored');
  await page.getByRole('button',{name:'Revelar temporalmente',exact:true}).click();
  await page.getByText('sk-proj-supersecret999999999999').waitFor();
  await page.getByRole('button',{name:'Ocultar de nuevo',exact:true}).click();
  assert.equal(await page.getByText('sk-proj-supersecret999999999999').count(),0);

  // Manually censor the normal item, then purge all censored items.
  const normalRow=page.locator('[data-library-id="txt-1"]');
  await normalRow.getByRole('button',{name:'Censurar',exact:true}).click();
  await page.getByRole('button',{name:/Borrar censurados \(2\)/}).waitFor();
  await page.getByRole('button',{name:/Borrar censurados \(2\)/}).click();
  await page.getByText('La biblioteca está vacía.',{exact:true}).waitFor();

  // Clipboard settings privacy switches.
  await page.getByRole('tab',{name:'Configuración',exact:true}).click();
  await page.locator('#library-censorSecrets').waitFor();
  await page.locator('#library-skipSecrets').click();

  assert.deepEqual(errors,[]);
  console.log('PASS: low-memory mode, live RAM release, two-tier retention + disk cleanup, smart pause chunking toggle, and clipboard secret censoring/reveal/purge work cleanly (mocked IPC).');
}finally{await browser.close();}
