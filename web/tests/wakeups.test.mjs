import {test} from 'node:test';
import assert from 'node:assert/strict';
import {build} from 'esbuild';
import {fileURLToPath} from 'node:url';
import {chromium,expect} from '@playwright/test';
import {componentPage} from './devices.test.mjs';

const root=fileURLToPath(new URL('../',import.meta.url));
async function wakeupsPage() {
  const result=await build({stdin:{contents:`import {createApp,ref} from 'vue';import {useWakeups} from './app/utils/wakeups';window.active=ref(false);window.app=createApp({setup(){window.manager=useWakeups(active);return ()=>null}});app.mount('#app');`,resolveDir:root},bundle:true,write:false,format:'iife'});
  const browser=await chromium.launch({headless:true});
  const page=await browser.newPage();
  await page.route('https://kodrik.test/**',r=>r.fulfill({contentType:'text/html',body:'<script id="kodrik-config" type="application/json">{"prefix":"/nested/"}</script><div id="app"></div>'}));
  await page.goto('https://kodrik.test/nested/app/wakeups');
  await page.clock.install();
  await page.addScriptTag({content:result.outputFiles[0].text});
  return {page,browser};
}
const item={id:'one',instruction:'Check build',due_at:'2026-11-13T12:00:00Z',status:'pending',source_session:'source/one',message:null,last_error:null};

test('conversation list shows only the nearest pending wakeup and updates after cancellation',async t=>{
  const {page,browser,mount}=await componentPage('ChatDashboard',{},'en');
  t.after(()=>browser.close());
  const sessions=[{id:'current-version',root_id:'root',title:'With wakeups'},{id:'other',title:'Without wakeups'}]
    .map(session=>({...session,updated_at:'2026-11-12T12:00:00Z',busy:false,unread:false}));
  const near={...item,id:'near',source_session:'old-version',source_root_id:'root'};
  const far={...near,id:'far',due_at:'2026-12-13T12:00:00Z'};
  const done={...near,id:'done',due_at:'2026-11-10T12:00:00Z',status:'completed'};
  let items=[far,done,near];
  const calls=[];
  await page.route('**/api/profile',r=>r.fulfill({json:{owner:true}}));
  await page.route('**/api/chat/sessions?*',r=>r.fulfill({json:sessions}));
  await page.route('**/api/chat/activity',r=>r.fulfill({json:{busy:false,unread:false}}));
  await page.route('**/api/wakeups**',r=>{calls.push(r.request().url());return r.fulfill({json:items});});
  await page.evaluate(()=>{
    history.replaceState(null,'','/nested/app/chat');
    window.useColorMode=()=>({value:'light'});
    window.useHead=()=>{};
    window.EventSource=class {close() {}};
    for(const name of ['UDashboardGroup','UDashboardPanel','UDashboardSidebar']) {
      app.component(name,{setup:(_,{slots})=>()=>h('div',[slots.header?.(),slots.default?.(),slots.body?.()])});
    }
    app.component('UIcon',{props:['name'],setup:p=>()=>h('span',{'data-icon':p.name})});
  });
  await page.clock.install({time:new Date('2026-11-13T11:44:55Z')});
  await mount();
  const row=page.locator('[data-conversation-id="current-version"]');
  const date=row.locator(`time[datetime="${sessions[0].updated_at}"]`);
  const countdown=row.locator(`time:not([datetime="${sessions[0].updated_at}"])`);
  await expect(countdown).toHaveAttribute('datetime',near.due_at);
  await expect(countdown).toHaveText('in 15 min.');
  assert.ok(await date.evaluate(el=>el.parentElement.querySelector('[data-icon="i-lucide-alarm-clock"]')!==null));
  await expect(row.locator('[data-icon="i-lucide-alarm-clock"]')).toHaveCount(1);
  await expect(row).toHaveAccessibleName(/Next wakeup: in 15 min\./);
  await expect(page.locator('[data-conversation-id="other"] time')).toHaveCount(1);
  await page.clock.runFor(10000);
  await expect(countdown).toHaveText('in 14 min.');
  await expect(date).toBeVisible();
  items=[far,done,{...near,status:'cancelled'}];
  await page.clock.runFor(3000);
  await expect(countdown).toHaveAttribute('datetime',far.due_at);
  await expect(countdown).toHaveText('in 30 days');
  items=[done,{...far,status:'running'}];
  await page.clock.runFor(3000);
  await expect(countdown).toHaveCount(0);
  assert.ok(calls.every(url=>url.endsWith('/api/wakeups')));
});

