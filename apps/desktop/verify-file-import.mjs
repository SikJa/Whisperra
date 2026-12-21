import assert from 'node:assert/strict';
import {mkdir, readFile} from 'node:fs/promises';
import {createServer} from 'vite';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';
import {captureFileTool, dragMedia} from './tests/file-tool-qa.mjs';

const server = process.env.WHISPERA_TEST_URL ? null : await createServer({server:{host:'127.0.0.1',port:0,strictPort:false}});
await server?.listen();
const base = process.env.WHISPERA_TEST_URL || 'http://127.0.0.1:' + server.httpServer.address().port;
const screenshots = process.env.WHISPERA_IMPORT_SCREENSHOTS;
const browser = await launchSilentBrowser();

try {
  if (screenshots) await mkdir(screenshots, {recursive:true});
  const page = await browser.newPage({viewport:{width:900,height:720},deviceScaleFactor:1.25,locale:'es-AR',acceptDownloads:true});
  await page.addInitScript({content:'(' + installNativeMock.toString() + ')(); (' + function () {
    window.importHistory = JSON.parse(sessionStorage.getItem('test.importHistory') || 'null') || [
      {id:'old-dictation',timestamp:'2026-01-01T00:00:00Z',text:'Este dictado no se debe listar como un archivo.'},
    ];
    window.nextImportPath = 'C:\\Reuniones\\Reunión de producto.m4a';
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (command,args) => {
      if (command === 'read_history') {
        window.calls.push({command,args});
        return structuredClone(window.importHistory);
      }
      if (command === 'plugin:dialog|open') {
        window.calls.push({command,args});
        return window.nextImportPath;
      }
      if (command === 'transcribe_file') {
        window.calls.push({command,args});
        return new Promise((resolve,reject) => {
          window.finishImport = (text,date = new Date().toISOString()) => {
            window.importHistory.unshift({id:'file-' + window.importHistory.length,timestamp:date,text});
            sessionStorage.setItem('test.importHistory', JSON.stringify(window.importHistory));
            resolve(text);
          };
          window.failImport = error => reject(error);
        });
      }
      if (command === 'save_transcript') {
        window.importHistory.find(row => row.id === args.id).text = args.text;
        sessionStorage.setItem('test.importHistory', JSON.stringify(window.importHistory));
      }
      return invoke(command,args);
    };
  }.toString() + ')();'});

  const title = name => page.getByRole('heading',{name,exact:true});
  const button = name => page.getByRole('button',{name,exact:true});
  const sidebar = page.getByRole('navigation',{name:'Navegación principal'});
  const entry = sidebar.getByRole('button',{name:'Transcribir archivo',exact:true});
  const workspace = page.getByRole('region',{name:'Importación de audio o video'});
  const recent = page.locator('.file-recent');
  const main = page.getByRole('region',{name:'Contenido de configuración'});
  const screenshot = async name => {
    if (screenshots) await workspace.locator('img').evaluateAll(images => Promise.all(images.map(image => image.decode())));
    await captureFileTool(page,screenshots,name);
  };
  const waitForCalls = (command,count) => page.waitForFunction(
    ({command,count}) => window.calls.filter(call => call.command === command).length >= count,{command,count},
  );
  const recorded = command => page.evaluate(command => window.calls.filter(call => call.command === command),command);
  const expectSelected = async () => {
    await title('Transcribir archivo').waitFor();
    assert.equal(await entry.getAttribute('aria-current'),'page');
  };
  const drag = (event,paths,inside) => dragMedia(page,workspace,event,paths,inside);

  await page.goto(base + '/?view=settings',{timeout:90000});
  await title('Whisperra').waitFor();
  assert.equal((await recorded('read_history')).length,0);
  assert.equal((await recorded('plugin:event|listen')).some(call => call.args.event.startsWith('tauri://drag-')),false);
  assert.equal(await page.evaluate(() => performance.getEntriesByType('resource').some(entry => entry.name.includes('/src/FileImport.tsx'))),false);
  await entry.click();
  await expectSelected();
  assert.equal(await entry.evaluate(element => element.previousElementSibling.getAttribute('aria-label')),'Capturas y video');
  await title('Arrastrá un archivo acá').waitFor();
  assert.match(await workspace.getByLabel('Formatos compatibles').innerText(),/WAV.+MP3.+FLAC/s);
  assert.match(await workspace.getByLabel('Formatos compatibles').innerText(),/MP4.+MKV.+MOV/s);
  await recent.getByText('Todavía no hay archivos recientes').waitFor();
  await screenshot('01-vacia');
  const pickerTop = () => button('Elegir archivo').evaluate(element =>
    element.getBoundingClientRect().top - element.closest('.file-tool-view').getBoundingClientRect().top);
  const pickerRestingTop = await pickerTop();
  await page.waitForFunction(() => window.calls.some(call => call.command === 'plugin:event|listen' && call.args.event === 'tauri://drag-leave'));
  const demoDrag = 'C:\\QA\\Entrevista — mayo.mp3';
  await drag('enter',[demoDrag]);
  await title('Soltá el archivo acá').waitFor();
  assert.equal(await workspace.locator('.file-drop').getAttribute('data-dragging'),'true');
  await workspace.getByText('Entrevista — mayo.mp3',{exact:true}).waitFor();
  await screenshot('05-arrastrando');
  assert.ok(Math.abs(await pickerTop() - pickerRestingTop) <= 1,
    'The chooser remains in place when the drop prompt changes');
  await drag('leave',[]);
  await title('Arrastrá un archivo acá').waitFor();

  await button('Elegir archivo').click();
  await waitForCalls('transcribe_file',1);
  assert.equal((await recorded('transcribe_file'))[0].args.path,'C:\\Reuniones\\Reunión de producto.m4a');
  await title('Transcribiendo archivo').waitFor();
  const progress = page.getByRole('progressbar',{name:'Transcripción en curso'});
  await progress.waitFor();
  assert.equal(await progress.getAttribute('aria-valuenow'),null);
  await workspace.getByText('Reunión de producto.m4a',{exact:true}).waitFor();
  await workspace.getByText('Tiempo transcurrido',{exact:true}).waitFor();
  await page.waitForFunction(() => {
    const duration = document.querySelector('.file-clock time')?.dateTime;
    return duration && duration !== 'PT0S';
  });
  await screenshot('02-transcribiendo');

  await sidebar.getByRole('button',{name:'Transcripción',exact:true}).click();
  await progress.waitFor({state:'hidden'});
  await waitForCalls('plugin:event|unlisten',4);
  const text = [
    'Para la próxima versión, acordamos mantener el foco en la primera experiencia de uso. El objetivo es que cualquiera pueda importar un audio, revisar el texto y encontrarlo después sin salir de Whispera.',
    'Lucía va a revisar los mensajes de error y Tomás va a probar la importación con una grabación larga. Después del piloto, vamos a revisar las notas juntos y decidir qué ajustes entran en la entrega.',
  ].join('\n\n');
  await page.evaluate(text => window.finishImport(text),text);
  assert.equal((await recorded('read_history')).length,0,'Completion does not read history while the section is hidden');
  await page.evaluate(() => window.emitNative('file-import-open',null,'main'));
  await expectSelected();
  await title('Transcripción lista').waitFor();
  await button('Abrir transcripción').waitFor();
  await recent.getByRole('button',{name:/Reunión de producto/}).waitFor();
  assert.equal(await page.getByRole('region',{name:'Texto transcripto'}).innerText(),text);
  await screenshot('03-resultado');

  assert.equal(await button('Otro archivo').getAttribute('title'),'Otro archivo');
  await button('Editar').click();
  const editor = page.getByRole('textbox',{name:'Editar transcripción importada'});
  assert.equal(await editor.inputValue(),text);
  const corrected = 'Revisión corregida.\n\n' + text.repeat(4);
  await editor.fill(corrected);
  await drag('drop',['C:\\QA\\uno.wav','C:\\QA\\dos.wav']);
  await page.getByRole('alert').getByText('Elegí o arrastrá un archivo por vez.').waitFor();
  assert.equal(await editor.inputValue(),corrected,'An invalid drop leaves the current draft intact');
  await button('Copiar').click();
  await button('Copiado').waitFor();
  assert.equal(await button('Copiado').getAttribute('data-copied'),'true');
  assert.equal((await recorded('copy_text'))[0].args.text,corrected);
  const downloadPromise = page.waitForEvent('download');
  await button('Exportar TXT').click();
  const download = await downloadPromise;
  assert.equal(download.suggestedFilename(),'Reunión de producto.txt');
  assert.equal(await readFile(await download.path(),'utf8'),corrected);
  await button('Guardar cambios').click();
  await button('Guardado').waitFor();
  assert.equal((await recorded('save_transcript'))[0].args.text,corrected);
  await button('Cerrar editor').click();
  const transcript = page.getByRole('region',{name:'Texto transcripto'});
  assert.ok(await transcript.evaluate(element => {
    element.scrollTop = element.scrollHeight;
    return element.scrollTop > 0;
  }),'Long results remain scrollable in reading mode');
  await button('Abrir transcripción').click();
  const dialog = page.getByRole('dialog',{name:'Transcripción',exact:true});
  await dialog.waitFor();
  assert.equal(await dialog.getByRole('textbox',{name:'Texto de transcripción'}).inputValue(),corrected);
  assert.equal(await page.locator('.wr06').getAttribute('data-page'),'history');
  await button('Cerrar transcripción').click();

  await page.evaluate(() => window.emitNative('file-import-open',null,'main'));
  await expectSelected();
  await button('Otro archivo').click();
  await title('Arrastrá un archivo acá').waitFor();
  await waitForCalls('plugin:event|listen',8);
  const corruptPath = 'D:\\Audio\\Entrevista — mayo.mp3';
  await drag('enter',[corruptPath]);
  await title('Soltá el archivo acá').waitFor();
  await drag('over',[corruptPath],false);
  await title('Arrastrá un archivo acá').waitFor();
  await drag('drop',[corruptPath],false);
  assert.equal((await recorded('transcribe_file')).length,1);
  await drag('drop',[corruptPath,'D:\\Audio\\otra.wav']);
  await page.getByRole('alert').getByText('Elegí o arrastrá un archivo por vez.').waitFor();
  await drag('drop',[corruptPath]);
  await waitForCalls('transcribe_file',2);
  await page.evaluate(() => window.failImport('No se pudo leer el audio de ese archivo'));
  await page.getByRole('alert').getByText('No se pudo leer el audio de ese archivo').waitFor();
  await screenshot('04-error');
  await button('Reintentar').click();
  await waitForCalls('transcribe_file',3);
  assert.equal((await recorded('transcribe_file'))[2].args.path,corruptPath);
  await page.evaluate(() => window.finishImport('La entrevista se pudo recuperar.'));
  await title('Transcripción lista').waitFor();
  await recent.getByRole('button',{name:/Entrevista/}).waitFor();
  assert.equal(await recent.getByText('Este dictado',{exact:false}).count(),0);

  await page.reload({timeout:90000});
  await title('Whisperra').waitFor();
  await entry.click();
  await expectSelected();
  await recent.getByRole('button',{name:/Entrevista/}).waitFor();
  assert.equal(await recent.getByRole('listitem').count(),2,'Only identified file imports survive reload in the recent list');
  assert.ok((await sidebar.boundingBox()).width<65);
  assert.equal(await entry.getAttribute('aria-current'),'page');
  await page.setViewportSize({width:620,height:520});
  await page.emulateMedia({reducedMotion:'reduce'});
  assert.ok((await sidebar.boundingBox()).width<65);
  assert.ok(await main.evaluate(element => element.scrollWidth <= element.clientWidth + 1),'The section fits the minimum main window width');
  assert.equal(await workspace.locator('.file-tool-view').evaluate(element => getComputedStyle(element).transitionDuration),'0s');
  await drag('enter',[demoDrag]);
  await title('Soltá el archivo acá').waitFor();
  assert.equal(await workspace.locator('.file-drop-ticket').evaluate(element => getComputedStyle(element).transitionDuration),'0s');
  await drag('leave',[]);
  await recent.getByRole('button',{name:/Reunión de producto/}).click();
  await dialog.waitFor();
  assert.equal(await dialog.getByRole('textbox',{name:'Texto de transcripción'}).inputValue(),corrected);

  const tray = await browser.newPage();
  await tray.addInitScript({content:'(' + installNativeMock.toString() + ')({windowLabel:"tray-menu"}); (' + function () {
    const invoke = window.__TAURI_INTERNALS__.invoke;
    window.__TAURI_INTERNALS__.invoke = async (command,args) => {
      if (command === 'tray_menu_state') return {
        version:'0.3.0',phase:'idle',videoBusy:false,update:null,theme:'plum',background:'',
        shortcuts:{recorder:[],video:[],capture:[],library:[]},
      };
      return invoke(command,args);
    };
  }.toString() + ')();'});
  await tray.goto(base + '/tray-menu.html',{timeout:90000});
  await tray.getByRole('button',{name:'Transcribir archivo…',exact:true}).click();
  assert.ok(await tray.evaluate(() => window.calls.some(call => call.command === 'tray_menu_action' && call.args.action === 'import')));
  await tray.close();
  console.log('PASS: lazy sidebar import, tray route, native picker and scaled file drag, real pending state, retry, edit/copy/TXT/save, linked history and persistent recents.');
} finally {
  await browser.close();
  await server?.close();
}
