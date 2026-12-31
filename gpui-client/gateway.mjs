import {createRequire} from 'node:module';
import assert from 'node:assert/strict';
const {chromium}=createRequire(new URL('../web/package.json',import.meta.url))('playwright');
const browser=await chromium.launch({channel:'chrome'});
const url=new URL(process.argv[2]);
assert.equal(url.hostname,'127.0.0.1');
const p=await browser.newPage({viewport:{width:375,height:760}});
p.setDefaultTimeout(10000);
const errors=[];p.on('pageerror',e=>errors.push(e.message));
try{
 await p.goto(url.href);
 const input=p.locator('#msg');
 await p.locator('article').getByText('Synthetic greeting',{exact:true}).waitFor();
 const count=await p.locator('article p').count();
 const text=`Проверка ${crypto.randomUUID()}`;
 let posts=0,checked=false;
 await p.route('**/api/chat/send',async route=>{
  posts++;
  const response=await route.fetch();
  if(!response.ok())return route.fulfill({response});
  await route.abort();
 });
 p.on('response',r=>{if(r.url().includes('/requests/')&&r.ok())checked=true});
 await input.fill(text);await input.press('Enter');
 await p.waitForFunction(()=>document.querySelector('article[aria-busy=true] p:last-child')?.textContent.startsWith('Synthetic local')&&!document.querySelector('#msg').value);
 assert.ok(checked);
 await p.reload();
 await p.locator('article[aria-busy=true] p:last-child').waitFor();
 await p.locator('article[aria-busy=false] p:last-child').waitFor();
 assert.match(await p.locator('article p').last().innerText(),/reconnect testing\./);
 assert.equal(await p.locator('article p').count(),count+1);
 assert.equal(await p.getByText(text,{exact:true}).count(),1);
 assert.equal(posts,1);assert.deepEqual(errors,[]);
 await p.unroute('**/api/chat/send');
 await input.fill('Останови этот ответ');await input.press('Enter');
 await p.waitForFunction(()=>document.querySelector('article[aria-busy=true] p:last-child')?.textContent.startsWith('Synthetic local'));
 const stop=p.getByRole('button',{name:'Остановить ответ'});
 await stop.waitFor({timeout:1500});
 const accepted=p.waitForResponse(r=>r.url().endsWith('/stop'));
 await stop.click();
 assert.equal((await accepted).status(),202);
 await p.locator('article[aria-busy=false]').waitFor();
 const view=await p.evaluate(async id=>(await fetch(`/api/chat/sessions/${id}/run`)).json(),url.searchParams.get('id'));
 assert.equal(view.phase,'Cancelled');
 await p.screenshot({path:'target/gateway.png'});
 console.log('Gateway: lost ack, stream, reload, single delivery OK');
}catch(e){console.error(await p.locator('body').innerText(),errors);throw e}
finally{await browser.close()}