test('wakeups poll GET only while active, switch selection safely and stop on unmount',async()=>{
  const {page,browser}=await wakeupsPage();
  try {
    const calls=[];let first;
    await page.route('**/api/wakeups**',async r=>{
      calls.push({url:r.request().url(),method:r.request().method()});
      if(r.request().url().endsWith('/one/events')) {first=r;return}
      return r.fulfill({json:r.request().url().endsWith('/events')?{messages:[],busy:true,live:{current:{text:'New progress'}}}:[item]});
    });
    await page.clock.runFor(6000);
    assert.equal(calls.length,0);
    await page.evaluate(()=>{active.value=true;manager.choose('one')});
    await expect.poll(()=>calls.length).toBe(2);
    await page.evaluate(()=>manager.choose('two'));
    await expect.poll(()=>page.evaluate(()=>manager.events?.live?.current?.text)).toBe('New progress');
    await first.fulfill({json:{messages:[],busy:false,live:{current:{text:'Stale progress'}}}}).catch(()=>{});
    assert.equal(await page.evaluate(()=>manager.events.live.current.text),'New progress');
    await page.clock.runFor(3000);
    await expect.poll(()=>calls.length).toBe(5);
    await page.evaluate(()=>active.value=false);
    const stopped=calls.length;
    await page.clock.runFor(9000);
    assert.equal(calls.length,stopped);
    await page.evaluate(()=>active.value=true);
    await expect.poll(()=>calls.length).toBe(stopped+2);
    await page.evaluate(()=>app.unmount());
    const unmounted=calls.length;
    await page.clock.runFor(9000);
    assert.equal(calls.length,unmounted);
    assert.ok(calls.every(c=>c.method==='GET' && c.url.includes('/nested/api/wakeups')));
  } finally {await browser.close()}
});

test('wakeups keep errors visible and recover on next poll',async()=>{
  const {page,browser}=await wakeupsPage();
  try {
    let failed=true;
    await page.route('**/api/wakeups**',r=>r.fulfill(failed?{status:503}:{json:r.request().url().endsWith('/events')?{messages:[],busy:false}:[item]}));
    await page.evaluate(()=>{active.value=true;manager.choose('one')});
    await expect.poll(()=>page.evaluate(()=>!!manager.error && !!manager.eventsError)).toBe(true);
    failed=false;
    await page.clock.runFor(3000);
    await expect.poll(()=>page.evaluate(()=>manager.items.length)).toBe(1);
    await expect.poll(()=>page.evaluate(()=>[manager.error,manager.eventsError])).toEqual(['','']);
  } finally {await browser.close()}
});

test('read-only wakeup card escapes errors, links only source, renders messages and live progress',async()=>{
  const manager={items:[item],selected:'one',current:{...item,last_error:'<b>Oops</b>',message:'Result'},loading:false,error:'',eventsError:'',eventsLoading:false,events:{messages:[{id:'event',role:'assistant',parts:[{type:'text',text:'Saved answer'}]}],busy:true,live:{current:{text:'Live progress'}},blocked_reason:null,phase:{Parked:{reason:'Permission required'}},plan:{plan:[{step:'Verify build',status:'in_progress'}]}}};
  const {page,browser,mount}=await componentPage('WakeupsManager',{manager});
  try {
    await page.addScriptTag({content:`props.manager.dateFormat=new Intl.DateTimeFormat('en-US');app.component('UCard',{setup:(_,ctx)=>()=>VueForTests.h('article',ctx.slots.default?.())});app.component('ChatItem',{props:['message','actions','editable'],setup:p=>()=>VueForTests.h('div',{'data-actions':String(p.actions),'data-editable':String(p.editable)},p.message.parts.map(part=>part.text).join(''))});`});
    await mount();
    await expect(page.getByText('Check build',{exact:true})).toBeVisible();
    await expect(page.getByText('Saved answer',{exact:true})).toBeVisible();
    await expect(page.getByText('Live progress',{exact:true})).toBeVisible();
    await expect(page.getByText('<b>Oops</b>',{exact:true})).toBeVisible();
    await expect(page.getByText('Permission required',{exact:true})).toBeVisible();
    assert.deepEqual(await page.locator('[data-actions]').allTextContents(),['Saved answer','Live progress']);
    await page.screenshot({path:'/tmp/kodrik-wakeups-ui.png',fullPage:true});
    assert.equal(await page.locator('b').count(),0);
    await expect(page.getByRole('button',{name:'Source conversation'})).toHaveAttribute('to','/nested/app/chat/source%2Fone');
    assert.equal(await page.locator('[data-actions="false"][data-editable="false"]').count(),2);
    assert.equal(await page.getByRole('textbox').count(),0);
    assert.equal(await page.getByRole('button').count(),1);
  } finally {await browser.close()}
});

