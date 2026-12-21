import {chooseOption} from './tests/select-option.mjs';
import assert from 'node:assert/strict';
import {createServer} from 'vite';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';
import {PNG} from 'pngjs';
const server=process.env.WHISPERA_TEST_URL?null:await createServer({server:{host:'127.0.0.1',port:0}});await server?.listen();
const browser=await launchSilentBrowser();
try{
 const page=await browser.newPage();
 await page.addInitScript(installNativeMock,{});
 await page.addInitScript(()=>{
   const invoke=window.__TAURI_INTERNALS__.invoke;
   window.saveCalls=[];window.savedSettings=JSON.parse(localStorage.getItem('test.settings')||'null')||{model:'whisper-large-v3-turbo',language:'es',hotkey:'Alt+Z',color:'#9024DC',pattern:'wave',placement:'right',autoCopy:true,autoPaste:true,soundTheme:'cristal',sounds:true,recorderScale:.85,trimSilence:true,watchdog:true,incrementalTranscription:true,dictationArtwork:'original'};
   window.__TAURI_INTERNALS__.invoke=async(command,args)=>{
     if(command==='read_settings')return {...window.savedSettings};
     if(command==='snapshot')return {...await invoke(command,args),settings:{...window.savedSettings}};
     if(command==='save_settings'){
       window.saveCalls.push(args.settings);await new Promise(r=>setTimeout(r,300));
       if(window.failNext){window.failNext=false;throw Error('Simulated write failure');}
       window.savedSettings=args.settings;localStorage.setItem('test.settings',JSON.stringify(args.settings));return null;
     }
     return invoke(command,args);
   };
 });
 await page.goto(process.env.WHISPERA_TEST_URL||`http://127.0.0.1:${server.httpServer.address().port}`);
 await chooseOption(page,page.locator('#quick-language'),'en');
 await page.waitForFunction(()=>window.saveCalls.length===1);
 await chooseOption(page,page.locator('#quick-model'),'whisper-large-v3');
 await page.waitForFunction(()=>window.savedSettings.language==='en'&&window.savedSettings.model==='whisper-large-v3');
 assert.equal(await page.getByRole('button',{name:'Guardar',exact:true}).count(),0);
 await page.locator('.q-rail').getByRole('button',{name:'Apariencia',exact:true}).click();
 await page.getByRole('button',{name:'Modelo siguiente',exact:true}).click();
 await page.waitForFunction(()=>window.savedSettings.dictationArtwork==='metallic');
 assert.equal(await page.locator('.q-folder-live-stage .indicator-artwork img').getAttribute('src'),'/indicators/folder.png');
 assert.equal(await page.locator('#pattern').count(),0,'the paper movement only exists for the original folder');
 await page.locator('.q-rail').getByRole('button',{name:'Apariencia',exact:true}).click();
 assert.equal(await page.getByRole('button',{name:'Personalizado',exact:true}).count(),0,'appearance and colors share one page');
 const changeColor=async hex=>{
   await page.locator('#folder-color').click();
   const field=page.getByLabel('Código HEX');
   await field.fill(hex);await field.press('Enter');await page.keyboard.press('Escape');
   await page.waitForFunction(hex=>window.savedSettings.metallicColor===hex,hex);
 };
 await changeColor('#50b1fd');
 assert.equal(await page.evaluate(()=>window.savedSettings.metallicOriginal),false);
 // Apariencia shows the live preview; freeze its paper animation so only the tint differs.
 await page.emulateMedia({reducedMotion:'reduce'});
 const blue=PNG.sync.read(await page.locator('.q-folder-live-stage .indicator-artwork img').screenshot());
 await changeColor('#ffffff');
 const white=PNG.sync.read(await page.locator('.q-folder-live-stage .indicator-artwork img').screenshot());
 assert.notDeepEqual(white.data,blue.data,'the tint changes the actual thumbnail');
 await page.getByRole('button',{name:'Modelo anterior'}).click();
 await page.waitForFunction(()=>window.savedSettings.dictationArtwork==='original');
 assert.equal(await page.locator('#folder-color').textContent(),'#9024DC');
 await page.getByRole('button',{name:'Modelo siguiente'}).click();
 await page.waitForFunction(()=>window.savedSettings.dictationArtwork==='metallic');
 assert.equal(await page.locator('#folder-color').textContent(),'#FFFFFF');
 await page.evaluate(()=>window.failNext=true);
 await chooseOption(page,page.locator('#placement'),'left');
 await page.getByRole('button',{name:'Reintentar',exact:true}).waitFor();
 assert.equal(await page.evaluate(()=>window.savedSettings.placement),'right','a failed write is never reported as saved');
 await page.getByRole('button',{name:'Reintentar',exact:true}).click();
 await page.waitForFunction(()=>window.savedSettings.placement==='left');
 await page.reload();await page.locator('.q-rail').getByRole('button',{name:'Apariencia',exact:true}).click();
 assert.match(await page.locator('.q-folder-live-bar strong').textContent(),/Carpeta metálica/);
 assert.equal(await page.locator('#placement').getAttribute('data-value'),'left');
 await page.screenshot({path:'../../.local/appearance-0.2.19.png'});
 console.log('PASS: automatic saving, edits during an in-flight write, visible failure/retry, persistence after reopen and selected artwork. Native IPC mocked.');
}finally{await browser.close();await server?.close();}
