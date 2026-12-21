import assert from 'node:assert/strict';
import {mkdirSync} from 'node:fs';
import {join} from 'node:path';
import {PNG} from 'pngjs';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';

const base=process.env.WHISPERA_TEST_URL||'http://127.0.0.1:5190';
const destination=process.env.WHISPERA_UI_OUT;
const fixture=process.env.WHISPERA_WALLPAPER_FIXTURE;
const sample=new PNG({width:2100,height:1000});
sample.data.fill(180);
const source=fixture||{name:'qa.png',mimeType:'image/png',buffer:PNG.sync.write(sample)};
if(destination)mkdirSync(destination,{recursive:true});

const browser=await launchSilentBrowser();
try{
  const page=await browser.newPage({viewport:{width:1180,height:820},deviceScaleFactor:1,reducedMotion:'reduce'});
  const setup=()=>{
    const original=window.__TAURI_INTERNALS__.invoke;
    const defaults={appTheme:'graphite',appBackground:'#000000',appBackgroundImage:'bundled',appBackgroundDim:74,color:'#000000'};
    let settings=JSON.parse(sessionStorage.getItem('qa-settings')||'null');
    let image=undefined;
    window.__TAURI_INTERNALS__.convertFileSrc=(id,protocol)=>protocol==='whispera-wallpaper'?image:id;
    window.__TAURI_INTERNALS__.invoke=async(command,args,options)=>{
      if(command==='settings_wallpaper_store'){
        const blob=new Blob([args],{type:'image/png'});
        image=URL.createObjectURL(blob);
        const data=new DataView(args);
        window.qaImageSize=[data.getUint32(16),data.getUint32(20)];
        return '81818181-8181-4181-8181-818181818181';
      }
      if(command==='plugin:dialog|open')return 'C:\\Pruebas\\Mesa de trabajo.mp4';
      if(command==='save_settings'){
        settings=args.settings;sessionStorage.setItem('qa-settings',JSON.stringify(settings));return;
      }
      const result=await original(command,args,options);
      if(command==='read_settings')return {...result,...defaults,...settings};
      if(command==='snapshot')return {...result,settings:{...result.settings,model:'whisper-large-v3-turbo',placement:'right',pattern:'wave',...defaults,...settings}};
      return result;
    };
  };
  await page.addInitScript({content:`(${installNativeMock})();(${setup})();`});
  await page.goto(base+'/?view=settings');
  await page.getByRole('main').getByRole('button',{name:'Transcripción',exact:true}).waitFor();
  const wallpaper=page.locator('.settings-backdrop img');
  await wallpaper.evaluate(img=>img.decode());
  assert.match(await wallpaper.getAttribute('src'),/wallpaper-default.*\.webp$/);
  assert.equal(await page.locator('.settings-backdrop').getAttribute('data-mode'),'image');
  const rail=page.getByRole('navigation',{name:'Navegación principal'});
  const modes=page.getByRole('radiogroup',{name:'Tipo de fondo'});
  const images=page.getByRole('radiogroup',{name:'Imagen de fondo'});
  assert.ok((await rail.boundingBox()).width<65,'navigation rail stays compact');
  await rail.getByRole('button',{name:'Apariencia',exact:true}).click();
  await page.getByRole('heading',{name:'Apariencia',exact:true}).waitFor();
  await rail.getByRole('button',{name:'Inicio',exact:true}).click();
  await page.getByRole('main').getByRole('button',{name:'Transcripción',exact:true}).waitFor();
  await rail.getByRole('button',{name:'Apariencia',exact:true}).click();
  assert.equal(await modes.getByRole('radio',{name:'Imagen',exact:true}).getAttribute('aria-checked'),'true');
  assert.equal(await images.getByRole('radio',{name:'Imagen predeterminada',exact:true}).getAttribute('aria-checked'),'true');
  await page.locator('input[type=file][accept*="image/png"]').setInputFiles(source);
  await page.locator('.settings-backdrop img[src^="blob:"]').waitFor();
  await wallpaper.evaluate(img=>img.decode());
  const [width,height]=await page.evaluate(()=>window.qaImageSize);
  assert.ok(width<=1920&&height<=1200,'the copy uploaded to Rust is already bounded');
  assert.equal(await images.getByRole('radio',{name:'Tu imagen',exact:true}).getAttribute('aria-checked'),'true');
  await page.locator('#bd-dim').fill('78');
  await page.waitForFunction(()=>JSON.parse(sessionStorage.getItem('qa-settings')||'{}').appBackgroundDim===78);
  assert.equal(await page.evaluate(()=>JSON.parse(sessionStorage.getItem('qa-settings')).appBackgroundImage),'81818181-8181-4181-8181-818181818181');
  if(destination){
    await page.evaluate(()=>document.fonts.ready);
    await page.screenshot({path:join(destination,'fondo-con-imagen.png'),animations:'disabled'});
    await rail.screenshot({path:join(destination,'boton-sidebar.png'),animations:'disabled'});
  }
  await rail.getByRole('button',{name:'Convertir archivo',exact:true}).click();
  await page.getByRole('button',{name:'Elegir archivo',exact:true}).click();
  const format=page.locator('#convert-format');
  await format.focus();
  await format.press('ArrowDown');
  const list=page.getByRole('listbox');
  await list.getByRole('group',{name:'Video',exact:true}).waitFor();
  await list.getByRole('group',{name:'Audio',exact:true}).waitFor();
  if(destination)await page.screenshot({path:join(destination,'selector-formato-abierto.png'),animations:'disabled'});
  await page.keyboard.press('Escape');
  await list.waitFor({state:'hidden'});
  await page.waitForFunction(()=>document.activeElement?.id==='convert-format');
  await format.press('ArrowDown');
  await list.getByRole('option',{name:'MP4',exact:true}).click();
  assert.equal(await format.getAttribute('data-value'),'mp4');
  await rail.getByRole('button',{name:'Apariencia',exact:true}).click();
  // Removing the image: switching to a solid color drops the wallpaper.
  await modes.getByRole('radio',{name:'Color',exact:true}).click();
  await wallpaper.waitFor({state:'detached'});
  assert.equal(await page.locator('.settings-backdrop').getAttribute('data-mode'),'color');
  await page.waitForFunction(()=>JSON.parse(sessionStorage.getItem('qa-settings')||'{}').appBackgroundImage==='');
  await page.reload();
  await rail.getByRole('button',{name:'Apariencia',exact:true}).click();
  assert.equal(await modes.getByRole('radio',{name:'Color',exact:true}).getAttribute('aria-checked'),'true');
  assert.equal(await wallpaper.count(),0);
  await modes.getByRole('radio',{name:'Imagen',exact:true}).click();
  await images.getByRole('radio',{name:'Imagen predeterminada',exact:true}).click();
  await wallpaper.evaluate(img=>img.decode());
  assert.match(await wallpaper.getAttribute('src'),/wallpaper-default.*\.webp$/);
  await page.waitForFunction(()=>JSON.parse(sessionStorage.getItem('qa-settings')||'{}').appBackgroundImage==='bundled');
  console.log('PASS: bundled wallpaper default, removal and restoration, bounded upload, saved opacity, navigation rail and accessible grouped format menu.');
}finally{await browser.close();}