test('chat shows a literal scheduling event outside closed tool steps only in the source session',async()=>{
  const task='**Check build**\n<b>Do not render as HTML</b>';
  const wakeup={id:'one',text:task,due_at:item.due_at,source_session:'web:source',status:'completed'};
  const tool={type:'dynamic-tool',toolName:'wakeups',toolCallId:'create',state:'output-available',input:{action:'create'},output:{wakeup}};
  const message={id:'web:source:12',role:'assistant',parts:[tool]};
  const {page,browser,mount}=await componentPage('ChatItem',{message},'en');
  try {
    await page.addScriptTag({content:`
      app.component('UChatMessage',{setup:(_,ctx)=>()=>h('article',ctx.slots.content?.())});
      app.component('UIcon',{render:()=>null});
      app.component('ChatToolSteps',{props:['tools'],setup:p=>()=>h('details',[h('summary','Tool steps'),h('pre',JSON.stringify(p.tools[0].output))])});
    `});
    await mount();
    const event=page.getByText('Wakeup scheduled',{exact:false});
    const time=page.locator('article time');
    await expect(event).toBeVisible();
    await expect(time).toHaveAttribute('datetime',wakeup.due_at);
    const formatted=await page.evaluate(due=>new Intl.DateTimeFormat('en-US',{dateStyle:'short',timeStyle:'short'}).format(new Date(due)),wakeup.due_at);
    await expect(time).toHaveText(formatted);
    await page.clock.install({time:new Date('2026-11-13T11:59:54Z')});
    await page.evaluate(wakeup=>{props.wakeupsById=new Map([[wakeup.id,{...wakeup,status:'pending'}]])},wakeup);
    await expect(event).toHaveText(/in [56] sec\./);
    await page.clock.runFor(3000);
    await expect(event).toHaveText(/in [23] sec\./);
    await expect(time).toHaveText(formatted);
    const newDue='2026-11-13T12:15:00Z';
    await page.evaluate(({wakeup,newDue})=>{
      props.wakeupsById=new Map([[wakeup.id,{...wakeup,status:'pending',due_at:newDue}]]);
    },{wakeup,newDue});
    await expect(time).toHaveAttribute('datetime',newDue);
    await expect(event).toHaveText(/in 15 min\./);
    await page.evaluate(wakeup=>{props.wakeupsById=new Map([[wakeup.id,{...wakeup,status:'running'}]])},wakeup);
    await expect(event).not.toContainText(/in \d|Now/);
    const description=page.getByText(task,{exact:true});
    await expect(description).toBeVisible();
    assert.equal(await description.textContent(),task);
    await expect(page.locator('article b')).toHaveCount(0);
    await expect(page.locator('details pre')).toBeHidden();
    await page.getByText('Tool steps',{exact:true}).click();
    await expect(page.locator('details pre')).toHaveText(JSON.stringify(tool.output));

    const rejected=[
      {...message,id:'web:fork:12'},
      {...message,id:'web:source'},
      ...[
        {toolName:'reminders'},{state:'output-error'},{state:'input-available'},
        {input:{action:'list'}},{input:{action:'cancel'}},{input:{action:'reschedule'}},{input:'create'},
        {output:null},{output:{wakeups:[wakeup]}},
        ...[{id:123},{text:{task}},{due_at:42},{due_at:'not a date'},{source_session:null}]
          .map(fields=>({output:{wakeup:{...wakeup,...fields}}})),
      ].map(fields=>({...message,parts:[{...tool,...fields}]})),
    ];
    for (const other of rejected) {
      await page.evaluate(value=>{props.message=value},other);
      await expect(time).toHaveCount(0);
    }
    await page.evaluate(({message,wakeup})=>{
      props.message=message;
      props.wakeupsById=new Map([[wakeup.id,{...wakeup,source_session:'web:fork',completed_at:'2026-11-13T12:05:00Z'}]]);
    },{message,wakeup});
    await expect(event).toBeVisible();
    await page.evaluate(wakeup=>{props.wakeupsById=new Map([[wakeup.id,{...wakeup,completed_at:'2026-11-13T12:05:00Z'}]])},wakeup);
    await expect(page.getByText('Wakeup completed',{exact:false})).toBeVisible();
    await expect(time).toHaveAttribute('datetime','2026-11-13T12:05:00Z');
    await expect(page.getByText('Wakeup completed',{exact:false})).not.toContainText(/in \d|Now/);
    await page.evaluate(wakeup=>{props.wakeupsById=new Map([[wakeup.id,wakeup]])},wakeup);
    await expect(page.getByText('Wakeup completed',{exact:false})).toBeVisible();
    await expect(time).toHaveCount(0);
    await page.evaluate(wakeup=>{props.wakeupsById=new Map([[wakeup.id,{...wakeup,status:'cancelled'}]])},wakeup);
    await expect(page.getByText('Wakeup cancelled',{exact:true})).toBeVisible();
    await expect(time).toHaveCount(0);
  } finally {await browser.close()}
});
