import assert from 'node:assert/strict';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';
import {chooseOption} from './tests/select-option.mjs';

const base=process.env.WHISPERA_TEST_URL||'http://127.0.0.1:5190';
const browser=await launchSilentBrowser();
try{
  const page=await browser.newPage({viewport:{width:1366,height:768},deviceScaleFactor:1,reducedMotion:'reduce'});
  const errors=[];page.on('pageerror',e=>errors.push(e.message));
  const setup=()=>{
    const original=window.__TAURI_INTERNALS__.invoke;
    let settings={
      transcriptionEngine:'groq',
      model:'whisper-large-v3-turbo',
      language:'es',
      activeSttProfile:'groq',
      sttProfiles:[],
      spokenFormatting:false,
      autoStopSecs:0,
      localModel:'parakeet-v3',
    };
    const keys={groq:true};
    window.gpuFailures=[{device:'NVIDIA GTX 1660 Ti (vulkan)',driver:'nv-1',reason:'Device lost',at:1700000000}];
    window.testedProfiles=[];
    window.savedKeys=[];
    window.readMockSettings=()=>settings;
    window.__TAURI_INTERNALS__.invoke=async(command,args,options)=>{
      if(command==='stt_profile_statuses'){
        const ids=new Set(['groq',...(settings.sttProfiles||[]).map(p=>p.id)]);
        return Array.from(ids).map(id=>({id,hasKey:Boolean(keys[id])}));
      }
      if(command==='save_stt_profile_key'){
        keys[args.profileId]=true;
        window.savedKeys.push({profileId:args.profileId,key:args.key});
        return;
      }
      if(command==='delete_stt_profile_key'){
        delete keys[args.profileId];
        return;
      }
      if(command==='test_stt_profile'){
        window.testedProfiles.push({id:args.profile.id,kind:args.profile.kind,baseUrl:args.profile.baseUrl,keyOverride:args.keyOverride});
        return {ok:true,status:200,latencyMs:84,message:`Conectado con ${args.profile.name} (84 ms)`};
      }
      if(command==='gpu_health_status')return window.gpuFailures;
      if(command==='gpu_health_reset'){window.gpuFailures=[];return;}
      if(command==='local_models'){
        return {
          models:[{id:'parakeet-v3',name:'Parakeet v3',description:'',bytes:1000,installed:true,architecture:'parakeet',source:'catalog',languages:['es'],supportsVocabulary:false,supportsStreaming:false}],
          install:{phase:'',model:'',downloaded:0,total:0,error:''},
          device:'CPU',
          loaded:'',
          error:'',
          modelsDir:'C:\\Perfil\\models',
          customModelsDir:'',
          loading:false,
        };
      }
      if(command==='save_settings'){settings=args.settings;return;}
      const result=await original(command,args,options);
      if(command==='read_settings')return {...result,...settings};
      if(command==='snapshot'){
        const activeId=settings.activeSttProfile||'groq';
        const active=(settings.sttProfiles||[]).find(p=>p.id===activeId);
        const ready=active?active.authMode==='none'||Boolean(keys[active.id]):Boolean(keys.groq);
        return {...result,keyConfigured:ready,settings:{...result.settings,placement:'right',pattern:'wave',...settings}};
      }
      return result;
    };
  };
  await page.addInitScript({content:`(${installNativeMock})();(${setup})();`});
  await page.goto(base+'/?view=settings');
  await page.locator('.q-rail').getByRole('button',{name:'Transcripción',exact:true}).click();await page.getByRole('heading',{name:'Transcripción',exact:true}).waitFor();

  await page.locator('.q-advanced summary',{hasText:'Configurar perfiles y conexión'}).click();
  // Add OpenAI preset and verify it activates with gpt-4o-transcribe.
  await page.getByRole('button',{name:'OpenAI',exact:true}).click();
  await page.locator('#stt-model').waitFor();
  await page.waitForFunction(()=>window.readMockSettings().sttProfiles.some(p=>p.id==='openai'));
  assert.equal(await page.locator('#stt-model').inputValue(),'gpt-4o-transcribe');
  assert.equal(await page.locator('#stt-url').inputValue(),'https://api.openai.com/v1');
  // The engine summary follows the newly active provider, not the stale Groq snapshot.
  const engineStatus=page.locator('.engine-summary-line .swift-status');
  await engineStatus.getByText('Sin clave',{exact:true}).waitFor();

  // Save API key in keyring and run connection test.
  await page.locator('#stt-api-key').fill('sk-test-123');
  await page.getByRole('button',{name:'Guardar',exact:true}).click();
  await page.getByRole('button',{name:'Probar conexión',exact:true}).click();
  await page.getByText('Conectado con OpenAI (84 ms)',{exact:true}).waitFor();
  await engineStatus.getByText('Listo',{exact:true}).waitFor();

  // Half-typed values stay local: an invalid URL shows an error, never reaches
  // save_settings, and Escape restores the saved value.
  const openaiProfile=()=>page.evaluate(()=>window.readMockSettings().sttProfiles.find(p=>p.id==='openai'));
  const url=page.locator('#stt-url');
  await url.fill('https://');
  await url.press('Enter');
  await page.getByRole('alert').getByText('URL inválida',{exact:true}).waitFor();
  assert.equal(await url.getAttribute('aria-invalid'),'true');
  assert.equal((await openaiProfile()).baseUrl,'https://api.openai.com/v1');
  await url.press('Escape');
  assert.equal(await url.inputValue(),'https://api.openai.com/v1');
  assert.equal(await page.getByRole('alert').count(),0);

  // The timeout can be typed digit by digit and commits on Enter.
  await page.getByRole('button',{name:'Opciones avanzadas',exact:true}).click();
  const timeout=page.locator('#stt-timeout');
  await timeout.fill('45');
  await timeout.press('Enter');
  await page.waitForFunction(()=>window.readMockSettings().sttProfiles.find(p=>p.id==='openai')?.timeoutSecs===45);

  // Switching protocol on a profile still at the default endpoint moves to the new protocol's endpoint.
  await chooseOption(page,page.locator('#stt-kind'),'deepgram');
  assert.equal(await url.inputValue(),'https://api.deepgram.com/v1');
  assert.equal(await page.locator('#stt-model').inputValue(),'nova-3');
  await page.waitForFunction(()=>{const p=window.readMockSettings().sttProfiles.find(p=>p.id==='openai');return p?.kind==='deepgram'&&p.authMode==='token'&&p.baseUrl==='https://api.deepgram.com/v1';});

  // Add Deepgram and keyless Local HTTP presets.
  await page.getByRole('button',{name:'Deepgram',exact:true}).click();
  assert.equal(await page.locator('#stt-model').inputValue(),'nova-3');
  await page.getByRole('button',{name:'Servidor local',exact:true}).click();
  assert.equal(await page.locator('#stt-url').inputValue(),'http://127.0.0.1:8000/v1');
  assert.equal(await page.locator('#stt-api-key').count(),0);

  // Toggle offline spoken formatting and set auto-stop silence timeout.
  await page.locator('.q-subtabs').getByRole('button',{name:'Comportamiento',exact:true}).click();
  await page.locator('#spoken-formatting').click();
  await page.locator('.q-subtabs').getByRole('button',{name:'Voz e idioma',exact:true}).click();
  const autoStop=page.locator('#auto-stop');
  await autoStop.focus();
  await autoStop.press('ArrowDown');
  await page.getByRole('option',{name:'2,5 segundos',exact:true}).click();
  assert.equal(await autoStop.getAttribute('data-value'),'2.5');

  // Switch to Local engine and verify GPU health banner + reset action.
  await page.locator('.q-subtabs').getByRole('button',{name:'Motor y modelos',exact:true}).click();
  await page.getByRole('tab',{name:'Local en tu PC',exact:true}).click();
  await page.getByText(/GPU omitida por fallo previo/).waitFor();
  await page.getByRole('button',{name:'Restablecer GPU',exact:true}).click();
  await page.getByText(/GPU omitida por fallo previo/).waitFor({state:'detached'});

  // Verify saved key and tested profile IPC calls.
  const saved=await page.evaluate(()=>window.savedKeys);
  const tested=await page.evaluate(()=>window.testedProfiles);
  assert.equal(saved.length,1);
  assert.equal(saved[0].profileId,'openai');
  assert.equal(tested.length,1);
  assert.equal(tested[0].id,'openai');
  assert.deepEqual(errors,[]);
  console.log('PASS: STT provider presets (OpenAI/Deepgram/local HTTP), keyring save, live readiness, draft fields (URL/timeout), protocol defaults, connection probe, spoken formatting, auto-stop and GPU health reset work cleanly (mocked IPC).');
}finally{await browser.close();}
