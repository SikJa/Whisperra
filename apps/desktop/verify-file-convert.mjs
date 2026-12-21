import {chooseOption} from './tests/select-option.mjs';
import assert from 'node:assert/strict';
import {mkdir} from 'node:fs/promises';
import {createServer} from 'vite';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';
import {captureFileTool, dragMedia} from './tests/file-tool-qa.mjs';

const server = process.env.WHISPERA_TEST_URL ? null : await createServer({server:{host:'127.0.0.1',port:0,strictPort:false}});
await server?.listen();
const base = process.env.WHISPERA_TEST_URL || 'http://127.0.0.1:' + server.httpServer.address().port;
const screenshots = process.env.WHISPERA_CONVERT_SCREENSHOTS;
const browser = await launchSilentBrowser();

try {
  if (screenshots) await mkdir(screenshots,{recursive:true});
  const page = await browser.newPage({viewport:{width:900,height:720},deviceScaleFactor:1.25,locale:'es-AR'});
  await page.addInitScript({content:'(' + installNativeMock.toString() + ')(); (' + function () {
    const ipc = window.__TAURI_INTERNALS__;
    const invoke = ipc.invoke;
    const transform = ipc.transformCallback;
    const channels = new Map();
    ipc.transformCallback = (callback,...args) => {
      const id = transform(callback,...args);
      channels.set(id,callback);
      return id;
    };
    ipc.unregisterCallback = id => channels.delete(id);
    ipc.invoke = async (command,args) => {
      if (command === 'plugin:dialog|open') return 'C:\\Grabaciones\\Mesa de trabajo.mp4';
      if (command === 'convert_file') {
        const {onProgress,...request} = args;
        window.calls.push({command,args:request});
        const callback = channels.get(onProgress.id);
        let index = 0;
        return new Promise((resolve,reject) => {
          window.reportConversion = percent => callback({index:index++,message:{percent}});
          window.finishConversion = output => {
            callback({index,end:true});
            resolve(output);
          };
          window.failConversion = message => {
            callback({index,end:true});
            reject(message);
          };
        });
      }
      return invoke(command,args);
    };
  }.toString() + ')();'});

  const nav = page.getByRole('navigation',{name:'Navegación principal'});
  const entry = nav.getByRole('button',{name:'Convertir archivo',exact:true});
  const workspace = page.getByRole('region',{name:'Conversión de audio o video'});
  const formats = workspace.locator('#convert-format');
  const button = name => page.getByRole('button',{name,exact:true});
  const title = name => page.getByRole('heading',{name,exact:true});
  const recorded = command => page.evaluate(command => window.calls.filter(call => call.command === command),command);
  const waitForConversion = count => page.waitForFunction(count =>
    window.calls.filter(call => call.command === 'convert_file').length >= count,count);
  const screenshot = name => captureFileTool(page,screenshots,name);

  await page.goto(base + '/?view=settings',{timeout:90000});
  await title('Whisperra').waitFor();
  assert.equal(await page.evaluate(() => performance.getEntriesByType('resource').some(entry => entry.name.includes('/src/FileConvert.tsx'))),false);
  await entry.click();
  assert.equal(await entry.getAttribute('aria-current'),'page');
  assert.equal(await entry.evaluate(element => element.previousElementSibling.getAttribute('aria-label')),'Transcribir archivo');
  await title('Arrastrá un archivo acá').waitFor();
  await screenshot('01-vacia');

  await button('Elegir archivo').click();
  await title('Mesa de trabajo.mp4').waitFor();
  assert.equal(await button('Elegir carpeta y convertir').isDisabled(),true);
  await chooseOption(page,formats,'mp3');
  assert.equal(await formats.getAttribute('data-value'),'mp3');
  await screenshot('02-formato-elegido');
  await button('Elegir carpeta y convertir').click();
  await waitForConversion(1);
  await workspace.getByText('Elegí la carpeta de destino',{exact:true}).waitFor();
  const first = (await recorded('convert_file'))[0].args;
  assert.equal(first.format,'mp3');
  assert.equal(first.path,'C:\\Grabaciones\\Mesa de trabajo.mp4');
  assert.equal('folder' in first,false,'The destination is selected by the native command');
  await page.evaluate(() => window.reportConversion(null));
  const progress = workspace.getByRole('progressbar',{name:'Conversión en curso'});
  await progress.waitFor();
  assert.equal(await progress.getAttribute('aria-valuenow'),null);
  await page.evaluate(() => window.reportConversion(42));
  await workspace.getByText('42%',{exact:true}).waitFor();
  assert.equal(await progress.getAttribute('value'),'42');
  await screenshot('03-convirtiendo');
  await page.evaluate(() => window.finishConversion({filename:'Mesa de trabajo.mp3',folder:'C:\\Grabaciones\\Exportaciones'}));
  await title('Archivo convertido').waitFor();
  await workspace.getByText('Mesa de trabajo.mp3',{exact:true}).waitFor();
  await screenshot('04-listo');
  await button('Abrir carpeta').click();
  assert.deepEqual((await recorded('reveal_file_conversion'))[0].args,{jobId:first.jobId});

  await button('Otro archivo').click();
  const second = 'D:\\Video\\Entrevista sin audio.mkv';
  await dragMedia(page,workspace,'enter',[second]);
  await title('Soltá el archivo acá').waitFor();
  await dragMedia(page,workspace,'drop',[second]);
  await title('Entrevista sin audio.mkv').waitFor();
  await chooseOption(page,formats,'mp3');
  await button('Elegir carpeta y convertir').click();
  await waitForConversion(2);
  await page.evaluate(() => window.failConversion('El archivo no contiene una pista de audio.'));
  await page.getByRole('alert').getByText('El archivo no contiene una pista de audio.').waitFor();
  await screenshot('05-error');
  await button('Cambiar formato').click();
  await chooseOption(page,formats,'mp4');
  await button('Elegir carpeta y convertir').click();
  await waitForConversion(3);
  const running = (await recorded('convert_file'))[2].args;
  assert.equal(running.path,second);
  assert.equal(running.format,'mp4');
  await page.evaluate(() => window.reportConversion(23));
  await workspace.getByText('23%',{exact:true}).waitFor();
  await button('Cancelar').click();
  assert.deepEqual((await recorded('cancel_file_conversion'))[0].args,{jobId:running.jobId});
  await page.evaluate(() => window.finishConversion(null));
  await workspace.getByText('Conversión cancelada.').waitFor();
  assert.equal(await formats.getAttribute('data-value'),'mp4');
  await button('Elegir carpeta y convertir').click();
  await waitForConversion(4);
  await page.evaluate(() => window.finishConversion(null));
  await formats.waitFor();
  assert.equal(await workspace.getByText('Conversión cancelada.').count(),0,'Dismissing the folder picker keeps the format without displaying a cancellation notice');

  await page.setViewportSize({width:620,height:520});
  await page.emulateMedia({reducedMotion:'reduce'});
  assert.equal(await workspace.locator('.file-tool-view').evaluate(element => getComputedStyle(element).transitionDuration),'0s');
  const main = page.getByRole('region',{name:'Contenido de configuración'});
  assert.ok(await main.evaluate(element => element.scrollWidth <= element.clientWidth + 1),'The converter fits the minimum main window width');
  console.log('PASS: lazy conversion route, native pick and drag, format selection, folder dialog, real-progress IPC, cancel, retry and reveal.');
} finally {
  await browser.close();
  await server?.close();
}
