import { test } from 'node:test';
import assert from 'node:assert/strict';
import { expect } from '@playwright/test';
import { componentPage } from './devices.test.mjs';

const snapshot = (text, revision = 1, id = 'one') => ({
  type:'snapshot', session_id:id, run_id:null, revision, busy:false, cancel_requested:false,
  phase:null, blocked_reason:null, live:{current:null,interrupted:null}, queued:[], plan:null,
  messages:[{id:'message',role:'user',parts:[{type:'text',text}]}],
});

async function conversation(t, sidebar = false) {
  const fixture = await componentPage('ChatConversation', {
    conversation:{id:'one', title:'Chat', busy:false, subagent:true},
    draftState:{text:'', files:[], missingFiles:[], revision:0}, blocked:false, active:true, browserSidebar:sidebar,
  });
  t.after(() => fixture.browser.close());
  await fixture.page.evaluate(() => {
    app.component('ChatItem',{props:['message'],setup:p=>()=>VueForTests.h('article',p.message.parts[0].text)});
  });
  return fixture;
}

test('a healthy first SSE snapshot opens chat without a duplicate run request', async t => {
  const {page,mount} = await conversation(t);
  const calls = [];
  page.on('request',request=>{
    if(/\/sessions\/one\/(run|events)$/.test(request.url())) calls.push(request.url().split('/').at(-1));
  });
  await page.route('**/sessions/one/run',route=>route.fulfill({json:snapshot('From run')}));
  await page.route('**/sessions/one/events',route=>route.fulfill({
    contentType:'text/event-stream', body:`data: ${JSON.stringify(snapshot('From stream',2))}\n\n`,
  }));
  // Keep the stream open after delivering the first frame; EOF is tested separately.
  await page.evaluate(() => {
    const fetchOriginal=window.fetch;
    window.fetch=async (url,init)=>{
      const response=await fetchOriginal(url,init);
      if(!url.endsWith('/events')) return response;
      window.streamSignal=init.signal;
      const frame=new Uint8Array(await response.arrayBuffer());
      return new Response(new ReadableStream({start(stream){
        stream.enqueue(frame);
        init.signal.addEventListener('abort',()=>stream.error(init.signal.reason),{once:true});
      }}));
    };
  });
  await page.clock.install();
  await mount();
  await expect(page.locator('article')).toHaveText('From stream');
  await page.clock.fastForward(3000);
  assert.deepEqual(calls,['events']);
  await page.evaluate(() => {
    Object.defineProperty(document,'visibilityState',{configurable:true,value:'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
  });
  assert.equal(await page.evaluate(()=>window.streamSignal.aborted),true);
});

test('a dropped stream refreshes canonical history and reconnects', async t => {
  const {page,mount} = await conversation(t);
  const calls = [];
  await page.route('**/sessions/one/run',route=>{calls.push('run');return route.fulfill({json:snapshot('Recovered history',2)})});
  await page.route('**/sessions/one/events',async route=>{
    calls.push('events');
    if(calls.length===1) return route.fulfill({
      contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot('First frame'))}\n\n`,
    });
    await route.abort();
  });
  await mount();
  await expect(page.locator('article')).toHaveText('Recovered history');
  await expect.poll(()=>calls.slice(0,3)).toEqual(['events','run','events']);
});

for (const unavailable of [false,true]) test(`chat falls back to run when SSE ${unavailable?'is unavailable':'stalls at startup'}`, async t => {
  const {page,mount} = await conversation(t,!unavailable);
  const calls = [];
  let current=snapshot('Initial fallback');
  let release;
  const wait=new Promise(resolve=>{release=resolve});
  t.after(release);
  await page.route('**/sessions/one/run',route=>{calls.push('run');return route.fulfill({json:current})});
  await page.route('**/sessions/one/events',async route=>{
    calls.push('events');
    if(unavailable) return route.fulfill({status:404});
    await wait;
    await route.abort().catch(()=>{});
  });
  await mount();
  await expect(page.locator('article')).toHaveText('Initial fallback');
  assert.deepEqual(calls.slice(0,2),['events','run']);
  if(unavailable) return;
  await page.evaluate(() => {
    Object.defineProperty(document,'visibilityState',{configurable:true,value:'hidden'});
    document.dispatchEvent(new Event('visibilitychange'));
    window.dispatchEvent(new Event('blur'));
  });
  current=snapshot('Canonical state after return',2);
  await page.evaluate(() => {
    Object.defineProperty(document,'visibilityState',{configurable:true,value:'visible'});
    document.dispatchEvent(new Event('visibilitychange'));
    window.dispatchEvent(new Event('focus'));
  });
  await expect(page.locator('article')).toHaveText('Canonical state after return');
  assert.equal(calls.filter(value=>value==='run').length,2);
});

test('a canonical 404 after SSE failure removes the conversation', async t => {
  const {page,mount} = await conversation(t);
  await page.route('**/sessions/one/{events,run}',route=>route.fulfill({status:404}));
  await page.evaluate(()=>{props.onRemoved=()=>{window.wasRemoved=true}});
  await mount();
  await expect.poll(()=>page.evaluate(()=>window.wasRemoved)).toBe(true);
});

test('warm sidebar, version and history navigation swap only to the latest authorized snapshot', async t => {
  const {page,browser,mount}=await componentPage('ChatDashboard');
  t.after(()=>browser.close());
  const sessions=['one','two','three','missing'].map(id=>({id,title:id,busy:false,unread:false,updated_at:null}));
  const runs=[];
  const reads=[];
  const pending=new Map();
  let edit;
  await page.route('**/api/profile',route=>route.fulfill({json:{owner:false}}));
  await page.route('**/api/chat/sessions?*',route=>route.fulfill({json:sessions}));
  await page.route('**/api/chat/activity',route=>route.fulfill({json:{busy:false,unread:false}}));
  await page.route('**/sessions/*/select',route=>route.fulfill({status:204}));
  await page.route('**/sessions/branch',route=>route.fulfill({json:{...sessions[0],id:'branch',root_id:'one'}}));
  await page.route('**/sessions/*/messages/*/edit',route=>{edit=route});
  await page.route('**/sessions/*/read',route=>{
    reads.push([route.request().url().split('/').at(-2),route.request().postDataJSON().revision]);
    return route.fulfill({status:204});
  });
  await page.route('**/sessions/*/run',async route=>{
    const id=route.request().url().split('/').at(-2);
    runs.push(id);
    const result=await new Promise(resolve=>pending.set(id,resolve));
    await route.fulfill(result).catch(()=>{});
  });
  t.after(()=>{for(const respond of pending.values()) respond({status:404})});
  await page.evaluate(()=>{
    history.replaceState(null,'','/nested/app/chat/one');
    sessionStorage.setItem('kodrik.draft.one',JSON.stringify({text:'Draft one'}));
    sessionStorage.setItem('kodrik.draft.three',JSON.stringify({text:'Draft three'}));
    window.useColorMode=()=>({value:'light'});
    window.useHead=()=>{};
    window.EventSource=class {
      constructor() {setTimeout(()=>this.onmessage?.({data:JSON.stringify({activity:{busy:false,unread:false}})}),0)}
      close() {}
    };
    const {h}=VueForTests;
    for(const name of ['UDashboardGroup','UDashboardPanel','UDashboardSidebar']) {
      app.component(name,{setup:(_,{slots})=>()=>h('div',[slots.header?.(),slots.default?.(),slots.body?.()])});
    }
    app.component('UChatPrompt',{props:['modelValue'],setup:p=>()=>h('textarea',{value:p.modelValue})});
    app.component('ChatItem',{props:['message'],emits:['version','edit'],setup:(p,{emit})=>()=>h('article',[
      p.message.parts[0].text,...(p.message.versions??[]).map(id=>h('button',{onClick:()=>emit('version',id)},`Version ${id}`)),
      ...(p.message.canEdit?[h('button',{onClick:()=>emit('edit','Edited')},'Edit message')]:[]),
    ])});
    const fetchOriginal=window.fetch;
    window.fetch=(url,init)=>{
      if(!url.endsWith('/events')) return fetchOriginal(url,init);
      const id=url.split('/').at(-2);
      return Promise.resolve(new Response(new ReadableStream({start(stream){
        // After handoff the same revision must not replace the prefetched transcript.
        const view={type:'snapshot',session_id:id,revision:1,busy:false,live:{},queued:[],messages:[{
          id:'message',role:'user',parts:[{type:'text',text:id==='one'?'Transcript one':'Duplicate stream frame'}],
          versions:id==='one'?['branch']:[],canEdit:id==='one',
        }]};
        stream.enqueue(new TextEncoder().encode(`data: ${JSON.stringify(view)}\n\n`));
        init.signal.addEventListener('abort',()=>stream.error(init.signal.reason),{once:true});
      }})));
    };
    window.historyFrames=[];
    new MutationObserver(()=>{
      const view=document.querySelector('[aria-label="Conversation with Kodrik"]');
      if(view) historyFrames.push([view.querySelector('article')?.firstChild?.textContent,view.textContent.includes('Loading history…')]);
    }).observe(document.querySelector('#app'),{subtree:true,childList:true,characterData:true});
  });
  const row=id=>page.locator(`[data-conversation-id="${id}"]`);
  const transcript=page.locator('article');
  const draft=page.locator('textarea');
  const respond=async (id,result)=>{
    await expect.poll(()=>pending.has(id)).toBe(true);
    pending.get(id)(result);
    pending.delete(id);
  };
  const frame=(id,text)=>({json:{...snapshot(text,1,id),read_revision:`revision-${id}`}});
  await mount();
  await expect(transcript).toContainText('Transcript one');
  await expect(draft).toHaveValue('Draft one');
  await page.evaluate(()=>{historyFrames.length=0;history.pushState(null,'','/nested/app/chat/one')});
  await page.getByRole('button',{name:'Edit message'}).click();
  await expect.poll(()=>edit?.request().url()).toMatch(/\/sessions\/one\/messages\/message\/edit$/);
  await page.getByRole('button',{name:'Version branch'}).click();
  await expect.poll(()=>pending.has('branch')).toBe(true);
  await expect(transcript).toContainText('Transcript one');
  await expect(page).toHaveURL(/\/chat\/one$/);
  await row('two').click();
  await expect.poll(()=>pending.has('two')).toBe(true);
  await row('three').click();
  await expect.poll(()=>pending.has('three')).toBe(true);
  // An edit started on the old transcript must not steal the newer navigation.
  await edit.fulfill({json:{id:'edited'}});
  await respond('three',frame('three','Transcript three'));
  await expect(transcript).toHaveText('Transcript three');
  await expect(draft).toHaveValue('Draft three');
  await expect(page).toHaveURL(/\/chat\/three$/);
  await respond('two',frame('two','Stale sidebar response'));
  await respond('branch',frame('branch','Stale version response'));
  await expect.poll(()=>reads).toEqual([['three','revision-three']]);
  await row('missing').click();
  await respond('missing',{status:404});
  await expect(page.getByRole('alert')).toContainText('Conversation was deleted or could not be found');
  await expect(transcript).toHaveText('Transcript three');
  await expect(page).toHaveURL(/\/chat\/three$/);
  await page.evaluate(()=>history.back());
  await expect.poll(()=>pending.has('one')).toBe(true);
  await expect(transcript).toHaveText('Transcript three');
  const restored=frame('one','Transcript one');
  restored.json.messages[0].versions=['branch'];
  await respond('one',restored);
  await expect(transcript).toContainText('Transcript one');
  await expect(draft).toHaveValue('Draft one');
  await page.getByRole('button',{name:'Version branch'}).click();
  await respond('branch',frame('branch','Transcript branch'));
  await expect(transcript).toHaveText('Transcript branch');
  await expect(draft).toHaveValue('');
  await expect(page).toHaveURL(/\/chat\/branch$/);
  const frames=await page.evaluate(()=>historyFrames);
  assert.ok(frames.length>0);
  assert.ok(frames.every(([text,loading])=>!loading && ['Transcript one','Transcript three','Transcript branch'].includes(text)),JSON.stringify(frames));
  assert.deepEqual(runs,['branch','two','three','missing','one','branch']);
  await page.getByRole('button',{name:'New conversation',exact:true}).click();
  await expect(page).toHaveURL('https://kodrik.test/nested/app/legacy');
});

test('model pickers share pending and recent catalogs across remounts, without caching failures', async t => {
  const {page,browser,mount}=await componentPage('ChatModelPicker',{disabled:false});
  t.after(()=>browser.close());
  let calls=0;
  let release;
  const wait=new Promise(resolve=>{release=resolve});
  t.after(release);
  await page.route('**/api/chat/models',async route=>{
    calls++;
    if(calls===1) {await wait;return route.fulfill({status:503})}
    return route.fulfill({json:{models:['fast'],default_model:calls===2?'alpha':'beta'}});
  });
  await page.evaluate(()=>{
    const {h}=VueForTests;
    const render=app._component.render;
    props.instances=[1,2];
    app._component.render=()=>h('div',props.instances.map(key=>{
      const picker=render();
      return h(picker.type,{disabled:false,key});
    }));
    app.component('UPopover',{setup:(_,{slots})=>()=>h('div',[slots.default?.(),slots.content?.()])});
  });
  await mount();
  const triggers=page.getByRole('button',{name:'Conversation model',exact:true});
  await expect(triggers).toHaveCount(2);
  await expect.poll(()=>calls).toBe(1);
  assert.deepEqual(await triggers.allTextContents(),['Auto','Auto']);
  release();
  await expect(page.getByRole('alert')).toHaveCount(2);
  await page.evaluate(()=>{props.instances=[3]});
  await expect(triggers).toHaveAttribute('title','Auto · alpha');
  await page.evaluate(()=>{props.instances=[4]});
  await expect(triggers).toHaveAttribute('title','Auto · alpha');
  assert.equal(calls,2);
  await page.evaluate(()=>{const now=Date.now();Date.now=()=>now+10*60_000;props.instances=[5]});
  await expect(triggers).toHaveAttribute('title','Auto · beta');
  assert.equal(calls,3);
});

test('nonblocking questions stay available while busy and submit the selected question', async t => {
  const {page,mount} = await conversation(t);
  let current = {...snapshot('Working'), busy:true, async_questions:[
    {id:'first', prompt:'First question?', options:['A','B']},
    {id:'second', prompt:'Second question?', options:['North','South']},
  ]};
  const calls = [];
  await page.route('**/sessions/one/events', route=>route.fulfill({status:404}));
  await page.route('**/sessions/one/run', route=>route.fulfill({json:current}));
  await page.route('**/sessions/one/questions/*', route=>{
    calls.push([route.request().url().split('/').at(-1),route.request().postDataJSON()]);
    current = {...current, revision:2, async_questions:current.async_questions.slice(0,1)};
    return route.fulfill({status:202});
  });
  await mount();
  await expect(page.getByText('First question?',{exact:true})).toBeVisible();
  await page.getByRole('button',{name:'Next question'}).click();
  await expect(page.getByText('Question 2 of 2',{exact:true})).toBeVisible();
  await page.getByRole('button',{name:'South',exact:true}).click();
  await expect(page.getByText('First question?',{exact:true})).toBeVisible();
  assert.deepEqual(calls,[['second',{kind:'choice',index:1}]]);
});
