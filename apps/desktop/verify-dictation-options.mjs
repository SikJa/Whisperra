import assert from 'node:assert/strict';
import {mkdirSync} from 'node:fs';
import {createServer} from 'vite';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';
import {chooseOption} from './tests/select-option.mjs';

// Synthetic data only: no real clipboard, window or dictation is touched. Native IPC is mocked.
const server=process.env.WHISPERA_TEST_URL?null:await createServer({server:{host:'127.0.0.1',port:0,strictPort:false}});
await server?.listen();
const browser=await launchSilentBrowser();
try {
  const page=await browser.newPage({viewport:{width:1100,height:900}});
  const errors=[];
  page.on('pageerror',error=>errors.push(error.message));
  page.on('console',message=>{if(message.type()==='error')errors.push(message.text());});
  await page.addInitScript(installNativeMock,{});
  await page.addInitScript(()=>{
    const defaults={version:1,restoreClipboard:false,restoreDelayMs:1000,notifyDeliveryFailure:true,holdHotkey:'',sendHotkey:'',editHotkey:'',pasteLastHotkey:'',copyLastHotkey:'',terminalCompat:true,allowSendInTerminals:false,modes:{toggle:'inherit',hold:'inherit',send:'paste',edit:'paste',repeat:'paste'},rules:[]};
    window.dictationSaves=[];
    window.dictationStatus={platform:'windows',clipboardRestoreSupported:true,appRulesSupported:true,editSupported:true,sendSupported:true,recoverySecondsLeft:240,clipboardLast:'recovery',clipboardPartial:false,
      last:{at:Date.now(),mode:'toggle',outcome:'copied',message:'No se pudo confirmar la pestaña original. No se pegó; el texto sigue copiado.',rule:null,keys:'ctrlV',app:'chrome.exe',site:'mail.google.com'}};
    const original=window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke=async(command,args={},options)=>{
      if(command==='shortcut_capture'){window.calls.push({command,args});return;}
      if(command==='startup_enabled')return true;
      if(command==='dictation_options_get')return JSON.parse(localStorage.getItem('qa.dictation')||'null')??defaults;
      if(command==='dictation_options_save'){
        window.dictationSaves.push(structuredClone(args.options));
        if(window.failDictationSave)throw 'Otra aplicación usa uno de esos atajos. Elegí otra combinación.';
        const saved={...args.options,rules:args.options.rules.map(rule=>({...rule,app:rule.app.split(/[\\/]/).pop().toLowerCase()}))};
        localStorage.setItem('qa.dictation',JSON.stringify(saved));return saved;
      }
      if(command==='dictation_options_status')return window.dictationStatus;
      if(command==='dictation_clipboard_recover'){window.calls.push({command});window.dictationStatus={...window.dictationStatus,recoverySecondsLeft:null,clipboardLast:'restored'};return;}
      if(command==='dictation_copy_last'){window.calls.push({command});return;}
      return original(command,args,options);
    };
  });
  const url=process.env.WHISPERA_TEST_URL||`http://127.0.0.1:${server.httpServer.address().port}`;
  await page.goto(url,{timeout:90000});
  await page.waitForLoadState('networkidle');
  const tab=async name=>page.locator('.q-subtabs').getByRole('button',{name,exact:true}).click();
  const open=async()=>{
    await page.getByRole('button',{name:'Todas las secciones'}).click();
    await page.getByRole('button',{name:'Aplicación',exact:true}).click();
    await tab('Pegado');
    await page.getByRole('heading',{name:'Portapapeles al pegar'}).waitFor();
  };
  const keys=async()=>{await page.locator('.q-rail').getByRole('button',{name:'Atajos'}).click();await tab('Dictado')};
  await open();
  const last=()=>page.evaluate(()=>window.dictationSaves.at(-1));
  const saves=()=>page.evaluate(()=>window.dictationSaves.length);

  // Defaults keep the previous behaviour: dictation stays on the clipboard.
  assert.equal(await page.locator('#dictation-clipboard').getAttribute('data-value'),'keep');
  assert.equal(await page.locator('#dictation-restore-delay').count(),0);

  // Restore mode, its delay and the failure notice are saved independently.
  await chooseOption(page,page.locator('#dictation-clipboard'),'restore');
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.restoreClipboard===true);
  await page.locator('#dictation-restore-delay').waitFor();
  await chooseOption(page,page.locator('#dictation-restore-delay'),'2000');
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.restoreDelayMs===2000);
  assert.equal((await last()).restoreClipboard,true,'Changing the delay keeps the restore mode');
  await page.getByRole('switch',{name:'Avisar si no se pudo pegar'}).click();
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.notifyDeliveryFailure===false);

  // Per-mode delivery and terminal safety.
  await chooseOption(page,page.locator('#dictation-mode-send'),'copy');
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.modes.send==='copy');
  assert.equal((await last()).modes.toggle,'inherit');
  await tab('Terminales y reglas');
  await page.getByRole('switch',{name:'Teclas de pegado de cada terminal'}).click();
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.terminalCompat===false);
  assert.equal((await last()).allowSendInTerminals,false,'Enter in terminals stays off');

  // A shortcut is captured from real key events and can be removed again.
  await keys();
  const hold=page.locator('#dictation-holdHotkey');
  await hold.focus();
  await page.waitForFunction(()=>window.calls.some(call=>call.command==='shortcut_capture'&&call.args.active===true));
  await page.waitForFunction(()=>document.querySelector('.hotkey-field:has(#dictation-holdHotkey)')?.getAttribute('data-listening')==='true');
  await page.keyboard.down('Control');await page.keyboard.down('Alt');await page.keyboard.press('KeyH');
  await page.keyboard.up('Alt');await page.keyboard.up('Control');
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.holdHotkey==='Control+Alt+KeyH');
  await page.getByRole('button',{name:'Quitar el atajo Mantener para hablar'}).click();
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.holdHotkey==='');

  // A rejected save shows why and returns to the last saved state.
  await open();await tab('Terminales y reglas');
  await page.evaluate(()=>{window.failDictationSave=true;});
  const before=await saves();
  await page.getByRole('switch',{name:'Permitir Dictar y enviar en terminales'}).click();
  await page.getByRole('alert').filter({hasText:'Otra aplicación usa uno de esos atajos'}).waitFor();
  await page.waitForFunction(()=>document.querySelector('#dictation-terminal-send')?.getAttribute('aria-checked')==='false');
  assert.equal(await saves(),before+1);
  await page.evaluate(()=>{window.failDictationSave=false;});

  // Rules: an empty draft is never sent; an invalid site is refused locally; a valid program is saved normalized.
  await page.getByRole('button',{name:'Agregar regla'}).click();
  const rule=page.locator('.dictation-rule').last();
  await rule.waitFor();
  assert.equal(await saves(),before+1,'An empty rule is not saved');
  await rule.getByLabel('Sitio (opcional)').fill('no es un sitio');
  await rule.getByLabel('Sitio (opcional)').blur();
  await rule.getByRole('alert').filter({hasText:'dominio'}).waitFor();
  assert.equal(await saves(),before+1,'An invalid site is not saved');
  await rule.getByLabel('Sitio (opcional)').fill('');
  await rule.getByLabel('Programa').fill('C:\\Apps\\Code.exe');
  await rule.getByLabel('Programa').blur();
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.rules.length===1);
  assert.equal((await last()).rules[0].app,'code.exe');
  assert.equal((await last()).rules[0].delivery,'inherit');

  // The last destination offers a rule for its site; the recovery button calls the engine.
  await page.getByRole('button',{name:'Regla para mail.google.com'}).click();
  await page.waitForFunction(()=>window.dictationSaves.at(-1)?.rules.some(rule=>rule.site==='mail.google.com'&&rule.app===''));
  await page.getByText('Última entrega: Copiado — chrome.exe · mail.google.com').waitFor();
  await tab('Pegado');
  await page.getByRole('button',{name:/Recuperar anterior/}).click();
  await page.waitForFunction(()=>window.calls.some(call=>call.command==='dictation_clipboard_recover'));
  await page.getByText('Se recuperó el portapapeles anterior.').waitFor();
  await keys();
  await page.getByRole('button',{name:'Copiar último dictado'}).click();
  await page.waitForFunction(()=>window.calls.some(call=>call.command==='dictation_copy_last'));

  // Everything survives reopening.
  await page.reload();await page.waitForLoadState('networkidle');await open();
  assert.equal(await page.locator('#dictation-clipboard').getAttribute('data-value'),'restore');
  assert.equal(await page.locator('#dictation-restore-delay').getAttribute('data-value'),'2000');
  await tab('Terminales y reglas');
  assert.equal(await page.locator('.dictation-rule').count(),2);
  // react-aria keeps a visually hidden <select> inside each WhisperaSelect for autofill; no other select may appear.
  assert.equal(await page.evaluate(()=>[...document.querySelectorAll('.dictation-options select')].filter(select=>!select.closest('.whispera-select')).length),0,'No native select outside WhisperaSelect');

  mkdirSync('test-results',{recursive:true});
  await tab('Pegado');
  await page.getByRole('heading',{name:'Portapapeles al pegar'}).evaluate(node=>node.scrollIntoView({block:'start'}));
  await page.screenshot({path:'test-results/dictation-options.png'});
  await tab('Terminales y reglas');
  await page.getByRole('heading',{name:'Reglas por aplicación y sitio'}).evaluate(node=>node.scrollIntoView({block:'start'}));
  await page.screenshot({path:'test-results/dictation-options-rules.png'});
  assert.deepEqual(errors,[]);
  console.log('PASS: dictation options save, revert on error, shortcuts, per-mode delivery, rules and recovery. Native IPC mocked; synthetic data.');
} finally {await browser.close();await server?.close();}
