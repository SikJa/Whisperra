// The Inicio cards share one row; none may spill over its neighbours at any window size.
import assert from 'node:assert/strict';
import {createServer} from 'vite';
import {launchSilentBrowser} from './tests/silent-browser.mjs';
import {installNativeMock} from './tests/native-mock.mjs';
const server=process.env.WHISPERA_TEST_URL?null:await createServer({server:{host:'127.0.0.1',port:0}});
await server?.listen();
const browser=await launchSilentBrowser();
try{
  const page=await browser.newPage({viewport:{width:900,height:720}});
  await page.addInitScript(installNativeMock,{});
  const url=process.env.WHISPERA_TEST_URL||`http://127.0.0.1:${server.httpServer.address().port}`;
  await page.goto(url);
  const problems=[];
  for(const artwork of ['pill','original','metallic']){
    await page.setViewportSize({width:900,height:720});
    for(let i=0;i<3&&!await page.locator(`.q-folder-stage[data-artwork=${artwork}]`).count();i++)
      await page.getByRole('button',{name:'Modelo siguiente'}).click();
    await page.locator(`.q-folder-stage[data-artwork=${artwork}]`).waitFor();
    for(const [width,height] of [[620,520],[791,620],[820,680],[900,720],[1000,720],[1100,720],[1366,729],[1920,1040]]){
      await page.setViewportSize({width,height});
      await page.waitForTimeout(250);
      const found=await page.evaluate(()=>{
        const box=e=>e.getBoundingClientRect(),out=[];
        const card=box(document.querySelector('.q-folder'));
        for(const e of document.querySelectorAll('.q-folder .q-carousel>*,.q-folder .q-folder-detail>*')){
          const r=box(e);
          if(r.left<card.left-.5||r.right>card.right+.5)out.push(`${e.getAttribute('aria-label')||e.className||e.tagName} ${Math.round(Math.max(card.left-r.left,r.right-card.right))}px outside`);
        }
        for(const e of document.querySelectorAll('.q-keys label'))if(e.scrollWidth>e.clientWidth+1)out.push(`label "${e.textContent}" cut by ${e.scrollWidth-e.clientWidth}px`);
        return out;
      });
      problems.push(...found.map(text=>`${artwork} ${width}x${height}: ${text}`));
      if(process.env.HOME_SHOTS)await page.screenshot({path:`${process.env.HOME_SHOTS}/${artwork}-${width}.png`});
    }
  }
  assert.deepEqual(problems,[]);
  console.log('PASS: Inicio cards keep their controls and labels inside at every window size.');
}finally{await browser.close();await server?.close();}
