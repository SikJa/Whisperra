import assert from 'node:assert/strict';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';

const base=process.env.WHISPERA_TEST_URL||'http://127.0.0.1:5190';
const browser=await launchSilentBrowser();
try{
  const page=await browser.newPage({viewport:{width:1180,height:820},deviceScaleFactor:1,reducedMotion:'reduce'});
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  const setup=()=>{
    const original=window.__TAURI_INTERNALS__.invoke;
    let settings={transcriptionEngine:'local',localModel:'parakeet-unified-en',modelsDir:''};
    window.localStatusCalls=0;
    // Installed, idle-unloaded model: nothing is loading.
    window.localState={loaded:'',device:'',loading:false,appliedDir:''};
    const model=(id,name)=>({id,name,description:'',bytes:731357568,installed:true,architecture:'parakeet',source:'catalog',languages:['en'],supportsVocabulary:false,supportsStreaming:true});
    window.__TAURI_INTERNALS__.invoke=async(command,args,options)=>{
      if(command==='local_models'){
        window.localStatusCalls++;
        const s=window.localState;
        return {models:[model('parakeet-unified-en','Parakeet Unified English')],install:{phase:'',model:'',downloaded:0,total:0,error:''},device:s.device,loaded:s.loaded,error:'',modelsDir:s.appliedDir||'C:\\Perfil\\models',customModelsDir:s.appliedDir,loading:s.loading};
      }
      if(command==='local_models_scan_hf')return [{path:'C:\\hf\\a.gguf',name:'Modelo HF',repository:'owner/repo',revision:'abcdef0',fileName:'a.gguf',bytes:1000,architecture:'whisper',variant:'',languages:['es'],supportsVocabulary:true,supportsStreaming:false,catalogId:null,alreadyImported:false}];
      if(command==='plugin:dialog|open')return 'D:\\Modelos';
      if(command==='save_settings'){settings=args.settings;window.localState.appliedDir=(settings.modelsDir||'').trim();return;}
      const result=await original(command,args,options);
      if(command==='read_settings')return {...result,...settings};
      if(command==='snapshot')return {...result,settings:{...result.settings,model:'whisper-large-v3-turbo',placement:'right',pattern:'wave',...settings}};
      return result;
    };
  };
  await page.addInitScript({content:`(${installNativeMock})();(${setup})();`});
  await page.goto(base+'/?view=settings');
  await page.locator('.q-rail').getByRole('button',{name:'Transcripción',exact:true}).click();await page.getByRole('heading',{name:'Transcripción',exact:true}).waitFor();
  await page.getByText('Parakeet Unified English',{exact:true}).waitFor();

  // An idle-unloaded model must neither spin "Cargando…" nor poll forever.
  await page.waitForTimeout(2500);
  const settled=await page.evaluate(()=>window.localStatusCalls);
  await page.waitForTimeout(2000);
  const later=await page.evaluate(()=>window.localStatusCalls);
  assert.equal(later,settled,`idle status kept polling (${settled} -> ${later})`);
  assert.equal(await page.getByText('Cargando…',{exact:true}).count(),0);
  await page.locator('.engine-summary-line').getByText('Instalado').waitFor();

  // A real load in progress polls and shows the spinner until it is in memory.
  await page.evaluate(()=>{window.localState.loading=true;});
  await page.getByRole('button',{name:'Buscar en caché Hugging Face'}).click();
  await page.getByText('Modelo HF',{exact:true}).waitFor();
  await page.evaluate(()=>window.dispatchEvent(new Event('resize')));
  await page.getByRole('button',{name:'Cambiar'}).click();
  // Changing the folder clears stale HF results and re-reads until the backend applied it.
  await page.getByText('Modelo HF',{exact:true}).waitFor({state:'detached'});
  await page.locator('.local-dir-row small',{hasText:'D:\\Modelos'}).waitFor();
  await page.getByText('Cargando…',{exact:true}).waitFor();
  await page.evaluate(()=>{window.localState.loading=false;window.localState.loaded='parakeet-unified-en';window.localState.device='GPU (vulkan)';});
  await page.locator('.engine-summary-line').getByText('En memoria').waitFor();
  const done=await page.evaluate(()=>window.localStatusCalls);
  await page.waitForTimeout(2500);
  assert.equal(await page.evaluate(()=>window.localStatusCalls),done,'polling stopped once loaded');
  assert.deepEqual(errors,[]);
  console.log('PASS: local engine stays idle when unloaded, polls only while loading, folder change clears HF results and syncs. Native IPC mocked.');
}finally{await browser.close();}
