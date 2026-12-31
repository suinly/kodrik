import {createRequire} from 'node:module';
import assert from 'node:assert/strict';
const {chromium}=createRequire(new URL('../web/package.json',import.meta.url))('playwright');
const browser=await chromium.launch({channel:'chrome'});
console.log(browser.version());
try {
 const p=await browser.newPage({viewport:{width:375,height:760}});
 const errors=[];p.on('pageerror',e=>errors.push(e.message));
 p.setDefaultTimeout(9000);
 const id=crypto.randomUUID(),base=`/api/chat/sessions/${id}`;
 const url=new URL(`http://127.0.0.1:8768/?horizon=1&id=${id}`);
 const message=(role,text)=>({role,parts:[{type:'text',text}]});
 const messages=[message('assistant','Synthetic local response')];
 let stream,posts=0,owner=true,done=false;
 await p.route('**/api/**',route=>{
  const req=route.request(),path=new URL(req.url()).pathname;
  if(path==='/api/profile')return route.fulfill({json:{owner}});
  if(path===base)return route.fulfill({json:{id,subagent:false,webhook:null}});
  if(path==='/api/chat/send'){
   const {request_id,text}=req.postDataJSON();posts++;
   messages.push(message('user',text));
   return route.fulfill({json:{request_id,status:'Running'}});
  }
  if(path===base+'/run')return route.fulfill({json:{type:'snapshot',session_id:id,revision:1+posts+Number(done),messages,
   busy:!!posts&&!done,live:posts&&!done?{current:{text:'Synthetic'}}:null}});
  if(path===base+'/events'){stream=route;return;}
  return route.abort();
 });
 await p.goto(url.origin+'/?horizon=1');
 await p.waitForFunction(()=>document.querySelector('#status').textContent.includes('Проверьте ссылку'));
 assert.equal(await p.locator('#msg').isDisabled(),true);
 assert.equal(await p.locator('article').innerText(),'');
 {
  await p.goto(url.href);
  await p.locator('article').getByText(/Synthetic local response/).waitFor();
  const input=p.locator('#msg');
  await input.fill('Live test');await input.press('Enter');
  await p.locator('article').getByText('Live test',{exact:true}).waitFor();
  await p.waitForFunction(()=>document.querySelector('article').lastElementChild.textContent.startsWith('Synthetic') && document.querySelector('article').getAttribute('aria-busy')==='true');
  done=true;messages.push(message('assistant','Synthetic finished'));
  await p.reload();
  await p.waitForFunction(()=>document.querySelectorAll('article p').length===2 && document.querySelector('article').getAttribute('aria-busy')==='false');
  assert.equal(await p.getByText('Live test',{exact:true}).count(),1);
  await p.screenshot({path:'target/live.png'});
 }
 assert.equal(posts,1);
 owner=false;await stream.abort();
 await p.waitForFunction(()=>document.querySelector('#msg').disabled&&!document.querySelector('article').children.length);
 assert.deepEqual(errors,[]);
 console.log('mock gateway: send, reload, access revocation ok');
}finally{await browser.close()}
