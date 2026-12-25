import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { startFixture, stopFixture } from './fixture-process.mjs';
import { once } from 'node:events';
import { mkdtemp, rm, readFile, mkdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, expect } from '@playwright/test';

let server, base, cookie, storage;
async function start(listen) {
  const binary = process.env.CHAT_TEST_BINARY;
  const fixture = binary ? { command: binary, args: ['web::chat_tests::browser_fixture', '--ignored', '--nocapture'] } : {};
  ({ server, url: base } = await startFixture({ storage, listen, ...fixture }));
}
before(async () => {
  storage=await mkdtemp(join(tmpdir(),'kodrik-web-test-'));
  await start();
  const response = await fetch(new URL('auth/login', base), {
    method: 'POST', redirect: 'manual', headers: { Origin: new URL(base).origin },
    body: new URLSearchParams({ password: 'preview-password', return_to: new URL('app/chat', base).pathname }),
  });
  assert.equal(response.status, 303);
  cookie = response.headers.get('set-cookie').split(';')[0];
});
after(async () => {
  await stopFixture(server);
  if (storage) await rm(storage,{recursive:true,force:true});
});

async function request(path, body) {
  const response = await fetch(new URL(`api/chat/${path}`, base), {
    method: body === undefined ? 'GET' : 'POST',
    headers: { Cookie: cookie, Origin: new URL(base).origin, 'Content-Type': 'application/json' },
    ...(body === undefined ? {} : { body: JSON.stringify(body) }),
  });
  assert.ok(response.ok, `${path}: ${response.status} ${response.ok ? '' : await response.text()}`);
  return response;
}

async function pasteText(input,text) {
  await expect(input).toBeEditable();
  await input.focus();
  await input.evaluate((el,text)=>{
    document.dispatchEvent(new Event('selectionchange'));
    const data=new DataTransfer();data.setData('text/plain',text);
    el.dispatchEvent(new ClipboardEvent('paste',{clipboardData:data,bubbles:true,cancelable:true}));
  },text);
}

test('settings use the app sidebar on desktop and in the mobile drawer',{timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.route('**/api/gateway',route=>route.fulfill({json:{instance_id:'preview',pid:42,restart_available:true}}));
    await page.setViewportSize({width:1440,height:900});
    await page.goto(new URL('app/settings',base).href);
    const sidebar=page.getByRole('navigation',{name:'Раздел настроек',exact:true});
    const region=page.getByRole('region',{name:'Настройки',exact:true});
    await expect(region.getByRole('combobox',{name:'Раздел настроек'})).toBeHidden();
    await sidebar.getByRole('button',{name:'Шлюз',exact:true}).click();
    await expect(sidebar.getByRole('button',{name:'Шлюз',exact:true})).toHaveAttribute('aria-current','page');
    await expect(region.getByRole('button',{name:'Перезапустить шлюз',exact:true})).toBeEnabled();
    await page.setViewportSize({width:390,height:844});
    await page.getByRole('button',{name:'Настройки',exact:true}).click();
    await sidebar.getByRole('button',{name:'Конфигурация',exact:true}).click();
    await expect(sidebar).toBeHidden();
    await expect(region.getByRole('combobox',{name:'Раздел настроек'})).toHaveValue('config');
    await expect(region.getByRole('button',{name:'Показать полную конфигурацию'})).toBeVisible();
  } finally {await browser.close()}
});

test('reading workspace keeps all five section views usable in both themes',{timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    for (const [width,colorScheme] of [[1440,'light'],[390,'dark']]) {
      const page=await signedPage(browser,{viewport:{width,height:900},colorScheme});
      const views=[['pages','Страницы'],['wakeups','Пробуждения'],['webhooks','Вебхуки'],['profile','Личные данные'],['users','Статистика по аккаунтам']];
      for (const [route,heading] of views) {
        await page.goto(new URL(`app/${route}`,base).href);
        const panel=page.locator('.reading-workspace > .reading-panel');
        await expect(panel.getByRole('heading',{name:heading,level:2,exact:true})).toBeVisible();
        assert.ok(await panel.evaluate(panel=>{
          const sidebar=panel.parentElement.querySelector('.chat-sidebar');
          return panel.scrollWidth<=panel.clientWidth+1 && (!sidebar || getComputedStyle(sidebar).display==='none' || getComputedStyle(panel).backgroundColor!==getComputedStyle(sidebar).backgroundColor);
        }),`${route} at ${width}px`);
        if(process.env.KODRIK_WORKSPACE_PREVIEW) await page.screenshot({path:join(process.env.KODRIK_WORKSPACE_PREVIEW,`${route}-${width}.png`)});
      }
      await page.close();
    }
  } finally {await browser.close()}
});

test('owner opens the users report from the profile menu and can reload it',{timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/chat',base).href);
    await page.getByRole('button',{name:'Профиль',exact:true}).click();
    await page.getByRole('menuitem',{name:'Пользователи',exact:true}).click();
    await expect(page).toHaveURL(new URL('app/users',base).href);
    const table=page.getByRole('table',{name:'Статистика по аккаунтам'});
    await expect(table.getByRole('link',{name:'Владелец',exact:true})).toBeVisible();
    await expect(table.getByText('ID в Telegram: 7',{exact:true})).toBeVisible();
    await page.reload();
    await expect(table.getByRole('rowheader',{name:/Итого по списку/})).toBeVisible();
  } finally {await browser.close()}
});

for(const mobile of [false,true]) test(`users sidebar opens account details and supports direct reload (${mobile?'mobile':'desktop'})`,{timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.setViewportSize(mobile?{width:390,height:844}:{width:1280,height:900});
    const usersUrl=new URL('app/users',base);
    const memberUrl=new URL('app/users/7',base).href;
    await page.goto(new URL('app/chat',base).href);
    if(mobile) await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await page.getByRole('button',{name:'Пользователи',exact:true}).click();
    await expect(page).toHaveURL(usersUrl.href);
    const overview=page.getByRole('table',{name:'Статистика по аккаунтам'});
    await expect(overview).toBeVisible();
    if(mobile) await page.getByRole('button',{name:'Показать меню',exact:true}).click();
    const sidebar=page.getByRole('navigation',{name:'Пользователи',exact:true});
    const member=sidebar.locator(`a[href="${new URL(memberUrl).pathname}"]`);
    await expect(member).toBeVisible();
    await member.click();
    await expect(page).toHaveURL(memberUrl);
    const details=page.getByRole('region',{name:'Статистика аккаунта',exact:true});
    await expect(details.getByLabel('Дата начала',{exact:true})).toBeVisible();
    await expect(page.getByRole('heading',{name:'История запросов к моделям'})).toBeVisible();
    await page.reload();
    await expect(details.getByLabel('Дата начала',{exact:true})).toBeVisible();
    await page.getByRole('link',{name:'Все аккаунты',exact:true}).last().click();
    await expect(page).toHaveURL(usersUrl.href);
    await expect(overview).toBeVisible();
    await page.goBack();
    await expect(page).toHaveURL(memberUrl);
    await expect(details.getByLabel('Дата начала',{exact:true})).toBeVisible();
  } finally {await browser.close()}
});

test('the composer sends and edits text longer than 32 KiB without truncation',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const text='abcdefghij '.repeat(6500)+'конец';
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await pasteText(input,text);
    await input.press('Enter');
    const message=page.locator('.message[data-role="user"]');
    await expect(message).toContainText(text,{timeout:10000});
    await message.getByRole('button',{name:'Редактировать сообщение',exact:true}).click();
    const edit=page.getByRole('textbox',{name:'Редактирование сообщения',exact:true});
    await expect(edit).toHaveValue(text);
    await edit.evaluate(el=>el.setSelectionRange(el.value.length,el.value.length));
    await edit.press('!');
    await expect(edit).toHaveValue(`${text}!`);
    await page.getByRole('button',{name:'Сохранить и отправить',exact:true}).click();
    await expect(message).toContainText(`${text}!`);
  } finally {await browser.close()}
});

for (const action of ['button','command']) test(`new chat ${action} stays a draft until the first message`,{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const before=await(await request('sessions?limit=100')).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),created=[],sent=[];
    page.on('request',request=>{
      if(request.method()==='POST' && new URL(request.url()).pathname.endsWith('/api/chat/sessions')) created.push(request);
      if(request.method()==='POST' && new URL(request.url()).pathname.endsWith('/api/chat/send')) sent.push(request);
    });
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    if(action==='button') await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    else {await input.fill('/new');await input.press('Enter')}
    await expect(page).toHaveURL(new URL('app/chat',base).href);
    await expect(input).toBeFocused();
    await expect(input).toHaveText('');
    await expect(page.getByRole('heading',{name:'С чего начнём?',exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await input.fill('/new');await input.press('Enter');
    await expect(input).toHaveText('');
    assert.equal(created.length,0);assert.equal(sent.length,0);
    assert.deepEqual((await(await request('sessions?limit=100')).json()).map(s=>s.id),before.map(s=>s.id));
    await input.fill('Первое сообщение после нового чата');await input.press('Enter');
    await expect(page).toHaveURL(/\/app\/chat\/[^/]+$/);
    await expect(page.locator('.message').getByText('Первое сообщение после нового чата',{exact:true})).toHaveCount(1);
    assert.equal(created.length,1);assert.equal(sent.length,1);
  } finally {await browser.close()}
});

test('new chat applies the draft model before sending and preserves it across reload',{timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),actions=[];
    await page.route('**/api/chat/models',r=>r.fulfill({json:{models:['fast','smart'],default_model:'vendor/default'}}));
    await page.route('**/api/chat/sessions/*/model',r=>{actions.push(['model',r.request().postDataJSON()]);return r.fulfill({status:204})});
    page.on('request',r=>{
      if(r.method()==='POST' && new URL(r.url()).pathname.endsWith('/api/chat/sessions')) actions.push(['create']);
      if(r.method()==='POST' && new URL(r.url()).pathname.endsWith('/api/chat/send')) actions.push(['send']);
    });
    await page.goto(new URL('app/chat',base).href);
    const composer=page.locator('.chat-prompt');
    await composer.getByRole('button',{name:'Модель диалога',exact:true}).click();
    await page.getByRole('button',{name:'Умная',exact:true}).click();
    await expect(composer.getByRole('button',{name:'Модель диалога',exact:true})).toContainText('Умная');
    assert.deepEqual(actions,[]);
    await page.reload();
    await expect(composer.getByRole('button',{name:'Модель диалога',exact:true})).toContainText('Умная');
    await page.setViewportSize({width:320,height:720});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-model-composer.png',animations:'disabled'});
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await input.fill('Первое сообщение с выбранной моделью');await input.press('Enter');
    await expect.poll(()=>actions).toEqual([['create'],['model',{model:'smart'}],['send']]);
    await expect(page.locator('.message').getByText('Первое сообщение с выбранной моделью',{exact:true})).toHaveCount(1);
  } finally {await browser.close()}
});

test('mobile header centers the token and audit icons without hiding the controls',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900},hasTouch:true});
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const heading=page.locator('.conversation-heading');
    const audit=page.getByRole('button',{name:/Проверка инструментов:/});
    await expect(heading).toBeVisible();
    await expect(audit.locator('[data-slot="label"]')).toBeVisible();
    await page.setViewportSize({width:320,height:720});
    await expect(audit).toBeVisible();
    await expect(audit.locator('[data-slot="label"]')).toBeHidden();
    assert.ok(await page.evaluate(()=>matchMedia('(pointer: coarse)').matches));
    for (const [button,icon] of [[audit,'[data-slot="leadingIcon"]'],[page.getByTestId('token-usage'),':scope > span:first-child']]) {
      const bounds=await button.boundingBox();
      const glyph=await button.locator(icon).boundingBox();
      assert.ok(bounds && glyph);
      const offset=glyph.x+glyph.width/2-(bounds.x+bounds.width/2);
      assert.ok(Math.abs(offset)<1,`${await button.getAttribute('aria-label')}: icon offset ${offset}px`);
    }
    await audit.click();
    await expect(page.getByRole('menuitemcheckbox',{name:/Спрашивать всегда/})).toBeVisible();
    await page.keyboard.press('Escape');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kod12-mobile-header.png',animations:'disabled'});
  } finally {await browser.close()}
});

test('section rail shows unread counts independently of the loaded sidebar and clears zero badges',{timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    let counts={busy:false,unread:true,unread_chats:7,unread_events:123};
    await page.route('**/api/chat/updates',route=>route.abort());
    await page.route('**/api/chat/activity',route=>route.fulfill({json:counts}));
    await page.goto(new URL('app/chat',base).href);
    const rail=page.getByRole('navigation',{name:'Разделы',exact:true}).filter({visible:true});
    await expect(rail.getByRole('button',{name:'Чат · Непрочитанных: 7',exact:true})).toContainText('7');
    await expect(rail.getByRole('button',{name:'Вебхуки · Непрочитанных: 123',exact:true})).toContainText('99+');
    await page.screenshot({path:'/tmp/kod13-unread-counts.png',animations:'disabled'});
    counts={busy:false,unread:false,unread_chats:0,unread_events:0};
    await expect(rail.getByRole('button',{name:'Чат',exact:true})).toBeVisible({timeout:10000});
    await expect(rail.getByRole('button',{name:'Вебхуки',exact:true})).not.toContainText('99+');
    await page.setViewportSize({width:390,height:844});
    await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await expect(page.getByRole('dialog').getByRole('navigation',{name:'Разделы',exact:true})).toBeVisible();
  } finally {await browser.close()}
});

test('token statistics open in the right panel only on activation',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[],
      token_usage:{input_tokens:1000,output_tokens:200,cached_tokens:500,total_tokens:1200,requests:2,partial:false},context_tokens:25000,context_limit:100000};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const button=page.getByTestId('token-usage');
    await expect(button).toContainText('25%');
    await expect(page.getByTestId('token-usage-details')).toHaveCount(0);
    const details=page.getByTestId('token-usage-details');
    await button.hover();
    await button.focus();
    // The old popover opens after its hover/focus delay.
    await expect.poll(async()=>{
      await new Promise(resolve=>setTimeout(resolve,400));
      return details.count();
    },{timeout:1000}).toBe(0);
    await button.press('Enter');
    const panel=page.getByRole('complementary',{name:'Статистика диалога'});
    await expect(panel.getByTestId('token-usage-details')).toBeVisible();
    const [main,right]=await Promise.all([page.getByTestId('chat-transcript').boundingBox(),panel.boundingBox()]);
    assert.ok(main.x+main.width<=right.x+1);
    await expect(details).toContainText('Входящие');
    await expect(details).toContainText('Исходящие');
    await expect(details).toContainText('500');
    await expect(details).toContainText('Кэш входит');
    await expect(details.getByTestId('session-cost')).toHaveCount(0);
    await panel.getByRole('button',{name:'Закрыть статистику диалога'}).press('Escape');
    await expect(details).toBeHidden();
    await expect(button).toBeFocused();
    await page.setViewportSize({width:390,height:844});
    await button.click();
    await expect(details).toBeVisible();
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  } finally {await browser.close()}
});

test('chat shows partial session costs with priced, free and unpriced model calls',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:320,height:720}});
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[],
      session_cost:{total_usd:0.001234,partial:true,calls:[
        {id:'one',model:'vendor/fast',kind:'chat',cost_usd:0.001234,run_id:'run'},
        {id:'two',model:'vendor/free',kind:'title',cost_usd:0},
        {id:'three',model:'vendor/smart',kind:'review',cost_usd:null},
      ]}};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const button=page.getByTestId('token-usage');
    await expect(button).toContainText(/0,001234/);
    await button.click();
    const cost=page.getByTestId('session-cost');
    await expect(cost).toContainText('Учёт неполный');
    const calls=cost.getByTestId('model-call-group');
    await expect(calls).toHaveCount(3);
    await expect(calls.locator('details[open]')).toHaveCount(0);
    for(const group of await calls.all()) await group.locator('summary').click();
    await expect(calls.filter({hasText:'vendor/fast'})).toContainText(/chat.*0,001234/);
    await expect(calls.filter({hasText:'vendor/free'})).toContainText(/title.*0,00/);
    await expect(calls.filter({hasText:'vendor/smart'})).toContainText(/review.*Нет данных/);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  } finally {await browser.close()}
});

test('favicon prioritizes unread over running and respects reduced motion',{timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.route('**/api/chat/updates',route=>route.abort());
    await page.route('**/api/chat/activity',route=>route.fulfill({json:{busy:true,unread:true}}));
    await page.goto(new URL('app/chat',base).href);
    const favicon=page.locator('link[rel="icon"]');
    const href=()=>favicon.getAttribute('href');
    await expect(favicon).toHaveCount(1);
    await expect.poll(async()=>decodeURIComponent(await href()||'')).toContain('cx="440"');
    await expect.poll(async()=>decodeURIComponent(await href()||'')).toContain('fill="#f38ba8"');
    const red=await href();
    await page.waitForTimeout(600);
    assert.equal(await href(),red);
    await page.unroute('**/api/chat/activity');
    await page.route('**/api/chat/activity',route=>route.fulfill({json:{busy:true,unread:false}}));
    await page.evaluate(()=>window.dispatchEvent(new Event('focus')));
    await expect.poll(async()=>decodeURIComponent(await href()||'')).toContain('fill="#89b4fa"');
    const first=await href();
    await expect.poll(href).not.toBe(first);
    await page.emulateMedia({reducedMotion:'reduce'});
    await expect.poll(async()=>decodeURIComponent(await href()||'')).toContain('r="35"');
    const staticHref=await href();
    await page.waitForTimeout(600);
    assert.equal(await href(),staticHref);
    await page.unroute('**/api/chat/activity');
    await page.route('**/api/chat/activity',route=>route.fulfill({json:{busy:false,unread:false}}));
    await page.evaluate(()=>window.dispatchEvent(new Event('focus')));
    await expect.poll(async()=>decodeURIComponent(await href()||'')).not.toContain('<circle');
  } finally {await browser.close()}
});

test('chat updates refresh the sidebar on external changes without polling while idle',{timeout:30000},async()=>{
  const browser=await chromium.launch();
  try {
    const page=await signedPage(browser);
    const reads=[];
    page.on('request',r=>{
      if(r.method()==='GET' && /\/api\/chat\/(activity|sessions|updates)$/.test(new URL(r.url()).pathname)) reads.push(new URL(r.url()).pathname.split('/').pop());
    });
    await page.goto(new URL('app/chat',base).href);
    await expect.poll(()=>reads.includes('updates')).toBe(true);
    const {id}=await(await request('sessions',{})).json();
    await request('send',{id,text:'Conversation from another client'});
    const row=page.locator(`[data-conversation-id="${id}"]`);
    await expect(row.getByRole('img',{name:'Непрочитанный ответ',exact:true})).toBeVisible({timeout:4000});
    await page.waitForTimeout(1200);
    const before=reads.length;
    await page.waitForTimeout(5300);
    assert.deepEqual(reads.slice(before),[]);
  } finally {await browser.close()}
});

test('opening an unread branch without window focus clears its badges only after read succeeds',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const branch='unread-branch';
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    await page.addInitScript(()=>{
      Object.defineProperty(document,'hasFocus',{value:()=>false});
      window.addEventListener('focus',event=>event.stopImmediatePropagation());
    });
    let unread=true,pendingRead;
    const reads=[];
    const snapshot={type:'snapshot',session_id:branch,run_id:null,revision:1,read_revision:'committed-answer',busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[{id:'answer',role:'assistant',parts:[{type:'text',text:'Committed branch reply'}]}]};
    await page.route('**/api/chat/sessions?*',route=>route.fulfill({json:[
      {id:branch,root_id:id,title:'Unread grouped chat',busy:true,pinned:true,updated_at:null,unread,unread_session_id:unread?branch:null},
      {id:'plain-unread',title:'Plain unread chat',busy:false,updated_at:null,unread:true,unread_session_id:null},
      {id:'read-chat',title:'Read chat',busy:false,updated_at:null,unread:false,unread_session_id:null},
    ]}));
    await page.route('**/api/chat/updates',route=>route.abort());
    await page.route('**/api/chat/activity',route=>route.fulfill({json:{busy:false,unread}}));
    await page.route(`**/sessions/${branch}/select`,route=>route.fulfill({status:204}));
    await page.route(`**/sessions/${branch}/events`,route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${branch}/run`,route=>route.fulfill({json:snapshot}));
    await page.route(`**/sessions/${branch}/read`,route=>{reads.push(route.request().postDataJSON());pendingRead=route});
    await page.goto(new URL('app/chat',base).href);
    const row=page.locator(`[data-conversation-id="${branch}"]`);
    const marker=row.getByRole('img',{name:'Непрочитанный ответ',exact:true});
    const favicon=page.locator('link[rel="icon"]');
    await expect(marker).toBeVisible();
    await expect(marker).toHaveClass(/bg-error/);
    await expect(marker.locator('..')).toHaveClass(/text-muted/);
    await expect(row.locator('.rounded-full')).toHaveCount(1);
    await expect(row.getByLabel('Закреплённый диалог',{exact:true})).toBeVisible();
    await expect(row.getByLabel('Выполняется',{exact:true})).toBeVisible();
    await expect(page.locator('[data-conversation-id="plain-unread"]').getByRole('img',{name:'Непрочитанный ответ',exact:true})).toBeVisible();
    await expect(page.locator('[data-conversation-id="read-chat"]').getByRole('img',{name:'Непрочитанный ответ',exact:true})).toHaveCount(0);
    await expect.poll(async()=>decodeURIComponent(await favicon.getAttribute('href')||'')).toContain('cx="440"');
    await row.click();
    await expect(page).toHaveURL(new URL(`app/chat/${branch}`,base).href);
    await expect(page.locator('.message').getByText('Committed branch reply',{exact:true})).toBeVisible();
    await expect.poll(()=>reads).toEqual([{revision:'committed-answer'}]);
    await expect(marker).toBeVisible();
    unread=false;
    await pendingRead.fulfill({status:204});
    await expect(marker).toHaveCount(0,{timeout:1500});
    await expect.poll(async()=>decodeURIComponent(await favicon.getAttribute('href')||''),{timeout:1500}).not.toContain('cx="440"');
  } finally {await browser.close()}
});

for (const events of [false,true]) test(`unread filter combines with ${events?'event':'chat'} search`,{timeout:60000},async()=>{
  const browser=await chromium.launch();
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    const rows=[
      {id:'read',title:'Read Alpha',unread:false},
      {id:'unread-alpha',title:'Unread Alpha',unread:true},
      {id:'unread-beta',title:'Unread Beta',unread:true},
    ].map(row=>({busy:false,updated_at:null,unread_session_id:null,...row}));
    await page.route('**/api/chat/sessions?*',route=>{
      const params=new URL(route.request().url()).searchParams;
      const q=params.get('q')?.toLowerCase() ?? '';
      return route.fulfill({json:params.get('webhooks')===String(events)?rows.filter(row=>row.title.toLowerCase().includes(q) && (params.get('unread')!=='true' || row.unread)):[]});
    });
    await page.route('**/api/chat/sessions/read-all',route=>{
      if(route.request().method()!=='POST' || route.request().postDataJSON()?.webhooks!==events) return route.fulfill({status:400});
      for(const row of rows) row.unread=false;
      return route.fulfill({status:204});
    });
    await page.goto(new URL(events?'app/webhooks?view=events':'app/chat',base).href);
    const list=page.getByRole('navigation',{name:events?'История событий':'История диалогов'});
    const read=list.getByRole('button',{name:'Read Alpha',exact:true});
    const alpha=list.getByRole('button',{name:'Unread Alpha',exact:true});
    const beta=list.getByRole('button',{name:'Unread Beta',exact:true});
    const filter=page.getByRole('button',{name:'Только непрочитанные',exact:true});
    const searchLabel=events?'Поиск событий':'Поиск диалогов';
    await expect(read).toBeVisible();
    await filter.click({timeout:5000});
    await expect(filter).toHaveAttribute('aria-pressed','true');
    await expect(beta).toBeVisible();
    await expect(read).toHaveCount(0);
    await page.getByRole('button',{name:searchLabel,exact:true}).click();
    await page.getByRole('textbox',{name:searchLabel,exact:true}).fill('Alpha');
    await expect(alpha).toBeVisible();
    await expect(beta).toHaveCount(0);
    await expect(read).toHaveCount(0);
    await filter.click();
    await expect(read).toBeVisible();
    await expect(beta).toHaveCount(0);
    await filter.click();
    await expect(alpha).toBeVisible();
    await page.getByRole('button',{name:'Пометить всё прочитанным',exact:true}).click({timeout:5000});
    await expect(page.getByText(events?'Нет непрочитанных событий.':'Нет непрочитанных диалогов.',{exact:true})).toBeVisible();
  } finally {await browser.close()}
});

test('sidebar opens the remembered branch, or the matching branch in search, despite unread replies',{timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    const match='search-match-branch';
    const latest='latest-branch';
    const snapshot={type:'snapshot',session_id:match,run_id:null,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[{id:'match-message',role:'assistant',parts:[{type:'text',text:'Needle in matched reply'}]}]};
    await page.route('**/api/chat/sessions?*',route=>{
      const searching=!!new URL(route.request().url()).searchParams.get('q');
      return route.fulfill({json:[{id:searching?match:latest,root_id:'group-root',title:'Searchable chat',busy:false,updated_at:null,unread:true,unread_session_id:'different-unread-branch',snippet:searching?'Needle in matched reply':null,match_message:searching?'match-message':null}]});
    });
    await page.route(`**/sessions/${latest}/select`,route=>route.fulfill({status:204}));
    const latestSnapshot={...snapshot,session_id:latest,messages:[{id:'latest-message',role:'assistant',parts:[{type:'text',text:'Latest branch reply'}]}]};
    await page.route(`**/sessions/${latest}/events`,route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(latestSnapshot)}\n\n`}));
    await page.route(`**/sessions/${latest}/run`,route=>route.fulfill({json:latestSnapshot}));
    await page.route(`**/sessions/${match}/select`,route=>route.fulfill({status:204}));
    await page.route(`**/sessions/${match}/events`,route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${match}/run`,route=>route.fulfill({json:snapshot}));
    await page.goto(new URL('app/chat',base).href);
    await page.locator(`[data-conversation-id="${latest}"]`).click();
    await expect(page).toHaveURL(new URL(`app/chat/${latest}`,base).href);
    await expect(page.locator('.message')).toContainText('Latest branch reply');
    const searchInChat=page.getByRole('textbox',{name:'Поиск в диалоге',exact:true});
    await page.keyboard.press('Control+f');
    await expect(searchInChat).toBeFocused();
    await searchInChat.fill('Latest');
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).focus();
    await page.keyboard.press('Meta+f');
    await expect(searchInChat).toBeFocused();
    await expect(searchInChat).toHaveValue('Latest');
    await searchInChat.press('Escape');
    await expect(searchInChat).toHaveCount(0);
    await expect(page.getByRole('button',{name:'Найти в диалоге',exact:true})).toHaveCount(0);
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('Needle');
    const row=page.locator(`[data-conversation-id="${match}"]`);
    await expect(row.getByRole('img',{name:'Непрочитанный ответ',exact:true})).toBeVisible();
    await row.click();
    await expect(page).toHaveURL(new URL(`app/chat/${match}`,base).href);
    await expect(page.getByRole('textbox',{name:'Поиск в диалоге',exact:true})).toHaveValue('Needle');
    await expect(page.locator('.message.search-match')).toContainText('Needle in matched reply');
    const saved=page.waitForResponse(response=>response.url().endsWith(`/sessions/${latest}/select`) && response.status()===204);
    await page.route(`**/sessions/${latest}`,route=>route.fulfill({json:{id:latest,root_id:'group-root',title:'Searchable chat',busy:false,updated_at:null}}));
    await page.goto(new URL(`app/chat/${latest}`,base).href);
    await saved;
  } finally {await browser.close()}
});

test('selected conversation acknowledges the rendered read revision only once',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const reads=[];
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,read_revision:'observed-answer',busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[]};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.route(`**/sessions/${id}/read`,r=>{reads.push(r.request().postDataJSON());return r.fulfill({status:204})});
    await page.goto(new URL(`app/chat/${id}`,base).href);
    await expect.poll(()=>reads.length).toBe(1);
    assert.deepEqual(reads,[{revision:'observed-answer'}]);
    await page.evaluate(()=>window.dispatchEvent(new Event('focus')));
    await page.waitForTimeout(1100);
    assert.equal(reads.length,1);
  } finally {await browser.close()}
});

test('a stale in-flight read retries the newer visible answer',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const reads=[];
    let staleRead;
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,read_revision:'first-answer',busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[]};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.route(`**/sessions/${id}/read`,r=>{
      const {revision}=r.request().postDataJSON();
      reads.push(revision);
      if(revision==='first-answer') staleRead=r;
      else return r.fulfill({status:204});
    });
    await page.goto(new URL(`app/chat/${id}`,base).href);
    await expect.poll(()=>reads.length).toBe(1);
    snapshot.revision++;snapshot.read_revision='newer-answer';
    await page.waitForRequest(`**/sessions/${id}/run`);
    await page.waitForTimeout(200);
    await staleRead.fulfill({status:409,json:{error:'Snapshot is stale'}});
    await expect.poll(()=>reads).toEqual(['first-answer','newer-answer']);
  } finally {await browser.close()}
});

test('desktop opens a read-only child transcript on the right without replacing the parent chat',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'subagents'});
  let child;
  await expect.poll(async()=>{
    const snapshot=await(await request(`sessions/${id}/run`)).json();
    child=snapshot.subagents?.find(agent=>agent.status==='completed');
    return !!child;
  }).toBe(true);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.setViewportSize({width:1280,height:900});
    const selections=[];
    page.on('request',req=>{
      if(decodeURIComponent(req.url()).endsWith(`/sessions/${child.id}/select`)) selections.push(req.url());
    });
    const parentUrl=new URL(`app/chat/${encodeURIComponent(id)}`,base).href;
    await page.goto(parentUrl);
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await composer.fill('Черновик родительского чата');
    const tasks=page.getByTestId('subagents-panel');
    const summary=tasks.getByRole('button',{name:/^Дочерние задачи/});
    if(await summary.getAttribute('aria-expanded')==='false') await summary.click();
    const row=tasks.getByTestId(`subagent-${child.id}`).getByRole('button',{name:/Подробности задачи/});
    const panel=page.getByRole('complementary',{name:'Диалог с сабагентом'});
    await expect(panel).toBeHidden();
    await row.click();
    await expect(panel.locator('.message').getByText('Проверка тестов завершена',{exact:true})).toBeVisible();
    await expect(panel.getByRole('textbox')).toHaveCount(0);
    await expect(page).toHaveURL(parentUrl);
    await expect(composer).toHaveText('Черновик родительского чата');
    const [main,right]=await Promise.all([page.getByTestId('chat-transcript').boundingBox(),panel.boundingBox()]);
    assert.ok(main.x + main.width <= right.x + 1);
    assert.ok(right.x + right.width <= 1281);
    await panel.getByRole('button',{name:'Закрыть диалог с сабагентом'}).click();
    await expect(panel).toBeHidden();
    await expect(row).toBeFocused();
    const statistics=page.getByRole('complementary',{name:'Статистика диалога'});
    await row.click();
    await expect(panel).toBeVisible();
    await page.getByTestId('token-usage').click();
    await expect(statistics).toBeVisible();
    await expect(panel).toBeHidden();
    await row.click();
    await expect(statistics).toBeHidden();
    await page.setViewportSize({width:390,height:844});
    await expect(panel).toBeHidden();
    const expanded=await row.getAttribute('aria-expanded');
    await row.click();
    await expect(row).toHaveAttribute('aria-expanded',expanded==='true'?'false':'true');
    await expect(panel).toBeHidden();
    assert.deepEqual(selections,[]);
  } finally {await browser.close()}
});

test('stopped conversations without queued messages do not show the obsolete run hint',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:'Cancelled',blocked_reason:'Stopped by user',live:{current:null,interrupted:null},plan:null,queued:[],messages:[]};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toBeEditable();
    await expect(page.getByText('Выполнение остановлено. Можно отправить новое сообщение.',{exact:true})).toHaveCount(0);
    snapshot.queued=[{id:'queued',text:'Pending message'}];snapshot.revision++;
    await page.reload();
    await expect(page.getByText('Очередь приостановлена. Нажмите «Продолжить очередь».',{exact:true})).toBeVisible();
  } finally {await browser.close()}
});

test('sidebar hides subagents on desktop and mobile, including search results', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.setViewportSize({width:1280,height:900});
    const parents=Array.from({length:30},(_,index)=>({id:index===0?id:`parent-${index}`,title:`Parent ${index}`,busy:false,updated_at:null}));
    const child={id:'companion:subagent:sidebar-child',parent_id:id,title:'Child task',subagent:true,busy:false,updated_at:null};
    const later={id:'later-parent',title:'Older parent',busy:false,updated_at:null};
    const offsets=[];
    await page.route('**/api/chat/sessions?*',route=>{
      const params=new URL(route.request().url()).searchParams;
      if(params.get('q')) return route.fulfill({json:[child]});
      const offset=Number(params.get('offset'));offsets.push(offset);
      return route.fulfill({json:offset===0?[child,...parents]:[later]});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const nav=page.getByRole('navigation',{name:'История диалогов',exact:true});
    const parent=nav.locator(`[data-conversation-id="${id}"]`);
    const task=nav.locator(`[data-conversation-id="${child.id}"]`);
    await expect(parent).toBeVisible();
    await expect(task).toHaveCount(0);
    await expect(nav.locator('[data-conversation-id]')).toHaveCount(30);
    await nav.getByRole('button',{name:'Показать ещё',exact:true}).click();
    await expect(nav.locator('[data-conversation-id="later-parent"]')).toBeVisible();
    assert.ok(offsets.includes(30),JSON.stringify(offsets));
    assert.ok(!offsets.includes(31),JSON.stringify(offsets));
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('Child task');
    await expect(page.getByText('Диалоги не найдены.',{exact:true})).toBeVisible();
    await expect(task).toHaveCount(0);
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('');
    await expect(parent).toBeVisible();
    await page.setViewportSize({width:390,height:844});
    await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await expect(parent).toBeVisible();
    await expect(task).toHaveCount(0);
  } finally {await browser.close()}
});

test('chat shows compaction progress and terminal states', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[],compaction:{status:'preparing'}};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const progress=page.getByRole('status').filter({hasText:'Готовлю краткий контекст…'});
    await expect(progress).toBeVisible();
    await expect(progress).toHaveAttribute('aria-busy','true');
    snapshot.busy=true;snapshot.phase='Running';
    snapshot.live.current={attempt:1,text:'Streaming reply survives background compaction',status:'Active'};
    snapshot.compaction.progress={completed_tokens:250,total_tokens:1000,completed_chunks:1,total_chunks:4,model_calls:2,started_at:new Date(Date.now()-20000).toISOString(),request_started_at:new Date(Date.now()-10000).toISOString(),finished_at:null,background:true,before_tokens:12000,after_tokens:null};
    snapshot.revision++;
    await page.reload();
    const typed=page.getByRole('status').filter({hasText:'25%'});
    await expect(typed).toContainText('1/4');
    await expect(typed).toContainText('в фоне');
    await expect(typed).toContainText('ожидание ответа');
    await expect(page.getByText('Streaming reply survives background compaction',{exact:true})).toBeVisible();
    const first=await typed.innerText();
    await expect.poll(()=>typed.innerText()).not.toBe(first);
    await expect(typed).toContainText('25%');
    for(const [status,label] of [
      ['applied','Контекст сокращён; полная история сохранена'],
      ['failed','Не удалось подготовить краткий контекст'],
      ['cancelled','Подготовка контекста отменена'],
      ['stale','Подготовленный контекст устарел'],
    ]) {
      snapshot.compaction.status=status;snapshot.revision++;
      snapshot.compaction.progress.finished_at=new Date().toISOString();
      snapshot.compaction.progress.after_tokens=status==='applied'?3000:null;
      await page.reload();
      const state=page.getByRole('status').filter({hasText:label});
      await expect(state).toBeVisible();
      await expect(state).toHaveAttribute('aria-busy','false');
      if(status==='applied') await expect(state).toContainText('12000 → 3000');
      const finished=await state.innerText();
      await page.waitForTimeout(1100);
      assert.equal(await state.innerText(),finished);
    }
  } finally {await browser.close();}
});

test('disconnected device pause leaves chat writable and explains explicit continuation', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:{EnvironmentPaused:{reason:'lease lost'}},blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[]};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByText('Связь с устройством потеряна. История сохранена; для продолжения отправьте новое сообщение.',{exact:true})).toBeVisible();
    await expect(page.locator('[contenteditable="true"]').first()).toBeEditable();
  } finally {await browser.close();}
});

test('profile offers device notifications and registers a worker under the configured prefix', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/profile',base).href);
    await expect(page.getByRole('heading',{name:'Уведомления',exact:true})).toBeVisible();
    await expect.poll(()=>page.evaluate(async()=>(await navigator.serviceWorker.getRegistration())?.active?.scriptURL)).toBe(new URL('push-sw.js',base).href);
    const registration=await page.evaluate(async()=>{
      const registration=await navigator.serviceWorker.getRegistration();
      return {scope:registration?.scope,script:registration?.active?.scriptURL,permission:Notification.permission};
    });
    assert.equal(registration.scope,base);
    assert.equal(registration.script,new URL('push-sw.js',base).href);
    if(registration.permission==='denied') {
      await expect(page.getByRole('button',{name:'Включить уведомления',exact:true})).toBeDisabled();
      await expect(page.getByText('Уведомления заблокированы. Разрешите их в настройках сайта в браузере.',{exact:true})).toBeVisible();
    } else await expect(page.getByRole('button',{name:'Включить уведомления',exact:true})).toBeEnabled();
    assert.deepEqual(await page.evaluate(async()=>(await fetch('/kodrik/api/chat/push').then(r=>r.json())).endpoints),[]);
    const worker=await page.request.get(new URL('push-sw.js',base).href);
    assert.equal(worker.status(),200);
    assert.equal(worker.headers()['cache-control'],'no-store');
  } finally {await browser.close();}
});

test('active chat reports presence without a push subscription and clears it on navigation', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const opened=page.waitForResponse(response=>response.url().endsWith('/api/chat/push/presence') && response.request().postDataJSON()?.session_id===id);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const active=await opened;
    assert.equal(active.status(),204);
    const {tab_id}=active.request().postDataJSON();
    assert.deepEqual(await page.evaluate(async()=>(await fetch('/kodrik/api/chat/push').then(r=>r.json())).endpoints),[]);
    const closed=page.waitForResponse(response=>{
      if(!response.url().endsWith('/api/chat/push/presence')) return false;
      const body=response.request().postDataJSON();
      return body?.tab_id===tab_id && body.session_id===null;
    });
    await page.getByRole('button',{name:'Страницы',exact:true}).click();
    assert.equal((await closed).status(),204);
  } finally {await browser.close();}
});

test('visible webhook event reports presence for approval notification routing and supports keyboard search', {timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  let hook;
  try {
    const page=await signedPage(browser);
    const response=await page.request.post(new URL('api/webhooks',base).href,{headers:{Origin:new URL(base).origin},data:{name:'Presence hook',instruction:'Handle event.'}});
    assert.equal(response.status(),201);hook=await response.json();
    const delivered=await fetch(hook.url,{method:'POST',headers:{Authorization:`Bearer ${hook.token}`},body:'presence event'});
    assert.equal(delivered.status,202);
    const {conversation_id:id}=await delivered.json();
    const opened=page.waitForResponse(response=>response.url().endsWith('/api/chat/push/presence') && response.request().postDataJSON()?.session_id===id,{timeout:5000});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    assert.equal((await opened).status(),204);
    await page.keyboard.press('Control+f');
    await expect(page.getByRole('textbox',{name:'Поиск в диалоге',exact:true})).toBeFocused();
  } finally {
    if(hook) await fetch(new URL(`api/webhooks/${hook.id}`,base),{method:'DELETE',headers:{Cookie:cookie,Origin:new URL(base).origin}});
    await browser.close();
  }
});

test('Telegram approval login shows only that user shared history without a code form', {timeout:60000},async()=>{
  const owner=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU'});
    await page.goto(new URL('auth/login?return_to=/kodrik/app/chat',base).href);
    await expect(page.getByLabel('Пароль',{exact:true})).toBeVisible();
    await expect(page.locator('input[name="code"]')).toHaveCount(0);
    await expect(page.getByRole('button',{name:'Войти по коду из Telegram',exact:true})).toHaveCount(0);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    const open=page.getByRole('link',{name:'Открыть Telegram',exact:true});
    await expect(open).toBeVisible();
    assert.equal((await decideTelegram(loginId(await open.getAttribute('href')),true)).ok,true);
    await expect(page).toHaveURL(new URL('app/chat',base).href);
    const rows=page.locator('nav[aria-label="История диалогов"] [data-conversation-id]');
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toHaveAttribute('data-conversation-id','telegram:main:7');
    await rows.first().click();
    await expect(page.locator('.message')).toContainText('История из Telegram');
    assert.equal(await page.evaluate(async id=>(await fetch(`/kodrik/api/chat/sessions/${id}`)).status,owner.id),404);
    await page.reload();
    await expect(page.locator('.message')).toContainText('История из Telegram');
  } finally {await browser.close();}
});

test('pages catalog searches published titles and addresses without losing the conversation draft', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const pages=page.getByRole('button',{name:'Страницы',exact:true});
    const dialogs=page.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/});
    await pages.click();
    await expect(page.getByText('Здесь появятся опубликованные страницы.',{exact:true})).toBeVisible();
    await dialogs.click();
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await composer.fill('Несохранённый черновик');
    await request('send',{id,text:'ui'});
    await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
    await pages.click();
    const navigation=page.getByRole('navigation',{name:'Каталог страниц'});
    const link=navigation.getByRole('button',{name:/^Дневник питания/});
    await expect(link).toBeVisible();
    await expect(navigation.getByRole('img',{name:'Приватная',exact:true})).toBeVisible();
    const search=page.getByRole('textbox',{name:'Поиск страниц',exact:true});
    const searchToggle=page.getByRole('button',{name:'Поиск страниц',exact:true});
    await expect(search).toHaveCount(0);
    await searchToggle.click();
    await expect(search).toBeFocused();
    for(const query of ['ДНЕВНИК','NUTRITION']) {
      await search.fill(query);
      await expect(link).toBeVisible();
    }
    await search.fill('нет такой страницы');
    await expect(link).toHaveCount(0);
    await expect(page.getByText('Страницы не найдены.',{exact:true})).toBeVisible();
    await search.press('Escape');
    await expect(search).toHaveCount(0);
    await expect(searchToggle).toBeFocused();
    await searchToggle.click();
    await expect(search).toHaveValue('');
    await link.click();
    await expect(page).toHaveURL(new URL('app/pages/nutrition',base).href);
    const viewer=page.getByRole('region',{name:'Просмотр страницы'});
    await expect(viewer.getByRole('heading',{name:'Дневник питания',exact:true})).toBeVisible();
    await expect(viewer.getByRole('table')).toBeVisible();
    await expect(viewer.getByRole('button',{name:'Открыть чат',exact:true})).toHaveCount(0);
    const external=page.getByRole('link',{name:'Открыть в новой вкладке',exact:true});
    await expect(external).toHaveAttribute('href',new URL('pages/nutrition/',base).href);
    const opened=page.waitForEvent('popup');
    await external.click();
    const document=await opened;
    await expect(document).toHaveURL(new URL('pages/nutrition/',base).href);
    await expect(document.getByRole('table')).toBeVisible();
    await document.close();
    await page.screenshot({path:'/tmp/kodrik-pages-viewer-desktop.png',fullPage:true,animations:'disabled'});
    await page.getByRole('button',{name:'Вернуться в диалог',exact:true}).click();
    await dialogs.click();
    await expect(composer).toHaveText('Несохранённый черновик');
    await page.route('**/api/pages',route=>route.fulfill({status:503,body:''}));
    await pages.click();
    await expect(page.getByRole('alert').filter({hasText:'Не удалось загрузить страницы.'})).toBeVisible();
    await page.unroute('**/api/pages');
    await page.getByRole('button',{name:'Повторить загрузку',exact:true}).click();
    await expect(link).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-pages-catalog-desktop.png',fullPage:true,animations:'disabled'});
    await page.setViewportSize({width:390,height:844});
    await page.getByRole('button',{name:'Показать страницы',exact:true}).click();
    const mobileCatalog=page.getByRole('dialog').getByRole('navigation',{name:'Каталог страниц'});
    await expect(mobileCatalog).toBeVisible();
    await expect.poll(async()=> (await mobileCatalog.boundingBox())?.x ?? -1).toBeGreaterThanOrEqual(0);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-pages-catalog-mobile.png',fullPage:true,animations:'disabled'});
    await page.getByRole('dialog').getByRole('button',{name:/^Дневник питания/}).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(viewer.getByRole('table')).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-pages-viewer-mobile.png',fullPage:true,animations:'disabled'});
    await page.getByRole('button',{name:'Вернуться в диалог',exact:true}).click();
    await expect(composer).toHaveText('Несохранённый черновик');

    const release=crypto.randomUUID();
    const directory=join(storage,'pages','releases','legacy-preview',release);
    await mkdir(directory,{recursive:true});
    await writeFile(join(directory,'index.html'),'<!doctype html><h1>Legacy published report</h1>');
    await writeFile(join(storage,'pages','manifests','legacy-preview.json'),JSON.stringify({release,visibility:'private',document:false}));
    await page.setViewportSize({width:1280,height:720});
    await pages.click();
    await navigation.getByRole('button',{name:/^legacy-preview/}).click({timeout:10000});
    await expect(page.frameLocator('iframe[title="legacy-preview"]').getByRole('heading',{name:'Legacy published report'})).toBeVisible();
    await page.getByRole('button',{name:'Вернуться в диалог',exact:true}).click();
    await expect(composer).toHaveText('Несохранённый черновик');

    const nativeRelease=crypto.randomUUID();
    const nativeDirectory=join(storage,'pages','releases','relative-links',nativeRelease);
    const body=`[Relative report](../nutrition/)

[Anchor](#section)

::u-button{to="../nutrition/" label="Relative button"}
::

:::u-dropdown-menu{:items='[{"label":"Nested report","to":"../nutrition/"}]'}
::u-button{label="Open links"}
::
:::

## Section {#section}`;
    await mkdir(nativeDirectory,{recursive:true});
    await writeFile(join(nativeDirectory,'document.json'),JSON.stringify({document:{title:'Relative links',body,sources:[],views:[],actions:[]},snapshot:{}}));
    await writeFile(join(storage,'pages','manifests','relative-links.json'),JSON.stringify({release:nativeRelease,visibility:'private',document:true}));
    await pages.click();
    await navigation.getByRole('button',{name:/^Relative links/}).click({timeout:10000});
    for(const label of ['Relative report','Relative button']) await expect(viewer.getByRole('link',{name:label,exact:true})).toHaveAttribute('href',new URL('pages/nutrition/',base).href);
    await expect(viewer.getByRole('link',{name:'Anchor',exact:true})).toHaveAttribute('href','#section');
    await viewer.getByRole('button',{name:'Open links',exact:true}).click();
    await expect(page.getByRole('menuitem',{name:'Nested report',exact:true})).toHaveAttribute('href',new URL('pages/nutrition/',base).href);
  } finally {await browser.close();}
});

test('page access indicators stay visible beside long addresses on desktop and touch screens', {timeout:60000},async()=>{
  const pages=[{slug:`private-${'a'.repeat(56)}`,visibility:'private',label:'Приватная'},
    {slug:`public-${'b'.repeat(57)}`,visibility:'public',label:'Публичная'}];
  for(const {slug,visibility} of pages) {
    const release=crypto.randomUUID(),directory=join(storage,'pages','releases',slug,release);
    await mkdir(directory,{recursive:true});
    await writeFile(join(directory,'index.html'),'<!doctype html><h1>Page</h1>');
    await mkdir(join(storage,'pages','manifests'),{recursive:true});
    await writeFile(join(storage,'pages','manifests',`${slug}.json`),JSON.stringify({release,visibility,document:false}));
  }
  const browser=await chromium.launch({headless:true});
  try {
    for(const mobile of [false,true]) {
      const page=await signedPage(browser,mobile?{viewport:{width:320,height:720},isMobile:true,hasTouch:true}:{});
      await page.goto(new URL('app/pages',base).href);
      if(mobile) await page.getByRole('button',{name:'Показать страницы',exact:true}).click();
      const catalog=page.getByRole('navigation',{name:'Каталог страниц'});
      for(const {slug,label} of pages) {
        const row=catalog.getByRole('button',{name:new RegExp(`^${slug}`)});
        await row.scrollIntoViewIfNeeded();
        const indicator=row.getByRole('img',{name:label,exact:true});
        await expect(indicator).toBeVisible();
        await expect(indicator).toHaveAttribute('title',label);
        await expect(row).toHaveAttribute('aria-description',label);
        const address=row.getByText(slug,{exact:true}).last();
        assert.ok(await address.evaluate(el=>el.scrollWidth>el.clientWidth));
        const iconBox=await indicator.boundingBox(),addressBox=await address.boundingBox();
        assert.ok(iconBox.x+iconBox.width<=addressBox.x);
        const remove=row.locator('..').getByRole('button',{name:`Удалить страницу «${slug}»`,exact:true});
        assert.ok(iconBox.x+iconBox.width<=(await remove.boundingBox()).x);
      }
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await page.screenshot({path:`/tmp/kodrik-page-access-${mobile?'mobile':'desktop'}.png`,animations:'disabled'});
      await page.close();
    }
  } finally {await browser.close();}
});

test('Telegram owner opens the catalog and private pages after one chat login', {timeout:60000},async()=>{
  // Give this additional sign-in its own login rate-limit window.
  const listen=new URL(base).host;
  await stopFixture(server);
  await start(listen);
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU'});
    await page.goto(new URL('auth/login?return_to=/kodrik/app/chat',base).href);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    const open=page.getByRole('link',{name:'Открыть Telegram',exact:true});
    await expect(open).toBeVisible();
    assert.equal((await decideTelegram(loginId(await open.getAttribute('href')),true,42)).ok,true);
    await expect(page).toHaveURL(new URL('app/chat',base).href);
    await page.getByRole('button',{name:'Страницы',exact:true}).click();
    await page.getByRole('navigation',{name:'Каталог страниц'}).getByRole('button',{name:/^Дневник питания/}).click();
    const viewer=page.getByRole('region',{name:'Просмотр страницы'});
    await expect(viewer.getByRole('table')).toBeVisible();
    await viewer.getByRole('button',{name:'Далее',exact:true}).click();
    await expect(viewer.getByRole('cell',{name:'400',exact:true})).toBeVisible();
    const popup=page.waitForEvent('popup');
    await page.getByRole('link',{name:'Открыть в новой вкладке',exact:true}).click();
    const document=await popup;
    await expect(document).toHaveURL(new URL('pages/nutrition/',base).href);
    await expect(document.getByRole('table')).toBeVisible();
    await expect(document.getByRole('textbox',{name:'Пароль',exact:true})).toHaveCount(0);
  } finally {await browser.close();}
});

test('sidebar lists update automatically while preserving searches and drafts', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  let hook;
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/chat',base).href);
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await composer.fill('Черновик при автообновлении');
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    const search=page.getByRole('textbox',{name:'Поиск диалогов',exact:true});
    const title=`Автообновление ${crypto.randomUUID()}`;
    await Promise.all([
      page.waitForResponse(response=>response.url().includes('/api/chat/sessions?') && new URL(response.url()).searchParams.get('q')===title),
      search.fill(title),
    ]);
    await expect(page.getByText('Диалоги не найдены.',{exact:true})).toBeVisible();
    const {id}=await(await request('sessions',{})).json();
    await request('send',{id,text:'Сохранённый диалог'});
    await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
    const renamed=await fetch(new URL(`api/chat/sessions/${id}`,base),{
      method:'PATCH',headers:{Cookie:cookie,Origin:new URL(base).origin,'Content-Type':'application/json'},body:JSON.stringify({title}),
    });
    assert.ok(renamed.ok,`Rename: ${renamed.status} ${await renamed.text()}`);
    await expect(page.locator(`[data-conversation-id="${id}"]`)).toBeVisible({timeout:10000});
    await expect(search).toHaveValue(title);
    await expect(search).toBeFocused();
    await expect(composer).toHaveText('Черновик при автообновлении');
    const sections=page.getByRole('navigation',{name:'Разделы',exact:true});
    await sections.getByRole('button',{name:'Страницы',exact:true}).click();
    const catalog=page.getByRole('navigation',{name:'Каталог страниц'});
    await expect(catalog).toBeVisible();
    const slug=`auto-${crypto.randomUUID()}`,release=crypto.randomUUID();
    const directory=join(storage,'pages','releases',slug,release);
    await mkdir(directory,{recursive:true});
    await writeFile(join(directory,'index.html'),'<!doctype html><h1>Automatic page</h1>');
    await mkdir(join(storage,'pages','manifests'),{recursive:true});
    await writeFile(join(storage,'pages','manifests',`${slug}.json`),JSON.stringify({release,visibility:'private',document:false}));
    await expect(catalog.getByRole('button',{name:new RegExp(`^${slug}`)})).toBeVisible({timeout:10000});
    await sections.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await page.getByRole('button',{name:'Создать вебхук',exact:true}).click();
    await page.getByLabel('Название вебхука',{exact:true}).fill('Несохранённый вебхук');
    const response=await fetch(new URL('api/webhooks',base),{
      method:'POST',headers:{Cookie:cookie,Origin:new URL(base).origin,'Content-Type':'application/json'},
      body:JSON.stringify({name:title,instruction:'Обработай событие.',enabled:true}),
    });
    assert.ok(response.ok);hook=await response.json();
    await expect(page.getByRole('navigation',{name:'Список вебхуков'}).getByRole('button',{name:title,exact:true})).toBeVisible({timeout:10000});
    await expect(page.getByLabel('Название вебхука',{exact:true})).toHaveValue('Несохранённый вебхук');
    await sections.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await expect(composer).toHaveText('Черновик при автообновлении');
  } finally {
    if(hook) await fetch(hook.url,{method:'DELETE',headers:{Cookie:cookie,Origin:new URL(base).origin}});
    await browser.close();
  }
});

test('section rail switches context menus and main content without losing chat drafts', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const sections=page.getByRole('navigation',{name:'Разделы',exact:true});
    await expect(sections).toBeVisible();
    assert.ok((await sections.boundingBox()).width<=64);
    const logo=await page.getByRole('link',{name:'kodrik',exact:true}).boundingBox();
    await expect(page.getByRole('button',{name:'Обновить',exact:true})).toHaveCount(0);
    for(const name of ['Поиск диалогов']) {
      const button=await page.locator('.sidebar-header-actions').first().getByRole('button',{name,exact:true}).boundingBox();
      assert.ok(button.x>=logo.x+logo.width && Math.abs(button.y+button.height/2-logo.y-logo.height/2)<1,`${name}: sits to the right of the logo on the same row`);
    }
    const createAction=page.getByRole('button',{name:'Новый диалог',exact:true}).and(page.locator('button:not([data-conversation-id])'));
    const create=await createAction.boundingBox();
    const history=await page.getByRole('navigation',{name:'История диалогов'}).boundingBox();
    assert.ok(create.y>=logo.y+logo.height && Math.abs(create.x-history.x)<1 && Math.abs(create.width-history.width)<1,'Create fills the content width below the header');
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await composer.fill('Черновик между разделами');
    await page.screenshot({path:'/tmp/kodrik-sidebar-chat-desktop.png',animations:'disabled'});
    await sections.getByRole('button',{name:'Страницы',exact:true}).click();
    await expect(page.getByRole('navigation',{name:'История диалогов'})).toHaveCount(0);
    await expect(createAction).toHaveCount(0);
    await page.getByRole('navigation',{name:'Каталог страниц'}).getByRole('button',{name:/^Дневник питания/}).click();
    await expect(page.getByRole('region',{name:'Просмотр страницы'}).getByRole('table')).toBeVisible();
    await sections.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await expect(page.getByRole('navigation',{name:'Каталог страниц'})).toHaveCount(0);
    await page.getByRole('button',{name:'Создать вебхук',exact:true}).click();
    await page.getByLabel('Название вебхука',{exact:true}).fill('Навигационный вебхук');
    await page.getByLabel('Инструкция агенту',{exact:true}).fill('Обработай событие.');
    await page.getByRole('button',{name:'Сохранить вебхук',exact:true}).click();
    await expect(page.getByLabel('Bearer-токен',{exact:true})).toHaveValue(/[0-9a-f]{64}/);
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(page.getByRole('heading',{name:'Навигационный вебхук',exact:true})).toBeVisible();
    const webhookSearch=page.getByRole('textbox',{name:'Поиск вебхуков',exact:true});
    const webhookSearchToggle=page.getByRole('button',{name:'Поиск вебхуков',exact:true});
    await expect(webhookSearch).toHaveCount(0);
    await webhookSearchToggle.click();
    await expect(webhookSearch).toBeFocused();
    const webhookList=page.getByRole('navigation',{name:'Список вебхуков'});
    await webhookSearch.fill('ничего не найдено');
    await expect(webhookList.getByRole('button')).toHaveCount(0);
    await expect(page.getByText('Вебхуки не найдены.',{exact:true})).toBeVisible();
    await webhookSearch.fill('НАВИГАЦИОННЫЙ');
    await expect(webhookList.getByRole('button',{name:'Навигационный вебхук',exact:true})).toBeVisible();
    await expect(webhookList.getByText('Включён',{exact:true})).toBeVisible();
    await webhookSearchToggle.click();
    await expect(webhookSearch).toHaveCount(0);
    await webhookSearchToggle.click();
    await expect(webhookSearch).toHaveValue('');
    await webhookSearch.press('Escape');
    await expect(webhookSearchToggle).toBeFocused();
    await page.screenshot({path:'/tmp/kodrik-section-rail-desktop.png',animations:'disabled'});
    await sections.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await expect(composer).toHaveText('Черновик между разделами');
    await expect(page.getByLabel('Bearer-токен',{exact:true})).toHaveCount(0);
    await sections.getByRole('button',{name:'Страницы',exact:true}).click();
    await expect(page.getByRole('region',{name:'Просмотр страницы'}).getByRole('table')).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-sidebar-pages-desktop.png',animations:'disabled'});
    await page.setViewportSize({width:390,height:844});
    await expect(sections).toHaveCount(0);
    await page.getByRole('button',{name:'Показать страницы',exact:true}).click();
    const menu=page.getByRole('dialog');
    const mobileSections=menu.getByRole('navigation',{name:'Разделы',exact:true});
    await expect(mobileSections).toBeVisible();
    const buttons=mobileSections.getByRole('button');
    await expect(buttons).toHaveCount(5);
    await expect(mobileSections.getByRole('button',{name:'Пробуждения',exact:true})).toBeVisible();
    for(let index=0;index<5;index++) {
      await expect(buttons.nth(index).locator('[data-slot="leadingIcon"]')).toBeVisible();
      if(index) assert.ok((await buttons.nth(index).boundingBox()).y>=(await buttons.nth(index-1).boundingBox()).y+(await buttons.nth(index-1).boundingBox()).height);
    }
    assert.ok((await mobileSections.boundingBox()).width<=56);
    await expect(menu.getByRole('button',{name:'Профиль',exact:true})).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-section-menu-mobile.png',animations:'disabled'});
    await mobileSections.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await expect(mobileSections.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/})).toHaveAttribute('aria-current','page');
    await page.screenshot({path:'/tmp/kodrik-sidebar-webhooks-mobile.png',animations:'disabled'});
    await menu.getByRole('navigation',{name:'Список вебхуков'}).getByRole('button',{name:'Навигационный вебхук',exact:true}).click();
    await expect(menu).toHaveCount(0);
    await expect(page.getByLabel('Название вебхука',{exact:true})).toHaveValue('Навигационный вебхук');
    assert.equal((await page.locator('[id$="-panel-chat"]').boundingBox()).x,0);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
    await page.screenshot({path:'/tmp/kodrik-section-rail-mobile.png',animations:'disabled'});
    await page.getByRole('button',{name:'Удалить вебхук',exact:true}).click();
    await page.getByRole('button',{name:'Подтвердить удаление',exact:true}).click();
    await page.getByRole('button',{name:'Показать вебхуки',exact:true}).click();
    await mobileSections.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await expect(menu.getByRole('navigation',{name:'История диалогов'})).toBeVisible();
    const mobileLogo=await menu.getByRole('link',{name:'kodrik',exact:true}).boundingBox();
    const mobileHistory=await menu.getByRole('navigation',{name:'История диалогов'}).boundingBox();
    const mobileCreate=await createAction.boundingBox();
    const mobileSearch=await menu.getByRole('button',{name:'Поиск диалогов',exact:true}).boundingBox();
    const close=menu.locator('[data-slot="toggle"]');
    const mobileClose=await close.boundingBox();
    assert.ok(Math.abs(mobileLogo.x-mobileHistory.x)<1,'Logo aligns with the sidebar content');
    assert.ok(mobileClose.x>=mobileLogo.x+mobileLogo.width && mobileSearch.y>=mobileClose.y+mobileClose.height,'Search sits on the second header row');
    assert.ok(Math.abs(mobileClose.x+mobileClose.width-mobileHistory.x-mobileHistory.width)<1,'Close aligns with the right content edge');
    assert.ok(mobileCreate.y>=mobileLogo.y+mobileLogo.height && Math.abs(mobileCreate.x-mobileHistory.x)<1 && Math.abs(mobileCreate.width-mobileHistory.width)<1,'Mobile create fills the content width below the header');
    await page.screenshot({path:'/tmp/kodrik-sidebar-chat-mobile.png',animations:'disabled'});
    await close.click();
    await expect(menu).toHaveCount(0);
    await expect(composer).toHaveText('Черновик между разделами');
    await page.setViewportSize({width:1280,height:900});
    await expect(menu).toHaveCount(0);
    await expect(page.locator('.sidebar-header-actions').first().getByRole('button',{name:'Поиск диалогов',exact:true})).toHaveCount(1);
    await expect(createAction).toBeVisible();
    await page.setViewportSize({width:390,height:844});
    await page.keyboard.press('Escape');
    await expect(menu).toHaveCount(0);
    await expect(composer).toHaveText('Черновик между разделами');
  } finally {await browser.close();}
});

test('page deletion confirms, keeps failed attempts and clears selected pages on desktop and mobile', {timeout:60000},async()=>{
  for(const slug of ['delete-desktop','delete-mobile']) {
    const release=crypto.randomUUID();
    const directory=join(storage,'pages','releases',slug,release);
    await mkdir(directory,{recursive:true});
    await writeFile(join(directory,'index.html'),`<!doctype html><h1>${slug}</h1>`);
    await mkdir(join(storage,'pages','manifests'),{recursive:true});
    await writeFile(join(storage,'pages','manifests',`${slug}.json`),JSON.stringify({release,visibility:'public',document:false}));
  }
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/pages/delete-desktop',base).href);
    await expect(page.locator('iframe[title="delete-desktop"]')).toBeVisible();
    const remove=page.getByRole('button',{name:'Удалить страницу «delete-desktop»',exact:true});
    await expect(remove).toHaveCSS('opacity','0');
    await remove.locator('..').hover();
    await expect(remove).toHaveCSS('opacity','1');
    await page.mouse.move(1000,400);
    await expect(remove).toHaveCSS('opacity','0');
    await remove.focus();
    await expect(remove).toHaveCSS('opacity','1');
    await remove.click();
    const confirmation=page.getByRole('dialog',{name:'Удалить страницу?',exact:true});
    await expect(confirmation).toContainText('delete-desktop');
    await confirmation.getByRole('button',{name:'Отмена',exact:true}).click();
    await expect(remove).toBeVisible();
    assert.equal((await fetch(new URL('pages/delete-desktop/',base))).status,200);
    await remove.click();
    await page.route('**/api/pages/delete-desktop',route=>route.fulfill({status:503,body:''}));
    await confirmation.getByRole('button',{name:'Подтвердить удаление',exact:true}).click();
    await expect(confirmation.getByRole('alert')).toContainText('Не удалось удалить страницу. Попробуйте ещё раз.');
    await expect(page.locator('iframe[title="delete-desktop"]')).toHaveCount(1);
    await page.unroute('**/api/pages/delete-desktop');
    await confirmation.getByRole('button',{name:'Подтвердить удаление',exact:true}).click();
    await expect(confirmation).toHaveCount(0);
    await expect(remove).toHaveCount(0);
    await expect(page.locator('iframe[title="delete-desktop"]')).toHaveCount(0);
    await expect(page).toHaveURL(new URL('app/pages',base).href);
    assert.equal((await fetch(new URL('pages/delete-desktop/',base))).status,404);
    await page.reload();
    await expect(remove).toHaveCount(0);
    const mobile=await signedPage(browser,{viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await mobile.goto(new URL('app/pages',base).href);
    await mobile.getByRole('button',{name:'Показать страницы',exact:true}).click();
    const mobileRemove=mobile.getByRole('dialog').getByRole('button',{name:'Удалить страницу «delete-mobile»',exact:true});
    await expect(mobileRemove).toHaveCSS('opacity','1');
    await mobileRemove.click();
    const mobileConfirmation=mobile.getByRole('dialog',{name:'Удалить страницу?',exact:true});
    await expect(mobileConfirmation).toBeVisible();
    await mobile.screenshot({path:'/tmp/kodrik-delete-page-mobile.png',animations:'disabled'});
    await mobileConfirmation.getByRole('button',{name:'Подтвердить удаление',exact:true}).click();
    await expect(mobileConfirmation).toHaveCount(0);
    await mobile.getByRole('button',{name:'Показать страницы',exact:true}).click();
    await expect(mobileRemove).toHaveCount(0);
    assert.equal((await fetch(new URL('pages/delete-mobile/',base))).status,404);
    assert.equal(await mobile.evaluate(()=>document.documentElement.scrollWidth<=innerWidth),true);
  } finally {await browser.close();}
});

test('page and webhook links restore selections on reload and in a fresh tab', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await page.getByRole('button',{name:'Страницы',exact:true}).click();
    await page.getByRole('navigation',{name:'Каталог страниц'}).getByRole('button',{name:/^Дневник питания/}).click();
    await expect.poll(()=>new URL(page.url()).pathname).toBe(new URL('app/pages/nutrition',base).pathname);
    assert.equal(new URL(page.url()).search,'');
    const pageUrl=page.url();
    await page.reload();
    await expect(page.getByRole('region',{name:'Просмотр страницы'}).getByRole('table')).toBeVisible();
    await page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await page.getByRole('button',{name:'Создать вебхук',exact:true}).click();
    await page.getByLabel('Название вебхука',{exact:true}).fill('Вебхук по ссылке');
    await page.getByLabel('Инструкция агенту',{exact:true}).fill('Диагностика события.');
    await page.getByRole('button',{name:'Сохранить вебхук',exact:true}).click();
    await expect(page.getByLabel('Bearer-токен',{exact:true})).toHaveValue(/[0-9a-f]{64}/);
    const token=await page.getByLabel('Bearer-токен',{exact:true}).inputValue();
    await expect(page).toHaveURL(/\/app\/webhooks\/[^/]+$/);
    const hookUrl=page.url();
    assert.equal(hookUrl.includes(token),false);
    const anonymous=await browser.newPage({locale:'ru-RU'});
    await anonymous.goto(hookUrl);
    await expect(anonymous.getByLabel('Пароль',{exact:true})).toBeVisible();
    await expect(anonymous.locator('input[name="return_to"]')).toHaveValue(new URL(hookUrl).pathname+new URL(hookUrl).search);
    await anonymous.close();
    await page.reload();
    await expect(page.getByLabel('Название вебхука',{exact:true})).toHaveValue('Вебхук по ссылке');
    await expect(page.getByLabel('Инструкция агенту',{exact:true})).toHaveValue('Диагностика события.');
    await expect(page.getByLabel('Bearer-токен',{exact:true})).toHaveCount(0);
    await page.getByRole('button',{name:'Страницы',exact:true}).click();
    await page.getByRole('navigation',{name:'Каталог страниц'}).getByRole('button',{name:/^Дневник питания/}).click();
    await expect(page).toHaveURL(pageUrl);
    await expect(page.getByRole('region',{name:'Просмотр страницы'}).getByRole('table')).toBeVisible();
    const fresh=await signedPage(browser);
    await fresh.goto(hookUrl);
    await expect(fresh.getByLabel('Название вебхука',{exact:true})).toHaveValue('Вебхук по ссылке');
    await fresh.getByRole('button',{name:'Удалить вебхук',exact:true}).click();
    await fresh.getByRole('button',{name:'Подтвердить удаление',exact:true}).click();
    await expect(fresh).toHaveURL(new URL('app/webhooks',base).href);
    await fresh.goto(hookUrl);
    await expect(fresh.getByRole('alert')).toContainText('Вебхук удалён или не найден.');
    await expect(fresh.getByLabel('Название вебхука',{exact:true})).toHaveCount(0);
    await fresh.goto(new URL('app/pages/does-not-exist',base).href);
    await expect(fresh.getByRole('alert')).toContainText('Страница удалена или не найдена.');
    await expect(fresh.getByRole('region',{name:'Просмотр страницы'}).getByRole('table')).toHaveCount(0);
    await fresh.route('**/api/webhooks',route=>route.fulfill({status:503,body:''}));
    await fresh.goto(hookUrl);
    await expect(fresh.getByRole('alert')).toContainText('503');
    await fresh.unroute('**/api/webhooks');
    await fresh.getByRole('button',{name:'Повторить',exact:true}).click();
    await expect(fresh.getByRole('alert')).toContainText('Вебхук удалён или не найден.');
  } finally {await browser.close();}
});

test('a delayed new conversation response cannot override a newer section', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  let release=()=>{};
  let created;
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/pages/nutrition',base).href);
    await expect(page.getByRole('region',{name:'Просмотр страницы'}).getByRole('table')).toBeVisible();
    await page.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    let started;const creating=new Promise(resolve=>{started=resolve});
    const pending=new Promise(resolve=>{release=resolve});
    await page.route('**/api/chat/sessions',async route=>{
      if(route.request().method()!=='POST') return route.continue();
      started();await pending;await route.continue();
    });
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await input.fill('Deferred navigation');await input.press('Enter');await creating;
    await page.getByRole('button',{name:'Страницы',exact:true}).click();
    await expect(page.getByRole('region',{name:'Просмотр страницы'})).toBeVisible();
    const completed=page.waitForResponse(response=>response.request().method()==='POST' && response.url().endsWith('/api/chat/sessions'));
    release();created=(await(await completed).json()).id;
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    await expect(page).toHaveURL(new URL('app/pages/nutrition',base).href);
    await expect(page.getByRole('region',{name:'Просмотр страницы'})).toBeVisible();
  } finally {
    release();await browser.close();
    // The abandoned request created only a draft, never a listed conversation.
  }
});

test('composer edits Markdown tables and preserves formatting in drafts and sent messages', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await pasteText(input,'**План**\n\n| Задача | Статус |\n| --- | --- |\n| Проверка | Готово |');
    await expect(input.locator('strong')).toHaveText('План');
    await expect(input.getByRole('table')).toBeVisible();
    await input.getByRole('cell',{name:'Готово',exact:true}).click();
    await page.keyboard.press('End');
    await page.keyboard.type('!');
    await page.reload();
    await expect(input.locator('strong')).toHaveText('План');
    await expect(input.getByRole('cell',{name:'Готово!',exact:true})).toBeVisible();
    await page.setViewportSize({width:390,height:844});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    const sent=page.waitForRequest(request=>request.method()==='POST' && request.url().endsWith('/api/chat/send'));
    await input.press('Enter');
    const payload=(await sent).postDataJSON();
    assert.match(payload.text,/\*\*План\*\*/);
    assert.match(payload.text,/\| Проверка\s*\| Готово!\s*\|/);
    await expect(input).toHaveText('');
    await expect(page.locator('.message[data-role="user"]').getByRole('table')).toContainText('Готово!');
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('Markdown paste keeps inline text and code indentation in their editing context', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/chat',base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    const paste=text=>pasteText(input,text);
    await input.fill('beforeafter');
    for(let i=0;i<5;i++) await input.press('ArrowLeft');
    await paste('**X**');
    await expect(input.locator('p')).toHaveCount(1);
    await expect(input.locator('p')).toHaveText('beforeXafter');
    await expect(input.locator('strong')).toHaveText('X');
    await input.fill('');
    await paste('```js\nseed\n```');
    await input.locator('pre').click();
    await input.press('ControlOrMeta+ArrowLeft');
    await paste('  const a = 1\n  const b = 2\n');
    await expect(input.locator('pre code')).toHaveText('  const a = 1\n  const b = 2\nseed');
    await expect(input.locator('p')).toHaveText('');
  } finally {await browser.close();}
});

test('typing restores composer focus without losing the first character or cursor position', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const keyboard=await page.context().newCDPSession(page);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    for(const path of ['app/chat',`app/chat/${encodeURIComponent(id)}`]) {
      await page.goto(new URL(path,base).href);
      await expect(input).toBeFocused();
      for(const [key,text] of [['x','x'],['Shift+!','!'],['Space',' ']]) {
        await input.press('ControlOrMeta+a');await input.press('Backspace');
        await input.evaluate(el=>{document.dispatchEvent(new Event('selectionchange'));el.blur();});
        await page.keyboard.press(key);
        await expect(input).toBeFocused();
        await expect(input).toHaveText(text);
      }
      await input.fill('до конца');
      const draftId=path==='app/chat'?'new':id;
      await expect.poll(()=>page.evaluate(id=>JSON.parse(sessionStorage.getItem(`kodrik.draft.${id}`)||'null')?.text,draftId)).toBe('до конца');
      await page.reload();
      await expect(input).toBeFocused();
      await input.evaluate(el=>{const range=document.createRange();const text=el.querySelector('p').firstChild;range.setStart(text,2);range.setEnd(text,3);getSelection().removeAllRanges();getSelection().addRange(range);document.dispatchEvent(new Event('selectionchange'));el.blur();});
      await keyboard.send('Input.dispatchKeyEvent',{type:'keyDown',key:'Ж',text:'Ж',code:'Semicolon',modifiers:8});
      await keyboard.send('Input.dispatchKeyEvent',{type:'keyUp',key:'Ж',code:'Semicolon'});
      await expect(input).toHaveText('доЖконца');
      await page.keyboard.press('ControlOrMeta+z');
      await expect(input).toHaveText('до конца');
      await page.reload();
      await expect(input).toHaveText('до конца');
    }
  } finally {await browser.close();}
});

test('composer focus recovery respects other fields, shortcuts, overlays and hidden chat', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
    await request('send',{id,text:'Сохранённый диалог'});
    await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.locator('[role="textbox"][aria-label="Сообщение"]');
    await input.fill('Черновик');
    await input.evaluate(el=>el.blur());
    for(const key of ['Control+x','Meta+x','Alt+x','ArrowLeft','Escape','Enter','Tab']) {
      await page.keyboard.press(key);
      await expect(input).not.toBeFocused();
      await expect(input).toHaveText('Черновик');
    }
    await page.evaluate(()=>{
      document.activeElement?.blur();
      document.body.addEventListener('keydown',event=>event.preventDefault(),{once:true});
    });
    await page.keyboard.press('x');
    await expect(input).not.toBeFocused();
    await expect(input).toHaveText('Черновик');
    await page.evaluate(()=>document.body.dispatchEvent(new KeyboardEvent('keydown',{key:'x',isComposing:true,bubbles:true})));
    await expect(input).not.toBeFocused();
    await page.keyboard.press('Control+f');
    const search=page.getByRole('textbox',{name:'Поиск в диалоге',exact:true});
    await expect(search).toBeFocused();
    await page.keyboard.type('query');
    await expect(search).toHaveValue('query');
    await expect(input).toHaveText('Черновик');
    await page.getByRole('button',{name:'Закрыть поиск',exact:true}).click();
    await page.keyboard.press('Control+f');
    await expect(search).toBeVisible();
    await expect(input).toHaveText('Черновик');
    await page.getByRole('button',{name:'Закрыть поиск',exact:true}).click();
    await page.getByRole('button',{name:'Переименовать диалог',exact:true}).click();
    const title=page.getByRole('textbox',{name:'Название диалога',exact:true});
    await title.fill('Название');
    await page.keyboard.type('x');
    await expect(title).toHaveValue('Названиеx');
    await page.getByRole('dialog').getByRole('button',{name:'Отмена',exact:true}).focus();
    await page.keyboard.press('x');
    await expect(input).not.toBeFocused();
    await expect(input).toHaveText('Черновик');
    await page.getByRole('dialog').getByRole('button',{name:'Отмена',exact:true}).click();
    await page.locator('.sidebar-row').filter({has:page.locator(`[data-conversation-id="${id}"]`)}).getByRole('button',{name:/Действия с диалогом/}).click();
    await page.keyboard.press('x');
    await expect(page.getByRole('menu')).toBeVisible();
    await expect(input).not.toBeFocused();
    await expect(input).toHaveText('Черновик');
    await page.keyboard.press('Escape');
    await page.getByRole('button',{name:'Страницы',exact:true}).click();
    await expect(input).toBeHidden();
    await page.evaluate(()=>document.activeElement?.blur());
    await page.keyboard.press('x');
    await expect(input).not.toBeFocused();
    await page.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await expect(input).toHaveText('Черновик');
  } finally {await browser.close();}
});

test('home composer starts one conversation and moves down without replacing the input', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),created=[],sent=[];
    page.on('request',request=>{
      if(request.method()==='POST' && new URL(request.url()).pathname.endsWith('/api/chat/sessions')) created.push(request);
      if(request.method()==='POST' && new URL(request.url()).pathname.endsWith('/api/chat/send')) sent.push(request);
    });
    await page.goto(new URL('app/chat',base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeFocused();
    await expect(input).toBeEditable();
    await expect(input).toHaveAttribute('autocomplete','off');
    assert.equal(await input.evaluate(el=>el.closest('form')),null);
    await expect(input).toHaveJSProperty('enterKeyHint','send');
    assert.equal(created.length,0);
    const view=await page.getByRole('region',{name:'Разговор с Кодриком'}).boundingBox();
    const centered=await page.getByTestId('chat-composer').boundingBox();
    assert.ok(Math.abs(centered.y+centered.height/2-view.y-view.height/2)<30,'Home composer is centered');
    await input.fill('Первый вопрос с главной');
    await page.reload();
    await expect(input).toHaveText('Первый вопрос с главной');
    await input.evaluate(element=>element.dataset.homeInput='preserved');
    await page.screenshot({path:'/tmp/kodrik-home-composer-desktop.png',fullPage:true,animations:'disabled'});
    await input.press('Enter');await input.press('Enter');
    await expect(page).toHaveURL(/\/app\/chat\/[^/]+$/);
    await expect(page.locator('.message').getByText('Первый вопрос с главной',{exact:true})).toHaveCount(1);
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
    assert.equal(created.length,1);assert.equal(sent.length,1);
    await expect(input).toHaveAttribute('data-home-input','preserved');
    await expect(input).toBeFocused();
    await expect(input).toHaveText('');
    await expect.poll(async()=> (await input.boundingBox()).y).toBeGreaterThan(centered.y+100);
    await page.screenshot({path:'/tmp/kodrik-home-composer-started.png',fullPage:true,animations:'disabled'});
  } finally {await browser.close();}
});

test('mobile app keeps its shell still during swipes while content and normal pages remain scrollable', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=>(await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    const input=await page.context().newCDPSession(page);
    const swipe=(x,y,distance)=>input.send('Input.synthesizeScrollGesture',{x,y,yDistance:distance,gestureSourceType:'touch',preventFling:true});
    // Emulate the extra document scroll range exposed by iOS standalone mode.
    const addRootOverflow=()=>page.evaluate(()=>{
      const spacer=document.createElement('div');spacer.style.height='200vh';document.body.append(spacer);
    });
    await page.goto(base);
    await expect(page.getByRole('link',{name:'Установка и настройка',exact:true})).toBeVisible();
    await addRootOverflow();
    await swipe(200,600,-300);
    await expect.poll(()=>page.evaluate(()=>scrollY)).toBeGreaterThan(0);
    await page.goto(new URL('app/chat',base).href);
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(composer).toBeVisible();
    await composer.fill('Черновик после свайпа');
    await addRootOverflow();
    await swipe(200,600,-300);
    assert.equal(await page.evaluate(()=>scrollY),0);
    await swipe(200,200,300);
    assert.equal(await page.evaluate(()=>scrollY),0);
    await expect(composer).toHaveText('Черновик после свайпа');
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const transcript=page.getByTestId('chat-transcript');
    await expect(page.getByRole('heading',{name:'Дневник питания',exact:true})).toBeAttached();
    await transcript.evaluate(el=>{el.scrollTop=0;el.dispatchEvent(new Event('scroll'));});
    await swipe(4,500,-250);
    await expect.poll(()=>transcript.evaluate(el=>el.scrollTop)).toBeGreaterThan(0);
    await expect(page.getByRole('dialog')).toHaveCount(0);
    assert.equal(await page.evaluate(()=>scrollY),0);
  } finally {await browser.close();}
});

test('mobile sidebar opens with a left-edge swipe over a dimmed screen', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    const input=await page.context().newCDPSession(page);
    const swipe=async(points,end='touchEnd')=>{
      await input.send('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{...points[0],id:1}]});
      for(const point of points.slice(1)) await input.send('Input.dispatchTouchEvent',{type:'touchMove',touchPoints:[{...point,id:1}]});
      await input.send('Input.dispatchTouchEvent',{type:end,touchPoints:[]});
    };
    await page.goto(new URL('app/chat',base).href);
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true,includeHidden:true});
    await expect(composer).toBeEditable();
    await composer.fill('Черновик после открытия меню');
    const dialog=page.getByRole('dialog');
    for(const points of [
      [{x:4,y:300},{x:5,y:280},{x:6,y:200}],
      [{x:150,y:300},{x:180,y:300},{x:260,y:300}],
      [{x:4,y:300},{x:20,y:300},{x:40,y:300}],
    ]) {
      await swipe(points);
      await expect(dialog).toHaveCount(0);
    }
    await swipe([{x:4,y:300},{x:20,y:300}],'touchCancel');
    await input.send('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{x:4,y:300,id:1},{x:10,y:350,id:2}]});
    await input.send('Input.dispatchTouchEvent',{type:'touchMove',touchPoints:[{x:100,y:300,id:1},{x:110,y:350,id:2}]});
    await input.send('Input.dispatchTouchEvent',{type:'touchEnd',touchPoints:[]});
    await expect(dialog).toHaveCount(0);
    for(const width of [320,390,768]) {
      await page.setViewportSize({width,height:844});
      const before=await composer.boundingBox();
      await swipe([{x:4,y:300},{x:20,y:300},{x:50,y:302},{x:100,y:304}]);
      await expect(dialog).toBeVisible();
      await expect(async()=>{
        const panel=await dialog.boundingBox();
        assert.equal(Math.round(panel.x),0);
        assert.ok(panel.width<=width-48,`visible backdrop at ${width}px: ${panel.width}`);
        assert.equal(Math.round(panel.height),844);
      }).toPass();
      const rail=await dialog.getByRole('navigation',{name:'Разделы',exact:true}).boundingBox();
      const history=await dialog.getByRole('navigation',{name:'История диалогов',exact:true}).boundingBox();
      assert.ok(rail.width<=56 && history.x>=rail.x+rail.width,'Swipe opens the navigation rail and history side by side');
      const logo=await dialog.getByRole('link',{name:'kodrik',exact:true}).boundingBox();
      const search=await dialog.getByRole('button',{name:'Поиск диалогов',exact:true}).boundingBox();
      const close=await dialog.locator('[data-slot="toggle"]').boundingBox();
      assert.ok(Math.abs(logo.x-history.x)<1 && close.x>=logo.x+logo.width && search.y>=close.y+close.height,`Header controls fit in two rows at ${width}px`);
      assert.ok(Math.abs(close.x+close.width-history.x-history.width)<1,`Close stays at the right content edge at ${width}px`);
      await expect(dialog.getByRole('button',{name:'Профиль',exact:true})).toBeVisible();
      const after=await composer.boundingBox();
      assert.equal(after.x,before.x);
      assert.equal(after.width,before.width);
      const backdrop=await page.evaluate(()=>{
        const element=document.elementFromPoint(innerWidth-10,300);
        const canvas=document.createElement('canvas'),context=canvas.getContext('2d');
        context.fillStyle=getComputedStyle(element).backgroundColor;
        context.fillRect(0,0,1,1);
        return {slot:element.dataset.slot,color:Array.from(context.getImageData(0,0,1,1).data)};
      });
      assert.equal(backdrop.slot,'overlay');
      assert.deepEqual(backdrop.color.slice(0,3),[0,0,0]);
      assert.ok(backdrop.color[3]>0 && backdrop.color[3]<255);
      await page.screenshot({path:`/tmp/kodrik-kod-5-menu-${width}.png`,animations:'disabled'});
      await page.touchscreen.tap(width-10,300);
      await expect(dialog).toHaveCount(0);
      await expect(composer).toHaveText('Черновик после открытия меню');
    }
    await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await expect(dialog).toBeVisible();
    assert.ok((await dialog.boundingBox()).width<768);
    await page.keyboard.press('Escape');
    await expect(dialog).toHaveCount(0);
    await page.setViewportSize({width:1280,height:844});
    await swipe([{x:4,y:300},{x:30,y:300},{x:100,y:300}]);
    await expect(dialog).toHaveCount(0);

    const release=crypto.randomUUID();
    const directory=join(storage,'pages','releases','legacy-swipe',release);
    await mkdir(directory,{recursive:true});
    await mkdir(join(storage,'pages','manifests'),{recursive:true});
    await writeFile(join(directory,'index.html'),'<!doctype html><meta name="viewport" content="width=device-width,initial-scale=1"><button style="width:100px;height:44px">Touch control</button><div style="height:2000px">Legacy swipe page</div>');
    await writeFile(join(storage,'pages','manifests','legacy-swipe.json'),JSON.stringify({release,visibility:'private',document:false}));
    await page.setViewportSize({width:390,height:844});
    await page.goto(new URL('app/pages/legacy-swipe',base).href);
    const frame=page.frameLocator('iframe[title="legacy-swipe"]');
    await expect(frame.getByRole('button',{name:'Touch control',exact:true})).toBeVisible();
    await swipe([{x:4,y:300},{x:20,y:300},{x:50,y:302},{x:100,y:304}]);
    await expect(dialog).toBeVisible();
    await page.touchscreen.tap(380,300);
    await expect(dialog).toHaveCount(0);
    await input.send('Input.synthesizeScrollGesture',{x:4,y:500,yDistance:-200,gestureSourceType:'touch',preventFling:true});
    await expect.poll(()=>frame.locator('html').evaluate(el=>el.ownerDocument.scrollingElement.scrollTop)).toBeGreaterThan(0);
    await expect(dialog).toHaveCount(0);
    await frame.getByRole('button',{name:'Touch control',exact:true}).tap();
    await expect(frame.getByRole('button',{name:'Touch control',exact:true})).toBeFocused();
  } finally {await browser.close();}
});

test('home composer keeps failed drafts and starts mobile conversations with attachments only', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await page.goto(new URL('app/chat',base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    const composer=page.getByTestId('chat-composer');
    await expect.poll(()=>composer.evaluate(el=>Math.round(el.parentElement.getBoundingClientRect().bottom-el.getBoundingClientRect().bottom))).toBe(0);
    await page.screenshot({path:'/tmp/kodrik-home-composer-mobile.png',fullPage:true,animations:'disabled'});
    await input.fill('Сохранить при ошибке');
    await page.route('**/api/chat/sessions',route=>route.request().method()==='POST'?route.fulfill({status:503,json:{error:'Unavailable'}}):route.continue());
    await input.press('Enter');
    await expect(page.getByRole('alert')).toBeVisible();
    await expect(input).toHaveText('Сохранить при ошибке');
    await expect(input).toBeEditable();
    assert.equal(new URL(page.url()).search,'');
    await page.unroute('**/api/chat/sessions');
    await input.fill('');
    await page.getByRole('button',{name:'Прикрепить файлы и фото',exact:true}).click();
    await page.locator('input[type=file]').setInputFiles({name:'first.txt',mimeType:'text/plain',buffer:Buffer.from('first attachment')});
    await expect(page.getByText('first.txt',{exact:true})).toBeVisible();
    await expect(page.getByText('first.txt',{exact:true})).toBeInViewport();
    await page.screenshot({path:'/tmp/kodrik-home-composer-attachment-mobile.png',fullPage:true,animations:'disabled'});
    await input.press('Enter');
    await expect(page).toHaveURL(/\/app\/chat\/[^/]+$/);
    await expect(page.locator('.message').getByRole('link',{name:'first.txt',exact:true})).toBeVisible();
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
    await expect(input).toHaveText('');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  } finally {await browser.close();}
});

test('conversation menus appear on hover or focus and pins survive reload', {timeout:60000},async()=>{
  const older=await(await request('sessions',{})).json();
  await request('send',{id:older.id,text:'Старый диалог'});
  await expect.poll(async()=> (await(await request(`sessions/${older.id}/run`)).json()).busy).toBe(false);
  const newer=await(await request('sessions',{})).json();
  await request('send',{id:newer.id,text:'Новый сохранённый диалог'});
  await expect.poll(async()=> (await(await request(`sessions/${newer.id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/chat',base).href);
    const rows=page.locator('nav[aria-label="История диалогов"] [data-conversation-id]');
    const row=page.locator('.sidebar-row').filter({has:page.locator(`[data-conversation-id="${older.id}"]`)});
    const actions=row.locator('button[aria-label^="Действия с диалогом"]');
    await actions.waitFor();
    await page.mouse.move(900,500);
    await expect.poll(()=>actions.evaluate(el=>getComputedStyle(el).opacity)).toBe('0');
    await row.hover();
    await expect.poll(()=>actions.evaluate(el=>getComputedStyle(el).opacity)).toBe('1');
    await page.mouse.move(900,500);
    await actions.focus();
    await expect.poll(()=>actions.evaluate(el=>getComputedStyle(el).opacity)).toBe('1');
    await actions.click();
    await page.getByRole('menuitem',{name:'Закрепить диалог',exact:true}).click();
    await expect(rows.first()).toHaveAttribute('data-conversation-id',older.id);
    await expect(page.locator('[role="menu"]')).toHaveCount(0);
    await page.mouse.move(900,500);
    await page.screenshot({path:'/tmp/kodrik-chat-pins-desktop.png',fullPage:true});
    await page.reload();
    await expect(rows.first()).toHaveAttribute('data-conversation-id',older.id);
    await row.hover();await actions.click();
    await expect(page.getByRole('menuitem',{name:'Открепить диалог',exact:true})).toBeVisible();
    await page.mouse.move(900,500);
    await expect.poll(()=>actions.evaluate(el=>getComputedStyle(el).opacity)).toBe('1');
    await page.getByRole('menuitem',{name:'Открепить диалог',exact:true}).click();
    await expect(rows.first()).toHaveAttribute('data-conversation-id',newer.id);
    const context=await browser.newContext({locale:'ru-RU',viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    const [name,...value]=cookie.split('=');await context.addCookies([{name,value:value.join('='),url:base}]);
    const mobile=await context.newPage();await mobile.goto(new URL('app/chat',base).href);
    await mobile.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    const mobileActions=mobile.locator('.sidebar-row').filter({has:mobile.locator(`[data-conversation-id="${older.id}"]`)}).getByRole('button',{name:/Действия с диалогом/});
    await expect.poll(()=>mobileActions.evaluate(el=>getComputedStyle(el).opacity)).toBe('1');
    await mobileActions.click();await mobile.getByRole('menuitem',{name:'Закрепить диалог',exact:true}).click();
    await expect(mobile.locator('nav[aria-label="История диалогов"] [data-conversation-id]').first()).toHaveAttribute('data-conversation-id',older.id);
    await expect(mobile.locator('[role="menu"]')).toHaveCount(0);
    await mobile.screenshot({path:'/tmp/kodrik-chat-pins-mobile.png',fullPage:true});
    await mobileActions.click();await mobile.getByRole('menuitem',{name:'Открепить диалог',exact:true}).click();
  } finally {await browser.close();}
});

test('message timestamps use the browser timezone and survive reload', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'Проверка времени сообщений'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const snapshot=await(await request(`sessions/${id}/run`)).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU',timezoneId:'Europe/Moscow'});
    await page.context().addCookies([{name:cookie.split('=')[0],value:cookie.split('=')[1],url:base}]);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    for(const message of snapshot.messages) {
      const item=page.locator('.message').filter({has:page.getByText(message.parts[0].text,{exact:true})});
      const time=item.locator('time');
      await time.waitFor({state:'attached'});
      await page.mouse.move(0,0);
      await expect(time).toBeHidden();
      await item.hover();
      await expect(time).toBeVisible();
      await expect(time).toHaveAttribute('datetime',message.created_at);
      await expect(time).toHaveText(`Сегодня, ${new Intl.DateTimeFormat('ru-RU',{
        timeStyle:'short',timeZone:'Europe/Moscow',
      }).format(new Date(message.created_at))}`);
      if(message.role==='user') {
        const stamp=await time.boundingBox();
        const edit=await item.getByRole('button',{name:'Редактировать сообщение',exact:true}).boundingBox();
        assert.ok(stamp.x+stamp.width<=edit.x,'Timestamp sits to the left of edit');
        assert.ok(Math.abs(stamp.y+stamp.height/2-edit.y-edit.height/2)<2,'Timestamp aligns with edit');
      }
      await page.mouse.move(0,0);
      await expect(time).toBeHidden();
    }
    const timestamps=await page.locator('.message time').allTextContents();
    await page.reload();
    await expect(page.locator('.message time')).toHaveText(timestamps);
    await page.locator('.message[data-role="user"]').hover();
    await page.screenshot({path:'/tmp/kodrik-chat-timestamps-desktop.png',fullPage:true});
    await page.setViewportSize({width:390,height:844});
    await page.mouse.move(0,0);
    await expect(page.locator('.message time').first()).toBeHidden();
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-chat-timestamps-mobile.png',fullPage:true});
  } finally {await browser.close();}
});

test('long messages stay fully visible with search, editing, code and live text', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const text='## Начало сообщения\n\n**Важное** и *выделенное*.\n\n```js\nconst answer = 42;\n```\n\n'+ 'Подробное объяснение с сохранённым форматированием. '.repeat(30)+'\n\n**Полный текст** [Конец сообщения](https://example.com/end)';
    const code=JSON.stringify({items:Array.from({length:15},(_,index)=>index),last:'code-tail'});
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:'fold-user',role:'user',parts:[{type:'text',text},{type:'file',filename:'report.txt',url:'/kodrik/report.txt',mediaType:'text/plain'}]},
      {id:'fold-assistant',role:'assistant',parts:[{type:'text',text}]},
      {id:'fold-code',role:'user',parts:[{type:'text',text:code,format:'code'}]},
      {id:'fold-short',role:'assistant',parts:[{type:'text',text:'Короткий ответ'}]},
    ]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const user=page.locator('[data-message-id="fold-user"]'),assistant=page.locator('[data-message-id="fold-assistant"]'),payload=page.locator('[data-message-id="fold-code"]');
    await expect(page.getByRole('button',{name:/^(Развернуть|Свернуть) сообщение$/})).toHaveCount(0);
    for(const message of [user,assistant]) {
      await expect(message.locator('h2')).toHaveText('Начало сообщения');
      await expect(message.locator('strong').first()).toHaveText('Важное');
      await expect(message.locator('em')).toHaveText('выделенное');
      await expect(message.locator('pre > code')).toHaveText('const answer = 42;');
      const content=message.locator('[data-search-text]');
      assert.ok(await content.evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight),'Full Markdown is accessible without clipping');
      const tail=message.locator('a[href="https://example.com/end"]');
      await expect(tail).toBeVisible();
      await tail.evaluate(el=>el.focus());
      await expect(tail).toBeFocused();
    }
    await expect(user.getByRole('link',{name:'report.txt',exact:true})).toBeVisible();
    await expect(page.locator('[data-message-id="fold-short"]')).toHaveText('Короткий ответ');
    await expect(user.getByRole('link',{name:'Конец сообщения',exact:true})).toBeVisible();
    await expect(user.locator('strong').last()).toHaveText('Полный текст');
    await expect(payload.locator('pre')).toContainText('  "items": [\n');
    await expect(payload.locator('pre')).toContainText('"last": "code-tail"');
    assert.ok(await payload.locator('[data-search-text]').evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight));
    await user.getByRole('button',{name:'Редактировать сообщение',exact:true}).click();
    await expect(user.getByRole('textbox',{name:'Редактирование сообщения',exact:true})).toHaveValue(text);
    await user.getByRole('button',{name:'Отмена',exact:true}).click();
    await page.keyboard.press('Control+f');
    await page.getByRole('textbox',{name:'Поиск в диалоге',exact:true}).fill('Конец сообщения');
    await expect(user.getByRole('link',{name:'Конец сообщения',exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Следующее совпадение',exact:true}).click();
    await expect(assistant.getByRole('link',{name:'Конец сообщения',exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Закрыть поиск',exact:true}).click();
    await expect(assistant.getByRole('link',{name:'Конец сообщения',exact:true})).toBeVisible();
    await page.setViewportSize({width:390,height:844});
    for(const message of [user,assistant,payload]) assert.ok(await message.locator('[data-search-text]').evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight));
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-long-messages-mobile.png',fullPage:true});
    snapshot.busy=true;snapshot.phase='NeedModel';snapshot.live.current={status:'Active',text};
    await page.reload();
    const live=page.locator('[data-message-id="partial"]');
    await expect(live.getByRole('link',{name:'Конец сообщения',exact:true})).toBeVisible();
    assert.ok(await live.locator('[data-search-text]').evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight));
    await expect(page.getByRole('button',{name:/^(Развернуть|Свернуть) сообщение$/})).toHaveCount(0);
  } finally {await browser.close();}
});

test('long messages stay fully visible through completion, reconnect and reopening the conversation', {timeout:60000},async()=>{
  const conversation=await(await request('sessions',{})).json();
  const {id}=conversation;
  const other=await(await request('sessions',{})).json();
  for(const sessionId of [id,other.id]) {
    await request('send',{id:sessionId,text:'Сохранённый диалог'});
    await expect.poll(async()=> (await(await request(`sessions/${sessionId}/run`)).json()).busy).toBe(false);
  }
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const text='## Новый ответ\n\n'+'Подробное объяснение. '.repeat(60)+'\n\n[Последняя строка](https://example.com/new-tail)';
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:'existing',role:'assistant',parts:[{type:'text',text}]},
    ]};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.locator('[data-message-id="existing"]').getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();

    snapshot.busy=true;snapshot.phase='NeedModel';snapshot.revision++;
    snapshot.queued=[{id:'fresh-queued',text}];
    snapshot.live.current={attempt:1,status:'Active',text};
    const queued=page.locator('[data-message-id="fresh-queued"]');
    await expect(queued.getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();
    assert.ok(await queued.locator('[data-search-text]').evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight));
    await expect(page.locator('[data-message-id="partial"]').getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();

    snapshot.busy=false;snapshot.phase='Completed';snapshot.revision++;snapshot.queued=[];snapshot.live.current=null;
    snapshot.messages.push({id:'fresh-user',role:'user',parts:[{type:'text',text}]},{id:'fresh-assistant',role:'assistant',parts:[{type:'text',text}]});
    const user=page.locator('[data-message-id="fresh-user"]'),assistant=page.locator('[data-message-id="fresh-assistant"]');
    for(const message of [user,assistant]) {
      await expect(message.getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();
      assert.ok(await message.locator('[data-search-text]').evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight));
    }
    snapshot.revision++;
    snapshot.messages.push({id:'after-reconnect',role:'assistant',parts:[{type:'text',text:'После переподключения'}]});
    await expect(page.locator('[data-message-id="after-reconnect"]')).toHaveText('После переподключения');
    await expect(assistant.getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();
    await page.locator(`[data-conversation-id="${other.id}"]`).click();
    await expect(page).toHaveURL(new URL(`app/chat/${other.id}`,base).href);
    await page.locator(`[data-conversation-id="${id}"]`).click();
    for(const message of [user,assistant]) await expect(message.getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();

    await page.goto(new URL('app/chat',base).href);
    await page.route('**/api/chat/sessions',r=>r.request().method()==='POST'?r.fulfill({json:conversation}):r.continue());
    await page.route('**/api/chat/send',r=>r.fulfill({json:{}}));
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(composer).toBeEditable();
    await composer.fill(text);
    await composer.press('Enter');
    for(const message of [user,assistant]) await expect(message.getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();
    await page.reload();
    for(const message of [user,assistant]) {
      await expect(message.getByRole('link',{name:'Последняя строка',exact:true})).toBeVisible();
      assert.ok(await message.locator('[data-search-text]').evaluate(el=>!el.inert && el.scrollHeight<=el.clientHeight));
    }
    await expect(page.getByRole('button',{name:/^(Развернуть|Свернуть) сообщение$/})).toHaveCount(0);
  } finally {await browser.close();}
});

test('conversation search scrolls to matches and navigates in both directions', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],
      messages:Array.from({length:40},(_,index)=>({id:`${id}:${index}`,role:index%2?'assistant':'user',parts:[{type:'text',text:`Сообщение ${index}: ${index===2 || index===21?'Поисковый маяк':'Обычный текст'}`}]}))};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const transcript=page.getByTestId('chat-transcript');
    await expect(page.locator('.message')).toHaveCount(40);
    await expect.poll(()=>transcript.evaluate(el=>el.scrollHeight-el.scrollTop-el.clientHeight)).toBeLessThan(2);
    await page.keyboard.press('Control+f');
    const search=page.getByRole('textbox',{name:'Поиск в диалоге',exact:true});
    await search.fill('Поисковый маяк');
    const selected=page.locator('.message.search-match');
    const expectMatch=async text=>{
      await expect(selected).toContainText(text);
      await expect.poll(()=>selected.evaluate(el=>{
        const item=el.getBoundingClientRect(),view=el.closest('[data-testid="chat-transcript"]').getBoundingClientRect();
        return item.top>=view.top && item.bottom<=view.bottom;
      })).toBe(true);
    };
    await expectMatch('Сообщение 2:');
    await expect(selected).not.toHaveClass(/\bring-2\b/);
    await expect(selected.locator('[data-slot="content"]').first()).toHaveClass(/\bring-2\b/);
    await page.getByRole('button',{name:'Следующее совпадение',exact:true}).click();
    await expectMatch('Сообщение 21:');
    await page.getByRole('button',{name:'Предыдущее совпадение',exact:true}).click();
    await expectMatch('Сообщение 2:');
    await search.press('Enter');
    await expectMatch('Сообщение 21:');
    await search.press('Enter');
    await expectMatch('Сообщение 2:');
  } finally {await browser.close();}
});

test('chat formulas render with local fonts in both themes without changing code', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:390,height:844}}),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    const text=String.raw`\[ y = f(w_1x_1 + w_2x_2 + \dots + b) \]`+'\n\nInline $x^2$ and `$x^2$`.';
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:`${id}:0`,role:'assistant',parts:[{type:'text',text}]},
    ]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    await expect(page.locator('.message .katex')).toHaveCount(2);
    await expect(page.locator('.message .katex-display')).toBeVisible();
    await expect(page.locator('.message code')).toHaveText('$x^2$');
    for(const colorScheme of ['light','dark']) {
      await page.emulateMedia({colorScheme});
      assert.equal(await page.locator('.katex-mathml').first().evaluate(el=>getComputedStyle(el).position),'absolute');
      assert.equal(await page.evaluate(async()=>{await document.fonts.ready;return document.fonts.check('16px KaTeX_Main')}),true);
      await page.screenshot({path:`/tmp/kodrik-math-${colorScheme}.png`,fullPage:true});
    }
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('fenced code uses one block surface while inline code keeps its styling', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    const code='  const value = "<tag> & текст";\n    console.log(value);';
    const text='Inline `value`.\n\n```js\n'+code+'\n```\n\n```\nplain code\n```\n\n> ```text\n> nested code\n> ```';
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:`${id}:0`,role:'assistant',parts:[{type:'text',text}]},
    ]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const blocks=page.locator('.message pre > code');
    const inline=page.locator('.message p > code');
    await expect(blocks).toHaveCount(3);
    assert.equal(await blocks.first().textContent(),code+'\n');
    const keyword=blocks.first().locator('span').filter({hasText:/^\s*const$/}).last();
    await expect(keyword).toHaveText('const');
    await expect(inline).toHaveText('value');
    const keywordColors=[];
    for(const colorScheme of ['light','dark']) {
      await page.emulateMedia({colorScheme});
      await expect(page.locator('html')).toHaveClass(colorScheme==='dark'?/dark/:/light/);
      for(const block of await blocks.all()) {
        const styles=await block.evaluate(el=>{
          const code=getComputedStyle(el),pre=getComputedStyle(el.parentElement);
          return {border:code.borderTopWidth,padding:code.padding,background:code.backgroundColor,fontSize:code.fontSize,preFontSize:pre.fontSize,preBorder:pre.borderTopWidth};
        });
        assert.equal(styles.border,'0px');
        assert.equal(styles.padding,'0px');
        assert.equal(styles.background,'rgba(0, 0, 0, 0)');
        assert.equal(styles.fontSize,styles.preFontSize);
        assert.notEqual(styles.preBorder,'0px');
      }
      assert.notEqual(await inline.evaluate(el=>getComputedStyle(el).borderTopWidth),'0px');
      const color=await keyword.evaluate(el=>getComputedStyle(el).color);
      assert.equal(color,colorScheme==='dark'?'rgb(203, 166, 247)':'rgb(136, 57, 239)');
      assert.notEqual(color,await blocks.first().evaluate(el=>getComputedStyle(el).color),'keywords must have a syntax color');
      keywordColors.push(color);
      await page.screenshot({path:`/tmp/kodrik-code-blocks-${colorScheme}.png`,fullPage:true,animations:'disabled'});
    }
    assert.notEqual(keywordColors[0],keywordColors[1],'syntax colors must follow the app theme');
    await page.setViewportSize({width:390,height:844});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-code-blocks-mobile.png',fullPage:true,animations:'disabled'});
  } finally {await browser.close();}
});

test('Markdown highlights streamed Rust and Python while unknown languages stay readable', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[],highlightRequests=[];
    page.on('pageerror',error=>errors.push(error.message));
    page.on('request',request=>{if(request.url().includes('/_mdc/highlight')) highlightRequests.push(request.url());});
    const rust='fn main() {\n    let value = "<tag> & текст";';
    const python='def greet(name):\n    return "<tag> & текст"  \n\n    ';
    const unknown='    plain\n\n    ';
    const notation='const x = 1; // [!code highlight]';
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:true,cancel_requested:false,phase:'NeedModel',blocked_reason:null,
      live:{current:{attempt:1,status:'Active',text:'```rust\n'+rust},interrupted:null},queued:[],messages:[
        {id:'python',role:'assistant',parts:[{type:'text',text:'```python\n'+python+'\n```'}]},
        {id:'unknown',role:'assistant',parts:[{type:'text',text:'```unknown-language\n'+unknown+'\n```'}]},
        {id:'notation',role:'assistant',parts:[{type:'text',text:'```js\n'+notation+'\n```'}]},
      ]};
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const partial=page.locator('[data-message-id="partial"] pre > code');
    await expect(partial).toHaveText(rust+'\n');
    await expect(partial.locator('span').filter({hasText:/^fn$/}).last()).toBeVisible();
    const pythonBlock=page.locator('[data-message-id="python"] pre > code');
    await expect(pythonBlock).toHaveText(python+'\n');
    await expect(pythonBlock.locator('span').filter({hasText:/^def$/}).last()).toBeVisible();
    assert.equal(await pythonBlock.textContent(),python+'\n');
    await expect(page.locator('[data-message-id="unknown"] pre > code')).toBeVisible();
    assert.equal(await page.locator('[data-message-id="unknown"] pre > code').textContent(),unknown+'\n');
    await expect(page.locator('[data-message-id="notation"] pre > code')).toHaveText(notation+'\n');
    snapshot.revision++;
    snapshot.live.current.text+='\n}\n```';
    await expect(partial).toHaveText(rust+'\n}\n');
    snapshot.revision++;snapshot.busy=false;snapshot.phase='Completed';
    snapshot.messages.push({id:'rust-final',role:'assistant',parts:[{type:'text',text:snapshot.live.current.text}]});
    snapshot.live.current=null;
    await expect(page.locator('[data-message-id="partial"]')).toHaveCount(0);
    await expect(page.locator('[data-message-id="rust-final"] pre > code')).toHaveText(rust+'\n}\n');
    assert.equal(await page.locator('.message tag').count(),0,'code markup must remain escaped');
    assert.deepEqual(errors,[]);
    assert.deepEqual(highlightRequests,[],'static chat must highlight without a server endpoint');
  } finally {await browser.close();}
});

test('conversation search highlights literal text in Markdown and clears it when closed', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:`${id}:0`,role:'user',parts:[{type:'text',text:'Поиск **МАЯК**, ещё маяк. Литерал a+b.'}]},
      {id:`${id}:1`,role:'assistant',parts:[{type:'text',text:'Текст с [маяк](https://example.com) и `маяк`.'}]},
      {id:`${id}:2`,role:'assistant',parts:[{type:'dynamic-tool',toolCallId:'hidden',toolName:'exec_command',state:'output-available',input:{cmd:'маяк'},output:'маяк'}]},
    ]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.locator('.message strong')).toHaveText('МАЯК');
    await expect(page.locator('.message code')).toHaveText('маяк');
    await page.keyboard.press('Control+f');
    const search=page.getByRole('textbox',{name:'Поиск в диалоге',exact:true});
    const highlights=()=>page.evaluate(()=>Array.from(CSS.highlights.get('conversation-search') ?? [],range=>range.toString()));
    await search.fill(' МаЯк ');
    await expect.poll(highlights).toEqual(['МАЯК','маяк','маяк','маяк']);
    assert.equal(await page.locator('.message strong').evaluate(el=>getComputedStyle(el,'::highlight(conversation-search)').backgroundColor),'rgb(249, 226, 175)');
    await expect(page.locator('.message strong')).toHaveText('МАЯК');
    await expect(page.getByRole('link',{name:'маяк',exact:true})).toHaveAttribute('href','https://example.com');
    await page.screenshot({path:'/tmp/kodrik-chat-search-highlight-desktop.png',fullPage:true});
    await page.emulateMedia({colorScheme:'dark'});
    await page.setViewportSize({width:390,height:844});
    await expect(page.locator('html')).toHaveClass(/dark/);
    await page.screenshot({path:'/tmp/kodrik-chat-search-highlight-mobile-dark.png',fullPage:true});
    snapshot.messages[0].parts[0].text+=' Новый маяк.';
    snapshot.revision++;
    await expect.poll(highlights).toEqual(['МАЯК','маяк','маяк','маяк','маяк']);
    await search.fill('a+b');
    await expect.poll(highlights).toEqual(['a+b']);
    await search.fill('нет совпадений');
    await expect.poll(highlights).toEqual([]);
    await search.fill('маяк');
    await expect.poll(highlights).toEqual(['МАЯК','маяк','маяк','маяк','маяк']);
    await page.getByRole('button',{name:'Закрыть поиск',exact:true}).click();
    await expect.poll(highlights).toEqual([]);
  } finally {await browser.close();}
});

test('chat logo navigates in the current tab', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const logo=page.getByRole('link',{name:'kodrik',exact:true});
    await expect(logo).toHaveAttribute('target','_self');
    await logo.click();
    await expect(page).toHaveURL(new URL('app/chat',base).href);
    assert.equal(page.context().pages().length,1);
  } finally {await browser.close();}
});

test('home introduces the agent and installation without account links in both languages and themes', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    for(const locale of ['ru-RU','en-US']) for(const loggedIn of [false,true]) {
      const page=loggedIn?await signedPage(browser,{locale}):await browser.newPage({locale});
      for(const colorScheme of ['light','dark']) for(const width of [320,1280]) {
        await page.setViewportSize({width,height:900});
        await page.emulateMedia({colorScheme});
        await page.goto(base);
        const install=page.getByRole('link',{name:locale==='ru-RU'?'Установка и настройка':'Install and configure',exact:true});
        await expect(install).toBeVisible();
        await expect(install).toHaveAttribute('href','#installation');
        await expect(page.locator('header').first().getByRole('link',{name:'GitHub',exact:true})).toHaveAttribute('href','https://github.com/suinly/kodrik');
        await expect(page.locator('#capabilities article')).toHaveCount(6);
        await expect(page.locator('#home-title')).toHaveText(locale==='ru-RU'?'Локальный ИИ-агент с открытым кодом':'An open-source local AI agent');
        await expect(page.locator('section[aria-labelledby="home-title"] form, section[aria-labelledby="home-title"] [role="tablist"]')).toHaveCount(0);
        await expect(page.locator('#examples')).toHaveCount(0);
        const previews=page.locator('#interface-preview');
        await expect(previews.locator('figure')).toHaveCount(2);
        const images=previews.locator('img');
        await expect(images).toHaveCount(2);
        for (const image of await images.all()) await image.scrollIntoViewIfNeeded();
        assert.ok(await images.evaluateAll(async (images,theme)=>{
          await Promise.all(images.map(image=>image.decode()));
          return images.every(image=>image.naturalWidth===1200 && image.alt && image.currentSrc.endsWith(`-${document.documentElement.lang}-${theme}.webp`) && !image.closest('a,button'));
        },colorScheme));
        const dialogs=previews.getByRole('group');
        const reminder=dialogs.getByRole('button',{name:locale==='ru-RU'?'Напоминание в Telegram':'Telegram reminder'});
        await reminder.focus();
        await reminder.press('Enter');
        await expect(reminder).toHaveAttribute('aria-pressed','true');
        await expect(previews.locator('[aria-live]')).toContainText(locale==='ru-RU'?'разовое напоминание':'one-time reminder');
        await dialogs.getByRole('button',{name:locale==='ru-RU'?'Работа с проектом':'Working on a project'}).click();
        await expect(previews.locator('[aria-live]')).toContainText('booking.test.ts · 3 passed');
        await expect(previews.locator('form')).toHaveCount(0);
        await expect(page.locator('#local-first')).toContainText(locale==='ru-RU'?'на вашем компьютере':'on your computer');
        await expect(page.locator('#local-first-title')).toHaveText(locale==='ru-RU'?'Данные на вашем компьютере':'Your data stays local');
        await expect(page.locator('a[href*="auth/"], a[href*="app/chat"], form[action*="auth/"]')).toHaveCount(0);
        await expect(page.locator('html')).toHaveAttribute('lang',locale.slice(0,2));
        if(locale==='en-US') assert.doesNotMatch(await page.locator('main').innerText(),/[А-Яа-яЁё]/);
        else assert.doesNotMatch(await page.locator('main').innerText(),/Local-first|\bAI\b/);
        await expect(page.locator('#installation code').filter({hasText:'brew install suinly/tap/kodrik'})).toBeVisible();
        await expect(page.locator('#installation code').filter({hasText:'[gateway]'})).toBeVisible();
        const linux=page.locator('#installation').getByRole('link',{name:locale==='ru-RU'?'Установка на Linux':'Linux installation',exact:true});
        const windows=page.locator('#installation').getByRole('link',{name:locale==='ru-RU'?'Установка на Windows':'Windows installation',exact:true});
        await expect(linux).toBeVisible();
        await expect(linux).toHaveAttribute('href','https://github.com/suinly/kodrik/blob/main/docs/linux.md');
        await expect(windows).toBeVisible();
        await expect(windows).toHaveAttribute('href','https://github.com/suinly/kodrik/blob/main/docs/windows.md#install-a-ready-made-windows-zip');
        await expect(page.locator('#installation')).toContainText('glibc 2.39');
        await expect(page.locator('#installation')).toContainText('PowerShell');
        await expect(page.locator('#installation code').filter({hasText:'chmod 600 ~/.kodrik/config.toml'})).toBeVisible();
        assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
        await install.click();
        await page.waitForLoadState('networkidle');
        await expect(page).toHaveURL(new URL('#installation',base).href);
        await expect(page.locator('#installation')).toBeFocused();
        if(width===1280) {
          await page.getByRole('link',{name:locale==='ru-RU'?'Возможности':'Capabilities',exact:true}).click();
          await expect(page).toHaveURL(new URL('#capabilities',base).href);
          await expect(page.locator('#capabilities')).toBeFocused();
        }
        await page.getByRole('link',{name:locale==='ru-RU'?'К содержимому':'Skip to content',exact:true}).focus();
        await page.keyboard.press('Enter');
        await expect(page).toHaveURL(new URL('#main',base).href);
        await expect(page.locator('main')).toBeFocused();
        assert.equal(page.context().pages().length,1);
      }
      await page.context().close();
    }
  } finally {await browser.close();}
});

test('Markdown and document links use the current tab only for local URLs', {timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const local=new URL('app/chat',base),external='https://example.com/docs';
    const links=[['Relative',local.pathname,'_self'],['Absolute',local.href,'_self'],['Same host',`//${local.host}${local.pathname}`,'_self'],['Fragment','#inside','_self'],['Query',`?conversation=${id}`,'_self'],['Outside',external,'_blank'],['Other host','//example.com/docs','_blank'],['Other scheme',local.href.replace('http:','https:'),'_blank'],['Other port',`http://${local.hostname}:1/docs`,'_blank']];
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[{id:`${id}:0`,role:'assistant',parts:[
      {type:'text',text:links.map(([name,url])=>`[${name}](${url})`).join('\n\n')},
      {type:'dynamic-tool',toolCallId:'links',toolName:'show_ui',state:'output-available',input:{},output:{url:new URL('pages/preview/',base).href,document:{version:1,title:'Links',sources:[],body:`[Local document](${local.pathname})\n\n[External document](${external})\n\n::u-button{to="${local.pathname}" target="_blank" label="Local button"}\n::\n\n::u-button{to="${external}" target="_self" label="External button"}\n::\n\n::u-link{href="${local.pathname}"}\nLocal UI link\n::`}}},
    ]}]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    for(const [name,,target] of [...links,['Local document',local.pathname,'_self'],['External document',external,'_blank'],['Local button',local.pathname,'_self'],['External button',external,'_blank'],['Local UI link',local.pathname,'_self']]) {
      const link=page.getByRole('link',{name,exact:true});
      await expect(link).toHaveAttribute('target',target);
    }
    const button=page.getByRole('link',{name:'Local button',exact:true});
    await expect(button).toHaveAttribute('href',local.pathname);
    await button.click();
    await expect(page).toHaveURL(local.href);
    assert.equal(page.context().pages().length,1);
  } finally {await browser.close();}
});

test('conversation content search, rename, inline edits, versions and deletion work together', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'Уникальный маяк для поиска'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const editButton=page.getByRole('button',{name:'Редактировать сообщение',exact:true});
    await editButton.waitFor();
    await page.mouse.move(0,0);
    const actionsOpacity=()=>editButton.evaluate(el=>getComputedStyle(el.closest('[data-slot="actions"]') ?? el).opacity);
    await expect.poll(actionsOpacity).toBe('0');
    await editButton.focus();
    await expect.poll(actionsOpacity).toBe('1');
    await page.locator('.message[data-role="user"]').hover();
    await editButton.hover();
    const actionLayout=await editButton.evaluate(el=>({
      top:el.getBoundingClientRect().top,
      bubbleBottom:el.closest('[data-slot="body"]').querySelector('[data-slot="content"]').getBoundingClientRect().bottom,
      background:getComputedStyle(el).backgroundColor,
    }));
    assert.ok(actionLayout.top>=actionLayout.bubbleBottom,'Message actions sit below the bubble');
    assert.equal(actionLayout.background,'rgba(0, 0, 0, 0)');
    await editButton.click();
    await page.getByRole('textbox',{name:'Редактирование сообщения',exact:true}).fill('Исправленный вопрос');
    await page.getByRole('button',{name:'Сохранить и отправить',exact:true}).click();
    await expect(page.locator('.message').getByText('Исправленный вопрос',{exact:true})).toHaveCount(1);
    await page.getByRole('button',{name:'Редактировать сообщение',exact:true}).waitFor();
    const branch=decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1));
    assert.notEqual(branch,id);
    await page.getByRole('button',{name:'Предыдущая версия сообщения',exact:true}).click();
    await expect(page.locator('.message').getByText('Уникальный маяк для поиска',{exact:true})).toHaveCount(1);
    await page.getByRole('button',{name:'Следующая версия сообщения',exact:true}).click();
    await expect(page.locator('.message').getByText('Исправленный вопрос',{exact:true})).toHaveCount(1);
    await page.reload();
    await expect(page.locator('.message').getByText('Исправленный вопрос',{exact:true})).toHaveCount(1);
    await page.locator('.sidebar-row').filter({has:page.locator(`[data-conversation-id="${branch}"]`)}).getByRole('button',{name:/Действия с диалогом/}).click();
    await page.getByRole('menuitem',{name:'Переименовать',exact:true}).click();
    await page.getByRole('textbox',{name:'Название диалога',exact:true}).fill('Поиск и версии');
    await page.getByRole('button',{name:'Сохранить название',exact:true}).click();
    await expect(page.getByRole('button',{name:'Поиск и версии',exact:true})).toHaveCount(1);
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('УНИКАЛЬНЫЙ МАЯК');
    await expect(page.locator('nav[aria-label="История диалогов"] [data-conversation-id]')).toHaveCount(1);
    await page.getByRole('button',{name:'Поиск и версии',exact:true}).click();
    await expect(page.locator('.message').getByText('Уникальный маяк для поиска',{exact:true})).toHaveCount(1);
    await expect(page.getByRole('textbox',{name:'Поиск в диалоге',exact:true})).toHaveValue('УНИКАЛЬНЫЙ МАЯК');
    await page.getByRole('textbox',{name:'Поиск в диалоге',exact:true}).fill('Привет');
    await expect(page.locator('.message.search-match')).toContainText('Привет!');
    await page.screenshot({path:'/tmp/kodrik-chat-management-desktop.png',fullPage:true});
    await page.setViewportSize({width:390,height:844});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-chat-management-mobile.png',fullPage:true});
    await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('');
    await page.getByRole('button',{name:'Действия с диалогом «Поиск и версии»',exact:true}).click();
    await page.getByRole('menuitem',{name:'Удалить диалог',exact:true}).click();
    await page.getByRole('button',{name:'Удалить навсегда',exact:true}).click();
    await expect(page.getByRole('button',{name:'Поиск и версии',exact:true})).toHaveCount(0);
    assert.equal((await fetch(new URL(`api/chat/sessions/${branch}/run`,base),{headers:{Cookie:cookie}})).status,404);
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('native MDC UI persists in chat and uses live paginated sources on its page', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const context=await browser.newContext({locale:'ru-RU',viewport:{width:390,height:844},colorScheme:'light'});
    const [name,...value]=cookie.split('=');await context.addCookies([{name,value:value.join('='),url:base}]);
    const page=await context.newPage(),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await page.getByRole('heading',{name:'Дневник питания',exact:true}).waitFor();
    await page.getByRole('img',{name:'Калории по дням',exact:true}).waitFor();
    await page.getByRole('img',{name:'Калории по дням',exact:true}).focus();
    await page.keyboard.press('ArrowRight');
    await expect(page.getByRole('tooltip')).toContainText('ккал');
    await page.keyboard.press('Escape');
    await expect(page.getByTestId('ui-document')).toContainText(new Intl.NumberFormat('ru-RU').format(1400));
    await page.getByRole('button',{name:'Добавить приём пищи',exact:true}).click();
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toHaveText('Помоги добавить приём пищи');
    assert.equal(await page.getByRole('button',{name:'Далее',exact:true}).count(),0);
    await page.getByRole('textbox',{name:'Фильтр таблицы',exact:true}).fill('Breakfast');
    await expect(page.getByRole('textbox',{name:'Фильтр таблицы',exact:true})).toHaveValue('Breakfast');
    await expect(page.getByRole('table')).toContainText('Breakfast');
    await expect(page.getByRole('table')).not.toContainText('Lunch');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-mdc-chat-mobile.png',fullPage:true});
    const url=await page.getByRole('link',{name:'Открыть страницу',exact:true}).getAttribute('href');
    await page.goto(url);
    await page.getByRole('heading',{name:'Дневник питания',exact:true}).waitFor();
    assert.equal(page.url(),url);
    await page.getByRole('button',{name:'Далее',exact:true}).click();
    await expect(page.getByRole('table')).toContainText('Dinner');
    await expect(page.getByRole('table')).not.toContainText('Breakfast');
    await page.getByRole('button',{name:'Назад',exact:true}).click();
    await expect(page.getByRole('table')).toContainText('Breakfast');
    await page.emulateMedia({colorScheme:'dark'});await page.setViewportSize({width:1280,height:900});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-mdc-page-desktop.png',fullPage:true});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await page.getByRole('heading',{name:'Дневник питания',exact:true}).waitFor();
    await expect(page.getByRole('table')).toContainText('Breakfast');
    assert.equal(await page.getByRole('button',{name:'Далее',exact:true}).count(),0);
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('unknown MDC components show an error without mounting app components',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'unsafeui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const context=await browser.newContext({locale:'ru-RU'});const [name,...value]=cookie.split('=');await context.addCookies([{name,value:value.join('='),url:base}]);
    const page=await context.newPage();await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await page.getByTestId('ui-document').getByText('Не удалось отобразить документ',{exact:true}).waitFor();
    await expect(page.getByTestId('ui-document')).toContainText('nuxt-link');
    await expect(page.getByTestId('ui-document').getByRole('alert')).toHaveClass(/text-error/);
    assert.equal(await page.locator('[href^="javascript:"]').count(),0);
  } finally {await browser.close();}
});

test('Nuxt UI components retain local state, named slots, scoped cells and native charts',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'componentsui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try{
    const context=await browser.newContext({locale:'ru-RU',viewport:{width:390,height:844}});
    const [name,...value]=cookie.split('=');await context.addCookies([{name,value:value.join('='),url:base}]);
    const page=await context.newPage(),errors=[];page.on('pageerror',error=>errors.push(error.message));
    page.on('console',message=>{if(message.type()==='error') console.error(message.text())});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const document=page.getByTestId('ui-document');
    await expect(document).toContainText('Заголовок слота');
    await expect(document.locator('code')).toHaveText('value');
    await expect(document.locator('#styled-card')).toHaveCSS('text-align','center');
    await expect(page.getByRole('tab',{name:'Второй',exact:true}),await document.innerText()).toBeVisible({timeout:5000});
    await page.getByRole('tab',{name:'Второй',exact:true}).click();
    await expect(page.getByRole('tabpanel')).toContainText('Вторая вкладка');
    await expect(document).toContainText('Первый слайд');
    await expect(document).toContainText('Второй слайд');
    await page.getByRole('checkbox',{name:'Проверенный флажок',exact:true}).check();
    await expect(page.getByRole('checkbox',{name:'Проверенный флажок',exact:true})).toBeChecked();
    await page.getByPlaceholder('Локальное поле').fill('Изменённое');
    await expect(page.getByPlaceholder('Локальное поле')).toHaveValue('Изменённое');
    await page.getByRole('combobox').filter({hasText:'Выберите вариант'}).click();
    await page.getByRole('option',{name:'Бета',exact:true}).click();
    await expect(page.getByRole('combobox').filter({hasText:'Бета'})).toBeVisible();
    await page.getByRole('button',{name:'Открыть окно',exact:true}).click();
    await expect(page.getByRole('dialog')).toContainText('Содержимое окна');
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(page.getByRole('table').getByText('Альфа',{exact:true})).toBeVisible();
    await expect(page.getByRole('table').getByText('Бета',{exact:true})).toBeVisible();
    await expect(document.locator('svg')).not.toHaveCount(0);
    const single=page.getByRole('img',{name:'Одна точка',exact:true});
    await expect(single).toBeVisible();
    for(const path of await single.locator('path').evaluateAll(paths=>paths.map(path=>path.getAttribute('d')))) assert.doesNotMatch(path||'',/NaN|Infinity/);
    await expect(document).toContainText('Нет данных для графика.');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-ui-components-mobile.png',fullPage:true});
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('computed views render three live series and refresh progress without republishing',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'viewsui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.setViewportSize({width:390,height:844});
    const url=new URL('pages/data-views/document.json',base).href;
    const response=await page.request.get(url);
    assert.equal(response.status(),200);
    const before=await response.json();
    assert.equal(before.views.week.length,7);
    await page.goto(new URL('pages/data-views/',base).href);
    const chart=page.getByRole('img',{name:'КБЖУ за неделю',exact:true});
    await expect(chart).toBeVisible();
    for(const label of ['Белки','Жиры','Углеводы']) await expect(chart.getByText(label,{exact:true})).toBeVisible();
    const progress=page.locator('[aria-label="Калории"]').getByRole('progressbar');
    await expect(progress).toHaveAttribute('aria-valuenow','1900');
    await expect(progress).toHaveAttribute('aria-valuemax','2200');
    const composite=page.getByRole('progressbar',{name:'Составной белок',exact:true}),segments=composite.locator('[data-slot="segment"]');
    await expect(composite).toHaveAttribute('aria-valuenow','100');
    await expect(composite).toHaveAttribute('aria-valuemax','100');
    await expect(composite).toHaveAttribute('aria-valuetext','Основное: 80; Превышение: 20');
    await expect(page.locator('[data-slot="status"]')).toHaveText('100%');
    await expect(segments).toHaveCount(2);
    const track=await composite.boundingBox(),first=await segments.nth(0).boundingBox(),second=await segments.nth(1).boundingBox();
    assert.ok(Math.abs(first.width/track.width-.8)<.01);
    assert.ok(Math.abs(second.width/track.width-.2)<.01);
    assert.ok(Math.abs(first.x+first.width-second.x)<1);
    await expect(segments.nth(1)).toHaveCSS('background-color','rgb(210, 15, 57)');
    await page.emulateMedia({colorScheme:'dark'});
    await expect(segments.nth(1)).toHaveCSS('background-color','rgb(243, 139, 168)');
    await page.emulateMedia({colorScheme:'light'});
    for(const row of before.views.week) await expect(page.getByRole('table').getByRole('cell',{name:row.date,exact:true})).toBeVisible();
    await page.getByLabel('Калории дня',{exact:true}).fill('2100');
    await page.getByLabel('Белки дня',{exact:true}).fill('90');
    await page.getByRole('button',{name:'Сохранить день',exact:true}).click();
    await expect(progress).toHaveAttribute('aria-valuenow','2100');
    await expect(composite).toHaveAttribute('aria-valuenow','90');
    await expect(page.locator('[data-slot="status"]')).toHaveText('90%');
    assert.ok(Math.abs((await segments.nth(0).boundingBox()).width/(await composite.boundingBox()).width-.7)<.01);
    assert.ok(Math.abs((await segments.nth(1).boundingBox()).width/(await composite.boundingBox()).width-.2)<.01);
    const after=await(await page.request.get(url)).json();
    assert.equal(after.views.latest.kcal,2100);
    assert.equal(after.sources[0].url,before.sources[0].url);
    for(const path of await chart.locator('path').evaluateAll(paths=>paths.map(path=>path.getAttribute('d')))) assert.doesNotMatch(path||'',/NaN|Infinity/);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-ui-views.png',fullPage:true});
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('fixed Y domains render on ordinary and range charts with keyboard tooltips',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'rangeui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.route('**/pages/range-chart/document.json',async route=>{
      const response=await route.fetch(),document=await response.json();
      document.body=document.body.replace('type="line"','type="line" :y-domain="[11, 299]"');
      document.body+='\n\n::u-chart{:data=\'[{"day":"A","kcal":1500,"target":2000},{"day":"B","kcal":2500,"target":2000}]\' index="day" :categories=\'[{"key":"kcal","label":"Калории","color":"primary"},{"key":"target","label":"Цель","color":"warning"}]\' :y-domain="[1001, 3499]" aria-label="Фиксированная шкала" points}\n::';
      await route.fulfill({response,json:document});
    });
    await page.goto(new URL('pages/range-chart/',base).href);
    const range=page.getByRole('img',{name:'Коридор калорий',exact:true});
    await expect(range).toBeVisible();
    await expect(range.getByText('200',{exact:true})).toBeVisible();
    const chart=page.getByRole('img',{name:'Фиксированная шкала',exact:true});
    await expect(chart).toBeVisible();
    await expect(chart.getByText('3 000',{exact:true})).toBeVisible();
    assert.ok(await chart.locator('clipPath').count()>0);
    await chart.focus();await page.keyboard.press('Home');
    await expect(page.getByRole('tooltip')).toContainText('Калории');
    await expect(page.getByRole('tooltip')).toContainText('Цель');
    await expect(page.getByRole('tooltip')).toHaveText(/A, Калории.*Цель/);
    await expect(page.getByRole('tooltip')).not.toContainText('kcal');
    await page.keyboard.press('Escape');
    const tick=range.getByText('200',{exact:true}),before=await tick.getAttribute('y');
    await page.getByLabel('Верхняя оценка',{exact:true}).fill('210');
    await page.getByRole('button',{name:'Сохранить оценку',exact:true}).click();
    await expect(page.getByRole('status').filter({hasText:'Запись сохранена.'}).first()).toBeVisible();
    assert.equal(await tick.getAttribute('y'),before);
    await page.screenshot({path:'/tmp/kodrik-fixed-y-domain.png',fullPage:true});
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('range chart shades min/max and updates the midpoint with keyboard tooltips',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'rangeui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL('pages/range-chart/',base).href);
    const chart=page.getByRole('img',{name:'Коридор калорий',exact:true}),band=chart.locator('path[fill-opacity="0.2"]');
    await expect(chart).toBeVisible();
    await expect(band).toHaveCount(1);
    await expect(band).toHaveAttribute('fill','var(--ts-chart-1)');
    assert.equal(await band.getAttribute('stroke'),null);
    await expect(chart.locator('path[data-ts-key^="range-lines:"]')).toHaveCount(2);
    await expect(chart.getByText('Среднее',{exact:true})).toBeVisible();
    await expect(chart.getByText('Ориентир',{exact:true})).toBeVisible();
    assert.equal(await chart.getByText('Минимум',{exact:true}).count(),0);
    assert.equal(await chart.getByText('Максимум',{exact:true}).count(),0);
    await chart.focus();await page.keyboard.press('ArrowRight');
    await expect(page.getByRole('tooltip')).toContainText('Коридор:');
    await expect(page.getByRole('tooltip')).toContainText('Среднее:');
    await page.keyboard.press('Escape');
    const before=await band.getAttribute('d');
    await page.getByLabel('Верхняя оценка',{exact:true}).fill('220');
    await page.getByRole('button',{name:'Сохранить оценку',exact:true}).click();
    await expect.poll(()=>band.getAttribute('d')).not.toBe(before);
    await chart.focus();await page.keyboard.press('End');
    await expect(page.getByRole('tooltip')).toContainText('120 — 220');
    await expect(page.getByRole('tooltip')).toContainText('Среднее: 170');
    await page.keyboard.press('Escape');
    await page.screenshot({path:'/tmp/kodrik-range-chart.png',fullPage:true});
    await page.emulateMedia({colorScheme:'dark'});
    await expect(band).toHaveAttribute('fill-opacity','0.2');
    for(const d of await chart.locator('path').evaluateAll(paths=>paths.map(path=>path.getAttribute('d')))) assert.doesNotMatch(d||'',/NaN|Infinity/);
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('four-column MDC grids adapt to desktop, tablet and mobile',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'gridui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.setViewportSize({width:1280,height:900});
    await page.goto(new URL('pages/kbju-grid/',base).href);
    const cards=['Калории','Белки','Жиры','Углеводы'].map(name=>page.getByRole('heading',{name,exact:true}));
    for(const card of cards) await expect(card).toBeVisible();
    const positions=async()=>Promise.all(cards.map(card=>card.boundingBox()));
    const desktop=await positions();
    assert.ok(desktop.every(point=>Math.abs(point.y-desktop[0].y)<1));
    assert.ok(desktop[0].x<desktop[1].x&&desktop[1].x<desktop[2].x&&desktop[2].x<desktop[3].x);
    await page.screenshot({path:'/tmp/kodrik-kbju-grid-desktop.png',fullPage:true});
    await page.setViewportSize({width:800,height:900});
    await expect.poll(async()=>{const p=await positions();return Math.abs(p[0].y-p[1].y)<1&&p[2].y>p[0].y&&Math.abs(p[2].y-p[3].y)<1}).toBe(true);
    await page.setViewportSize({width:390,height:844});
    await expect.poll(async()=>{const p=await positions();return p.every((point,index)=>index===0||point.y>p[index-1].y)}).toBe(true);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('table headers and date formats preserve raw sorting and pagination',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'datesui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL('pages/date-formats/',base).href);
    const tables=page.getByRole('table'),history=tables.nth(0),native=tables.nth(1),paged=tables.nth(2);
    await expect(history.getByRole('columnheader')).toHaveText(['День','Энергия, ккал']);
    await expect(history.getByRole('cell')).toHaveText(['02.01.2026','10','31.12.2025','20','01.02.2026','30']);
    await history.getByRole('button',{name:'День',exact:true}).click();
    await expect(history.getByRole('cell')).toHaveText(['31.12.2025','20','02.01.2026','10','01.02.2026','30']);
    await expect(native.getByRole('columnheader')).toHaveText(['Дата записи','Калории']);
    await expect(native.getByRole('cell').nth(0)).toHaveText('31.12.2025');
    await expect(native.getByRole('cell').nth(1)).toHaveText('20 — 31 декабря');
    await expect(page.getByTestId('ui-document')).toContainText('Дата в тексте: 2 января 2026');
    await expect(page.getByTestId('ui-document')).toContainText('Дата с часовым поясом: 22.10.2026');
    await expect(page.getByTestId('ui-document')).toContainText('Пустая дата: Нет данных');
    await expect(paged.getByRole('columnheader')).toHaveText(['Блюдо','Когда']);
    await expect(paged).toContainText('Breakfast');
    await page.getByRole('button',{name:'Далее',exact:true}).click();
    await expect(paged).toContainText('Dinner');
    await expect(paged).not.toContainText('Breakfast');
    await expect(paged.getByRole('columnheader')).toHaveText(['Блюдо','Когда']);
    await expect(paged.getByRole('cell').nth(1)).toHaveText('21.10.2026');
    const snapshot=await(await page.request.get(new URL('pages/date-formats/document.json',base).href)).json();
    assert.equal(snapshot.sources[0].data[0].date,'2026-01-02');
    await page.screenshot({path:'/tmp/kodrik-date-formats.png',fullPage:true});
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('private MDC forms insert and edit dataset records and refresh dependent views',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'formsui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try{
    const context=await browser.newContext({locale:'ru-RU'});const [name,...value]=cookie.split('=');await context.addCookies([{name,value:value.join('='),url:base}]);
    const page=await context.newPage(),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByRole('button',{name:'Добавить запись',exact:true})).toBeEnabled();
    const url=await page.getByRole('link',{name:'Открыть страницу',exact:true}).getAttribute('href');await page.goto(url);
    await page.getByLabel('Дата нового приёма',{exact:true}).fill('2026-10-22');
    await page.getByLabel('Новое блюдо',{exact:true}).fill('Snack');
    await page.getByLabel('Новые калории',{exact:true}).fill('100');
    await page.getByRole('button',{name:'Добавить запись',exact:true}).click();
    await expect(page.getByRole('table')).toContainText('Snack');
    await expect(page.getByTestId('ui-document')).toContainText('450');
    await expect(page.getByRole('status')).toContainText('Запись сохранена');
    await page.getByLabel('Изменить блюдо',{exact:true}).fill('Updated breakfast');
    await page.getByLabel('Изменить калории',{exact:true}).fill('400');
    await page.getByRole('button',{name:'Сохранить изменения',exact:true}).click();
    await expect(page.getByRole('table')).toContainText('Updated breakfast');
    await expect(page.getByTestId('ui-document')).toContainText('500');
    await page.reload();
    await expect(page.getByRole('table')).toContainText('Snack');
    await expect(page.getByLabel('Изменить калории',{exact:true})).toHaveValue('400');
    await page.getByRole('button',{name:'Сохранить значения по умолчанию',exact:true}).click();
    await expect(page.getByRole('table')).toContainText('Untouched defaults');
    await expect(page.getByTestId('ui-document')).toContainText('550');
    await page.getByLabel('Дополнительное число',{exact:true}).fill('');
    await page.getByLabel('Необязательная дата',{exact:true}).fill('');
    await page.getByRole('button',{name:'Сохранить изменения',exact:true}).click();
    await expect.poll(async()=>{
      const snapshot=await(await context.request.get(new URL('document.json',page.url()).href)).json();
      return snapshot.actions.find(action=>action.id==='edit').record.values;
    }).toEqual({meal:'Updated breakfast',kcal:400});
    await page.reload();
    await expect(page.getByLabel('Дополнительное число',{exact:true})).toHaveValue('');
    await expect(page.getByLabel('Необязательная дата',{exact:true})).toHaveValue('');
    await page.screenshot({path:'/tmp/kodrik-ui-forms-desktop.png',fullPage:true});
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('JSON admission and snapshots preserve tools and canonical text', async () => {
  for (const text of ['hello','tools','retry']) {
    const {id}=await (await request('sessions',{})).json();
    const accepted=await (await request('send',{id,text})).json();assert.ok(accepted.submission_id);
    let view;
    await expect.poll(async()=>{view=await (await request(`sessions/${id}/run`)).json();return view.busy;}).toBe(false);
    assert.equal(view.messages.at(-1).parts.at(-1).text,'Привет!');
    assert.equal(view.live.current,null);
    if(text==='tools') {assert.equal(view.messages.at(-1).parts[0].state,'output-available');assert.equal(view.plan.plan[0].status,'completed');}
    assert.deepEqual((await (await request(`sessions/${id}/run`)).json()).messages,view.messages);
  }
});

test('LLM titles update the sidebar and navbar without reload and survive refresh',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const entry=page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${id}"]`);
    await expect(entry).toHaveCount(0);
    await expect(page.getByRole('heading',{name:'Новый диалог',exact:true})).toBeVisible();
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await expect(input).toBeFocused();
    await input.fill('Меню на неделю');await input.press('Enter');
    await expect(entry).toHaveAttribute('title','Обсуждение: Меню на неделю');
    await expect(page.getByRole('heading',{name:'Обсуждение: Меню на неделю',exact:true})).toBeVisible();
    await page.reload();
    await expect(entry).toHaveAttribute('title','Обсуждение: Меню на неделю');
    await expect(input).toBeEditable();
    await expect(input).toBeFocused();
    await input.fill('Другой вопрос');await input.press('Enter');
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(2);
    await expect(entry).toHaveAttribute('title','Обсуждение: Меню на неделю');
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await expect.poll(()=>decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1))).not.toBe(id);
    await input.fill('delayed title');await input.press('Enter');
    await expect(page).toHaveURL(/\/app\/chat\/[^/]+$/);
    const otherId=decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1));
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
    const otherEntry=page.locator(`[data-conversation-id="${otherId}"]`);
    await expect(otherEntry.getByTestId('title-shimmer')).toBeVisible();
    await expect(page.getByTestId('navbar-title-shimmer')).toBeVisible();
    await entry.click();
    await expect(entry).toHaveAttribute('aria-current','page');
    await expect(page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${otherId}"]`)).toHaveAttribute('title','Обсуждение: delayed title');
    await expect(otherEntry.getByTestId('title-shimmer')).toHaveCount(0);
  } finally {await browser.close();}
});

test('active conversation shows activity before its title', {timeout:30000}, async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'Активный сохранённый диалог'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.route('**/api/chat/sessions?*',async route=>{
      const response=await route.fetch();
      const sessions=await response.json();
      await route.fulfill({response,json:sessions.map(session=>session.id===id?{...session,busy:true}:session)});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const entry=page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${id}"]`);
    await expect(entry.getByLabel('Выполняется')).toBeVisible();
    assert.ok(await entry.evaluate(el=>el.querySelector('[aria-label="Выполняется"]').compareDocumentPosition(el.querySelector('span.text-left')) & Node.DOCUMENT_POSITION_FOLLOWING));
  } finally {await browser.close();}
});

test('mobile sidebar profile menu fits narrow screens and enlarged text',{timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    for(const locale of ['ru-RU','en-US']) {
      const page=await signedPage(browser,{locale,viewport:{width:320,height:640},isMobile:true,hasTouch:true});
      const labels=locale==='ru-RU'
        ? {open:'Показать диалоги',profile:'Профиль',language:'Язык',theme:'Тема',logout:'Выйти',dark:'Тёмная',settings:'Настройки профиля'}
        : {open:'Show conversations',profile:'Profile',language:'Language',theme:'Theme',logout:'Sign out',dark:'Dark',settings:'Profile settings'};
      await page.goto(new URL('app/chat',base).href);
      await page.getByRole('button',{name:labels.open,exact:true}).click();
      const dialog=page.getByRole('dialog');
      await expect(dialog).toBeVisible();
      await expect.poll(()=>dialog.evaluate(el=>Math.round(el.getBoundingClientRect().x))).toBe(0);
      for(const width of [320,360,390]) for(const fontSize of [16,20,24]) {
        await page.setViewportSize({width,height:640});
        await page.evaluate(size=>document.documentElement.style.fontSize=`${size}px`,fontSize);
        const logo=await dialog.getByRole('link',{name:'kodrik',exact:true}).boundingBox();
        const [search,filter]=await Promise.all((await dialog.locator('.sidebar-header-actions button').all()).map(button=>button.boundingBox()));
        const close=await dialog.locator('[data-slot="toggle"]').boundingBox();
        const history=await dialog.getByRole('navigation',{name:locale==='ru-RU'?'История диалогов':'Conversation history',exact:true}).boundingBox();
        assert.ok(close.x>=logo.x+logo.width && search.y>=close.y+close.height && filter.x>=search.x+search.width,`Header buttons do not overlap at ${width}px / ${fontSize}px`);
        assert.ok(Math.abs(close.x+close.width-history.x-history.width)<1,`Close stays inside the content edge at ${width}px / ${fontSize}px: ${JSON.stringify({logo,search,close,history})}`);
        for(const control of [search,filter,close]) assert.ok(control.width>=44 && control.height>=44,'Header controls retain 44px touch targets');
        if(width===320 && fontSize===20) await page.screenshot({path:`/tmp/kodrik-kod-6-${locale}.png`,animations:'disabled'});
        for(const name of [labels.profile]) {
          const geometry=await dialog.getByRole('button',{name,exact:true}).evaluate(el=>{
            const rect=el.getBoundingClientRect(),panel=el.closest('[role="dialog"]').getBoundingClientRect();
            const x=rect.x+rect.width/2,y=rect.y+rect.height/2;
            return {left:rect.left,right:rect.right,width:rect.width,height:rect.height,panelLeft:panel.left,panelRight:Math.min(panel.right,innerWidth),
              touchable:[[rect.left+1,y],[rect.right-1,y],[x,rect.top+1],[x,rect.bottom-1]].every(([x,y])=>el.contains(document.elementFromPoint(x,y)))};
          });
          assert.ok(geometry.left>=geometry.panelLeft && geometry.right<=geometry.panelRight,`${name} at ${width}px / ${fontSize}px: ${JSON.stringify(geometry)}`);
          assert.ok(geometry.width>=44 && geometry.height>=44,`${name}: preserves a 44px touch target`);
          assert.ok(geometry.touchable,`${name} at ${width}px / ${fontSize}px: ${JSON.stringify(geometry)}`);
        }
        await dialog.getByRole('button',{name:labels.profile,exact:true}).press('ArrowDown');
        await expect(page.getByRole('menuitem',{name:labels.settings,exact:true})).toBeVisible();
        await expect(async()=>{
          const menu=await page.getByRole('menu').boundingBox();
          assert.ok(menu.x>=0 && menu.x+menu.width<=width,`${width}px / ${fontSize}px: ${JSON.stringify(menu)}`);
        }).toPass({timeout:5000});
        await page.getByRole('menuitem',{name:labels.language,exact:true}).click();
        await expect(page.getByRole('menuitemcheckbox',{name:'English',exact:true})).toBeVisible();
        await expect(async()=>{
          const submenu=await page.getByRole('menu').last().boundingBox();
          assert.ok(submenu.x>=0 && submenu.x+submenu.width<=width,`${width}px / ${fontSize}px: language submenu ${JSON.stringify(submenu)}`);
        }).toPass({timeout:5000});
        if(width===320 && fontSize===20) await page.screenshot({path:`/tmp/kodrik-profile-menu-${locale}.png`,animations:'disabled'});
        await page.keyboard.press('Escape');
        await page.keyboard.press('Escape');
        await expect(page.getByRole('menu')).toHaveCount(0);
      }
      await page.setViewportSize({width:320,height:640});
      await page.evaluate(()=>document.documentElement.style.fontSize='16px');
      await dialog.getByRole('button',{name:labels.profile,exact:true}).tap();
      await expect(page.getByRole('menuitem',{name:labels.settings,exact:true})).toBeVisible();
      await page.keyboard.press('Escape');
      await openAccountItem(page,labels.language);
      await expect(page.getByRole('menuitemcheckbox',{name:'English',exact:true})).toBeVisible();
      await page.keyboard.press('Escape');
      await page.keyboard.press('Escape');
      await expect(page.getByRole('menu')).toHaveCount(0);
      await openAccountItem(page,labels.theme);
      await expect(page.getByRole('menuitemcheckbox',{name:labels.dark,exact:true})).toBeVisible();
      await page.keyboard.press('Escape');
      await page.keyboard.press('Escape');
      await expect(page.getByRole('menu')).toHaveCount(0);
      await page.route('**/auth/logout',route=>route.fulfill({contentType:'text/plain',body:'KOD-6 logout clicked'}));
      const logout=page.waitForRequest(request=>new URL(request.url()).pathname.endsWith('/auth/logout'));
      await openAccountItem(page,labels.logout);
      assert.equal((await logout).method(),'POST');
      await page.close();
    }
  } finally {await browser.close();}
});

test('mobile safe areas and browser theme follow the screen and manual appearance',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:390,height:844},isMobile:true,hasTouch:true,colorScheme:'dark'});
    const protocol=await page.context().newCDPSession(page);
    await protocol.send('Emulation.setSafeAreaInsetsOverride',{insets:{top:47,bottom:34}});
    await page.goto(new URL(`app/chat/${id}`,base).href);
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toBeEditable();
    const check=async(hex,rgb)=>{
      await expect(page.locator('meta[name="theme-color"]')).toHaveCount(1);
      await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content',hex);
      await expect(page.locator('body')).toHaveCSS('background-color',rgb);
      const edges=page.locator('.chat-screen-edge');
      await expect(edges).toHaveCount(2);
      for(const edge of await edges.all()) {
        await expect(edge).toHaveCSS('position','fixed');
        await expect(edge).toHaveCSS('background-color',rgb);
        const bounds=await edge.boundingBox();
        assert.ok(bounds.height>10 && bounds.height<844/2,'Edge bars are thick enough for WebKit sampling without covering the viewport');
        assert.ok(Math.abs(bounds.width-390)<1 && Math.abs(bounds.x)<1,'Edge bars span the full viewport');
      }
      const top=await edges.first().boundingBox(),bottom=await edges.last().boundingBox();
      assert.equal(top.y,0);
      assert.equal(bottom.y+bottom.height,844);
      await expect.poll(()=>page.evaluate(()=>{
        const painted=y=>{
          let element=document.elementFromPoint(innerWidth/2,y);
          while(element) {
            const color=getComputedStyle(element).backgroundColor;
            if(color!=='rgba(0, 0, 0, 0)') return color;
            element=element.parentElement;
          }
        };
        return [painted(1),painted(innerHeight-1)];
      })).toEqual([rgb,rgb]);
    };
    await check('#23273a','rgb(35, 39, 58)');
    await page.screenshot({path:'/tmp/kodrik-ios-chrome-chat.png',animations:'disabled'});
    const open=page.getByRole('button',{name:'Показать диалоги',exact:true});
    const close=page.getByRole('dialog').getByRole('button',{name:'Закрыть боковую панель',exact:true});
    await open.click();
    await check('#1e1e2e','rgb(30, 30, 46)');
    await page.screenshot({path:'/tmp/kodrik-ios-chrome-sidebar.png',animations:'disabled'});
    await openAccountItem(page,'Тема');
    await page.getByRole('menuitemcheckbox',{name:'Светлая',exact:true}).click();
    await check('#eff1f5','rgb(239, 241, 245)');
    await close.click();
    await check('#eff1f5','rgb(239, 241, 245)');
    await page.emulateMedia({colorScheme:'light'});
    await open.click();
    await openAccountItem(page,'Тема');
    await page.getByRole('menuitemcheckbox',{name:'Тёмная',exact:true}).click();
    await check('#1e1e2e','rgb(30, 30, 46)');
    await close.click();
    await check('#23273a','rgb(35, 39, 58)');
    await page.reload();
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toBeEditable();
    await check('#23273a','rgb(35, 39, 58)');
    await page.setViewportSize({width:1280,height:844});
    await expect.poll(()=>page.getByRole('navigation',{name:'История диалогов',exact:true}).evaluate(element=>{
      while(element) {
        const color=getComputedStyle(element).backgroundColor;
        if(color!=='rgba(0, 0, 0, 0)') return color;
        element=element.parentElement;
      }
    })).toBe('rgb(25, 28, 43)');
    await expect(page.locator('[id$="-panel-chat"]')).toHaveCSS('background-color','rgb(34, 38, 56)');
    await page.setViewportSize({width:390,height:844});
    await check('#23273a','rgb(35, 39, 58)');
    await page.goto(base);
    await expect(page.locator('.home-page')).toBeVisible();
    await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content','#23273a');
    await expect(page.locator('body')).toHaveCSS('background-color','rgb(35, 39, 58)');
    await page.goto(new URL('auth/login',base).href);
    await expect(page.getByRole('heading',{name:'Вход в Кодрик',exact:true})).toBeVisible();
    await expect(page.locator('meta[name="theme-color"]')).toHaveAttribute('content','#1e1e2e');
    await expect(page.locator('body')).toHaveCSS('background-color','rgb(30, 30, 46)');
    const manifest=await(await fetch(new URL('chat/manifest.webmanifest',base))).json();
    assert.equal(manifest.theme_color,'#23273a');
    assert.equal(manifest.background_color,'#23273a');
  } finally {await browser.close();}
});

test('mobile profile stays above the home indicator beside the composer',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    const protocol=await page.context().newCDPSession(page);
    await protocol.send('Emulation.setSafeAreaInsetsOverride',{insets:{top:47,bottom:34}});
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await input.fill('Черновик над безопасной зоной');
    for(const height of [844,400]) {
      await page.evaluate(height=>{
        Object.defineProperty(visualViewport,'height',{configurable:true,value:height});
        visualViewport.dispatchEvent(new Event('resize'));
      },height);
      await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
      const menu=page.getByRole('dialog');
      await expect(menu).toBeVisible();
      await expect(async()=>{
        const profile=await menu.getByRole('button',{name:'Профиль',exact:true}).boundingBox();
        const prompt=await page.locator('.chat-prompt [data-slot="footer"]').boundingBox();
        assert.ok(profile.y+profile.height<=height-34,`Profile clears the home indicator: ${JSON.stringify(profile)}`);
        assert.ok(Math.abs(profile.y+profile.height/2-prompt.y-prompt.height/2)<=8,'Profile aligns with the input row');
      }).toPass({timeout:5000});
      await menu.getByRole('button',{name:'Профиль',exact:true}).tap();
      await expect(page.getByRole('menuitem',{name:'Настройки профиля',exact:true})).toBeVisible();
      await page.keyboard.press('Escape');
      if(height===844) await page.screenshot({path:'/tmp/kodrik-profile-ios-safe-area.png',animations:'disabled'});
      await menu.getByRole('button',{name:'Закрыть боковую панель',exact:true}).click();
      await expect(menu).toHaveCount(0);
      await expect(input).toHaveText('Черновик над безопасной зоной');
    }
  } finally {await browser.close();}
});

test('mobile chat fits narrow screens and the visual keyboard viewport without losing the draft',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'tools'});
  await expect.poll(async()=>(await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const context=await browser.newContext({locale:'ru-RU',viewport:{width:320,height:568},isMobile:true,hasTouch:true,deviceScaleFactor:2});
    const [name,...value]=cookie.split('=');await context.addCookies([{name,value:value.join('='),url:base}]);
    const page=await context.newPage(),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeFocused();
    await expect(input).toHaveAttribute('autocorrect','on');
    await expect(input).toHaveAttribute('autocapitalize','sentences');
    await expect(input).toHaveAttribute('spellcheck','true');
    const editButton=page.getByRole('button',{name:'Редактировать сообщение',exact:true});
    await expect.poll(()=>editButton.evaluate(el=>getComputedStyle(el.closest('[data-slot="actions"]') ?? el).opacity)).toBe('1');
    const actionFits=await editButton.evaluate(el=>({
      top:el.getBoundingClientRect().top,
      bubbleBottom:el.closest('[data-slot="body"]').querySelector('[data-slot="content"]').getBoundingClientRect().bottom,
    }));
    assert.ok(actionFits.top>=actionFits.bubbleBottom,'Touch actions sit below the bubble');
    assert.equal(await input.evaluate(el=>getComputedStyle(el).fontSize),'16px');
    await expect(page.getByText('Enter — отправить · Shift + Enter — новая строка',{exact:true})).toBeHidden();
    const checkIcon=async name=>{
      const geometry=await page.getByRole('button',{name,exact:true}).evaluate(el=>{
        const button=el.getBoundingClientRect(),icon=el.querySelector('[data-slot="leadingIcon"]').getBoundingClientRect();
        const x=button.x+button.width/2,y=button.y+button.height/2;
        return {dx:icon.x+icon.width/2-x,dy:icon.y+icon.height/2-y,
          touchable:[[-21,0],[21,0],[0,-21],[0,21]].every(([dx,dy])=>el.contains(document.elementFromPoint(x+dx,y+dy)))};
      });
      assert.ok(Math.abs(geometry.dx)<1 && Math.abs(geometry.dy)<1,`${name}: centered icon ${JSON.stringify(geometry)}`);
      assert.ok(geometry.touchable,`${name}: 44px touch area`);
    };
    for(const name of ['Прикрепить файлы и фото','Отправить']) await checkIcon(name);
    const menuBounds=await page.getByRole('button',{name:'Показать диалоги',exact:true}).boundingBox();
    assert.ok(menuBounds.height>=44 && menuBounds.width>=44,'Sidebar toggle: touch target');
    await expect(page.getByRole('button',{name:'Переименовать диалог',exact:true})).toBeHidden();
    const checkFits=async(height,top=0)=>{
      await expect(async()=>{
        const {shell,composer,transcript,send,overflow}=await page.evaluate(()=>{
          const rect=selector=>document.querySelector(selector).getBoundingClientRect().toJSON();
          return {shell:rect('.chat-viewport'),composer:rect('[data-testid="chat-composer"]'),transcript:rect('[data-testid="chat-transcript"]'),
            send:rect('.chat-prompt button:last-child'),overflow:document.documentElement.scrollWidth>innerWidth || document.documentElement.scrollHeight>innerHeight+1};
        });
        assert.equal(Math.round(shell.height),height);
        assert.ok(composer.y>=top && composer.bottom<=height+top+1,JSON.stringify(composer));
        assert.ok(send.y>=composer.y && send.bottom<=composer.bottom,JSON.stringify({composer,send}));
        assert.ok(transcript.height>30,JSON.stringify(transcript));
        assert.equal(overflow,false);
      }).toPass({timeout:5000});
    };
    await checkFits(568);
    await input.fill('Мобильный черновик');
    await page.evaluate(()=>{
      Object.defineProperties(visualViewport,{height:{configurable:true,value:330},offsetTop:{configurable:true,value:38}});
      visualViewport.dispatchEvent(new Event('resize'));visualViewport.dispatchEvent(new Event('scroll'));
    });
    await expect.poll(()=>page.locator('.chat-viewport').first().evaluate(el=>Math.round(el.getBoundingClientRect().height))).toBe(330);
    await checkFits(330,38);
    await page.getByTestId('composer-plan').getByRole('button').click();
    await checkFits(330,38);
    await input.fill(Array(20).fill('Длинный черновик').join('\n'));await checkFits(330,38);
    await input.fill('Мобильный черновик');
    await expect(input).toHaveText('Мобильный черновик');
    await page.screenshot({path:'/tmp/kodrik-chat-mobile-keyboard.png'});
    await page.evaluate(()=>{delete visualViewport.height;delete visualViewport.offsetTop;visualViewport.dispatchEvent(new Event('resize'));});
    await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    const dialog=page.getByRole('dialog');await expect(dialog).toBeVisible();
    await expect.poll(()=>dialog.evaluate(el=>Math.round(el.getBoundingClientRect().x))).toBe(0);
    const panel=await dialog.boundingBox();
    for(const name of ['Профиль']) {
      const bounds=await dialog.getByRole('button',{name,exact:true}).boundingBox();
      assert.ok(bounds.x>=panel.x && bounds.x+bounds.width<=panel.x+panel.width,`${name}: fits the sidebar`);
      await checkIcon(name);
    }
    const dialogSearch=dialog.getByRole('textbox',{name:'Поиск диалогов',exact:true});
    const dialogSearchToggle=dialog.getByRole('button',{name:'Поиск диалогов',exact:true});
    await expect(dialogSearch).toHaveCount(0);
    await dialogSearchToggle.click();
    await expect(dialogSearch).toBeFocused();
    await page.screenshot({path:'/tmp/kodrik-chat-mobile-menu.png'});
    await dialogSearch.fill('нет такого диалога');
    await expect(dialog.getByText('Диалоги не найдены.',{exact:true})).toBeVisible();
    await dialogSearch.press('Escape');
    await expect(dialogSearch).toHaveCount(0);
    await expect(dialogSearchToggle).toBeFocused();
    await expect(dialog.getByRole('navigation',{name:'История диалогов'}).locator('[data-conversation-id]').first()).toBeVisible();
    await page.keyboard.press('Escape');await expect(dialog).toHaveCount(0);
    await page.setViewportSize({width:844,height:390});await checkFits(390);
    await page.setViewportSize({width:390,height:844});await checkFits(844);
    await page.screenshot({path:'/tmp/kodrik-chat-mobile-app.png'});
    await page.reload();await expect(input).toBeFocused();await expect(input).toHaveText('Мобильный черновик');
    const manifest=await page.locator('link[rel="manifest"]').getAttribute('href');
    assert.equal(manifest,new URL('chat/manifest.webmanifest',base).pathname);
    await input.fill('wait');await input.press('Enter');
    await page.getByText('Жду остановки',{exact:true}).waitFor();
    await checkIcon('Остановить');
    await page.getByRole('button',{name:'Остановить',exact:true}).click();
    await expect(page.getByRole('button',{name:'Отправить',exact:true})).toBeVisible();
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('chat UX preserves drafts and attachments across conversations and permits composing while busy',{timeout:60000},async()=>{
  const first=await(await request('sessions',{})).json(),second=await(await request('sessions',{})).json();
  await request('send',{id:first.id,text:'draft conversation'});
  await expect.poll(async()=>(await(await request(`sessions/${first.id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(first.id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await input.fill('Сохранённый черновик');
    await input.evaluate(el=>{const data=new DataTransfer();data.items.add(new File(['draft'],'draft.txt',{type:'text/plain'}));el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));});
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await expect(input).toHaveText('');
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${first.id}"]`).click();
    await expect(input).toHaveText('Сохранённый черновик');
    await expect(page.getByText('draft.txt',{exact:true})).toBeVisible();
    await page.reload();
    await expect(input).toHaveText('Сохранённый черновик');
    await expect(page.getByText('Повторно выберите вложения: draft.txt',{exact:false})).toBeVisible();
    await input.fill('wait');await input.press('Enter');
    await page.getByText('Жду остановки',{exact:true}).waitFor();
    await expect(input).toBeEditable();
    await input.fill('Следующий вопрос');
    await expect(input).toHaveText('Следующий вопрос');
    await expect(page.getByRole('button',{name:'Остановить',exact:true})).toHaveCount(0);
    await request(`sessions/${first.id}/stop`,{});
    await expect(page.getByRole('button',{name:'Отправить',exact:true})).toBeEnabled();
    await page.reload();await expect(input).toHaveText('Следующий вопрос');
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('нет такого названия');
    await expect(page.getByText('Диалоги не найдены.',{exact:true})).toBeVisible();
    await expect(input).toHaveText('Следующий вопрос');
    await page.getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('draft conversation');
    await expect(page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${first.id}"]`)).toBeVisible();
    await page.getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    await expect(page.getByRole('navigation',{name:'История диалогов'}).locator('time').first()).toBeVisible();
    const listed=await(await request('sessions')).json();
    assert.ok(listed.find(session=>session.id===first.id).updated_at);
    assert.equal(listed.find(session=>session.id===second.id),undefined,'An unsent draft is absent from conversation history');
  }finally{await browser.close();}
});

test('web chat steers the current answer after a tool with text, files and photos',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser);await page.setViewportSize({width:390,height:844});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    const photo=await page.screenshot({clip:{x:0,y:0,width:2,height:2}});
    await input.fill('slowtool');await input.press('Enter');
    await expect(page.getByRole('button',{name:/^Вызовы инструментов .*В работе: 1/})).toBeVisible();
    await expect(page.locator('.message [data-slot="leadingAvatar"]')).toHaveCount(0);
    await input.fill('queued browser text');
    await expect(page.getByRole('button',{name:'Отправить',exact:true})).toBeEnabled();
    await expect(page.getByRole('button',{name:'Остановить',exact:true})).toHaveCount(0);
    await page.getByRole('button',{name:'Отправить',exact:true}).click();
    await expect(page.locator('.message').getByText('queued browser text',{exact:true})).toHaveCount(1);
    await expect(page.locator('.message').getByText('Сообщение будет передано агенту после завершения текущего инструмента или ответа',{exact:true})).toBeVisible();
    await expect(page.getByRole('button',{name:'Остановить',exact:true})).toBeVisible();
    await expect(input).toHaveText('');await expect(input).toBeEditable();
    await input.evaluate((el,bytes)=>{const data=new DataTransfer();data.items.add(new File(['queued browser file'],'queued-browser.txt',{type:'text/plain'}));data.items.add(new File([new Uint8Array(bytes)],'queued-photo.png',{type:'image/png'}));el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));},[...photo]);
    await input.press('Enter');
    await expect(page.locator('.message').getByText('queued-browser.txt',{exact:true})).toHaveCount(1);
    await page.reload();
    await expect(page.locator('.message').getByText('queued browser text',{exact:true})).toHaveCount(1);
    await expect(page.locator('.message').getByText('queued-browser.txt',{exact:true})).toHaveCount(1);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-chat-queue-mobile.png',fullPage:true});
    await expect(page.locator('.message').getByRole('link',{name:'queued-browser.txt',exact:true})).toHaveCount(1);
    await expect(page.locator('.message img')).toHaveJSProperty('naturalWidth',2);
    await expect(page.locator('.message').getByText('Сообщение будет передано агенту после завершения текущего инструмента или ответа',{exact:true})).toHaveCount(0);
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
    const snapshot=await(await request(`sessions/${id}/run`)).json();
    assert.deepEqual(snapshot.messages.filter(m=>m.role==='user').map(m=>m.parts.find(p=>p.type==='text')?.text||m.parts.find(p=>p.filename==='queued-browser.txt')?.filename),['slowtool','queued browser text','queued-browser.txt']);
  }finally{await browser.close();}
});

test('web chat steers a changed draft after uncertain admission and Stop preserves consumed input',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json(),requestId=crypto.randomUUID();
  await request('send',{id,request_id:requestId,text:'thinking'});
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser);
    await page.addInitScript(({id,requestId})=>{
      sessionStorage.setItem(`kodrik.pending.${id}`,JSON.stringify({id:requestId,text:'thinking',files:[]}));
      sessionStorage.setItem(`kodrik.draft.${id}`,JSON.stringify({text:'backoff',files:[]}));
    },{id,requestId});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(page.getByRole('button',{name:'Отправить',exact:true})).toBeEnabled();
    await input.press('Enter');
    await expect(page.locator('.message').getByText('backoff',{exact:true})).toHaveCount(1);
    await expect(input).toHaveText('');
    await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).messages.filter(m=>m.role==='user').map(m=>m.parts[0].text)).toEqual(['thinking','backoff']);
    await page.getByRole('button',{name:'Остановить',exact:true}).click();
    await expect(page.locator('.message').getByText('backoff',{exact:true})).toHaveCount(1);
    await expect(page.getByRole('button',{name:'Остановить',exact:true})).toHaveCount(0);
    await expect(page.getByRole('button',{name:'Продолжить очередь',exact:true})).toHaveCount(0);
    await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
    await input.fill('new message after stop');await input.press('Enter');
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
    const snapshot=await(await request(`sessions/${id}/run`)).json();
    assert.deepEqual(snapshot.messages.filter(m=>m.role==='user').map(m=>m.parts[0].text),['thinking','backoff','new message after stop']);
  }finally{await browser.close();}
});

test('composer switches one action and keeps its plan and hints attached on mobile',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);await page.setViewportSize({width:390,height:844});
    const snapshot={type:'snapshot',session_id:id,run_id:'active',revision:1,busy:true,cancel_requested:false,phase:'NeedModel',blocked_reason:null,live:{current:null,interrupted:null},queued:[],
      messages:[{id:'initial',role:'user',parts:[{type:'text',text:'Сделай страницу'}]}],
      plan:{explanation:'Сначала данные, затем проверка результата.',plan:[{step:'Подготовить данные',status:'completed'},{step:'Создать страницу и проверить длинный заголовок текущего шага на телефоне',status:'in_progress'},{step:'Проверить результат',status:'pending'}]}};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    const prompt=page.locator('.chat-prompt').filter({has:input});
    const working=page.getByTestId('chat-transcript').getByText('Кодрик работает…',{exact:true});
    await expect(working).toBeVisible();
    await expect(working).toHaveAttribute('data-slot','base');
    await expect(page.getByText('Кодрик работает…',{exact:true})).toHaveCount(1);
    await expect(prompt.getByRole('button',{name:'Остановить',exact:true})).toBeVisible();
    const stop=prompt.getByRole('button',{name:'Остановить',exact:true});
    assert.equal((await stop.innerText()).trim(),'');
    const initialHeight=await input.evaluate(el=>el.getBoundingClientRect().height);
    for(let rows=2;rows<=4;rows++) {
      await input.fill(Array(rows).fill('Строка').join('\n'));
      await expect.poll(()=>input.evaluate(el=>el.getBoundingClientRect().height)).toBe(rows*24+8);
    }
    const maxHeight=await input.evaluate(el=>el.getBoundingClientRect().height);
    assert.ok(maxHeight>initialHeight);
    await input.fill(Array(20).fill('Длинная строка черновика').join('\n'));
    await expect.poll(()=>input.evaluate(el=>el.getBoundingClientRect().height)).toBe(maxHeight);
    assert.ok(await input.evaluate(el=>el.scrollHeight>el.clientHeight));
    const send=prompt.getByRole('button',{name:'Отправить',exact:true});
    assert.equal((await send.innerText()).trim(),'');
    const layout=await prompt.evaluate(el=>{
      const rect=selector=>el.querySelector(selector).getBoundingClientRect().toJSON();
      return {upload:rect('[aria-label="Прикрепить файлы и фото"]'),input:rect('[role="textbox"]'),send:rect('[aria-label="Отправить"]')};
    });
    assert.ok(layout.input.bottom<=layout.upload.y && layout.upload.right<=layout.send.x,JSON.stringify(layout));
    assert.ok(Math.abs(layout.upload.y-layout.send.y)<2,JSON.stringify(layout));
    await input.fill('');
    await expect.poll(()=>input.evaluate(el=>el.getBoundingClientRect().height)).toBe(initialHeight);
    await expect(prompt.getByRole('button',{name:'Отправить',exact:true})).toHaveCount(0);
    await input.fill('Уточнение');
    await expect(prompt.getByRole('button',{name:'Отправить',exact:true})).toBeEnabled();
    await expect(prompt.getByRole('button',{name:'Остановить',exact:true})).toHaveCount(0);
    await input.fill('');
    await input.evaluate(el=>{const data=new DataTransfer();data.items.add(new File(['attachment'],'draft.txt',{type:'text/plain'}));el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));});
    await expect(prompt.getByRole('button',{name:'Отправить',exact:true})).toBeEnabled();
    await expect(prompt.getByRole('button',{name:'Остановить',exact:true})).toHaveCount(0);
    await expect(prompt.getByText('Enter — отправить',{exact:false})).toHaveCount(0);
    await expect(page.getByText('Enter — отправить · Shift + Enter — новая строка',{exact:true})).toBeHidden();
    const planBlock=page.getByTestId('composer-plan');
    const plan=planBlock.getByRole('button');
    await expect(prompt.getByTestId('composer-plan')).toHaveCount(0);
    await expect(plan.getByText('План · Создать страницу и проверить длинный заголовок текущего шага на телефоне', {exact:true})).toBeVisible();
    await expect(plan.getByText('В работе: 1', {exact:true})).toBeVisible();
    await expect(plan.getByText('Готово: 1', {exact:true})).toBeVisible();
    await expect(plan.getByText('Ожидают: 1', {exact:true})).toBeVisible();
    await expect(page.getByTestId('chat-transcript').getByTestId('composer-plan')).toHaveCount(0);
    assert.ok(!['transparent','rgba(0, 0, 0, 0)'].includes(await planBlock.evaluate(el=>getComputedStyle(el).backgroundColor)));
    const chevron=plan.locator('[data-slot="trailingIcon"]');
    const collapsedChevron=await chevron.evaluate(el=>getComputedStyle(el).rotate);
    await plan.click();
    await expect(plan).toHaveAttribute('aria-expanded','true');
    await expect(chevron).toHaveCSS('rotate','180deg');
    await expect(planBlock.getByRole('list',{name:'Шаги плана'})).toBeVisible();
    const planRows=planBlock.getByRole('list',{name:'Шаги плана'}).getByRole('listitem');
    await expect(planRows.nth(1)).toHaveAttribute('aria-current','step');
    await expect(planRows.nth(1).getByText('В работе',{exact:true})).toBeVisible();
    await expect(planRows.nth(1).locator('.motion-safe\\:animate-spin')).toHaveCSS('animation-name','spin');
    await expect(planBlock.getByRole('list',{name:'Шаги плана'})).toContainText('Проверить результат');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-composer-plan-mobile.png',fullPage:true,animations:'disabled'});
    await page.setViewportSize({width:1280,height:900});
    await expect(page.getByText('Enter — отправить · Shift + Enter — новая строка',{exact:true})).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-composer-plan-desktop.png',fullPage:true,animations:'disabled'});
    await plan.click();await expect(planBlock.getByRole('list',{name:'Шаги плана'})).toBeHidden();
    await expect(chevron).toHaveCSS('rotate',collapsedChevron);
    snapshot.plan.plan[1].status='completed';snapshot.plan.plan[2].status='in_progress';snapshot.revision++;
    await expect(plan.getByText('План · Проверить результат',{exact:true})).toBeVisible();
    await expect(plan.getByText('Готово: 2',{exact:true})).toBeVisible();
    await expect(plan).toHaveAttribute('aria-expanded','false');
    snapshot.plan.plan[2].status='completed';snapshot.busy=false;snapshot.phase='Completed';snapshot.revision++;
    await expect(plan.getByText('План',{exact:true})).toBeVisible();
    await expect(working).toHaveCount(0);
  } finally {await browser.close();}
});

test('conversation history loads on scroll and the header pencil renames an unloaded dialog',{timeout:60000},async()=>{
  const ids=[];
  for(let i=0;i<65;i++) {
    const {id}=await(await request('sessions',{})).json();
    await request('send',{id,text:`Диалог истории ${i}`});
    await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
    ids.push(id);
  }
  const browser=await chromium.launch({headless:true});let releasePage;
  try {
    const page=await signedPage(browser),lists=[];
    page.on('request',r=>{const url=new URL(r.url());if(url.pathname.endsWith('/api/chat/sessions')&&r.method()==='GET') lists.push(url);});
    await page.goto(new URL(`app/chat/${encodeURIComponent(ids[0])}`,base).href);
    const nav=page.getByRole('navigation',{name:'История диалогов'}),rows=nav.locator('[data-conversation-id]');
    await expect(rows).toHaveCount(30);
    assert.equal(lists.length,1,'initial navigation must fetch just one page');
    assert.equal(await nav.locator(`[data-conversation-id="${ids[0]}"]`).count(),0);
    const pencil=page.getByRole('button',{name:'Переименовать диалог',exact:true});
    await pencil.waitFor();await page.mouse.move(900,500);
    await expect.poll(()=>pencil.evaluate(el=>getComputedStyle(el).opacity)).toBe('0');
    await pencil.locator('..').hover();
    await expect.poll(()=>pencil.evaluate(el=>getComputedStyle(el).opacity)).toBe('1');
    await page.mouse.move(900,500);
    await expect.poll(()=>pencil.evaluate(el=>getComputedStyle(el).opacity)).toBe('0');
    await pencil.focus();
    await expect.poll(()=>pencil.evaluate(el=>getComputedStyle(el).opacity)).toBe('1');
    await pencil.click();
    await page.getByRole('textbox',{name:'Название диалога',exact:true}).fill('Старый диалог из заголовка');
    await page.getByRole('button',{name:'Сохранить название',exact:true}).click();
    await expect(page.getByText('Старый диалог из заголовка',{exact:true})).toBeVisible();
    await expect(rows).toHaveCount(30);
    let failAppend=true;
    await page.route('**/api/chat/sessions?*',async route=>{
      if(new URL(route.request().url()).searchParams.get('offset')==='30' && failAppend) {
        failAppend=false;await route.fulfill({status:503,json:{error:'Temporary failure'}});
      } else await route.continue();
    });
    await nav.evaluate(el=>{el.scrollTop=el.scrollHeight;});
    await nav.getByRole('button',{name:'Повторить загрузку',exact:true}).click();
    await expect(rows).toHaveCount(60);
    const count=lists.length;
    await nav.evaluate(el=>{el.dispatchEvent(new Event('scroll'));});
    assert.equal(lists.length,count,'appending a page must not eagerly request the remainder');
    await page.setViewportSize({width:390,height:844});
    await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    const mobile=page.getByRole('dialog').getByRole('navigation',{name:'История диалогов'});
    let pageStarted=false;
    const gate=new Promise(resolve=>{releasePage=resolve});
    await page.route('**/api/chat/sessions?*',async route=>{
      if(new URL(route.request().url()).searchParams.get('offset')!=='60') {await route.fallback();return;}
      const response=await route.fetch();pageStarted=true;await gate;await route.fulfill({response});
    });
    await expect.poll(async()=>{
      await mobile.evaluate(el=>{el.scrollTop=el.scrollHeight;el.dispatchEvent(new Event('scroll'));});
      return pageStarted;
    }).toBe(true);
    await page.getByRole('dialog').getByRole('button',{name:'Поиск диалогов',exact:true}).click();
    await page.getByRole('dialog').getByRole('textbox',{name:'Поиск диалогов',exact:true}).fill('Старый диалог из заголовка');
    await expect(mobile.locator('[data-conversation-id]')).toHaveCount(1);
    const appended=page.waitForResponse(r=>new URL(r.url()).searchParams.get('offset')==='60');
    releasePage();await(await appended).finished();
    await expect(mobile.locator('[data-conversation-id]')).toHaveCount(1);
    await mobile.locator('[data-conversation-id]').click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
  }finally{releasePage?.();await browser.close();}
});

test('conversation list retry restores a direct link and refreshes an exhausted list',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'Сохранённый диалог'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);let failLists=true;
    // Keep automatic refreshes failing until the retry button is actually clicked.
    const retry=page.getByRole('button',{name:'Повторить загрузку',exact:true});
    await page.exposeFunction('allowListRetry',()=>{failLists=false;});
    await page.addInitScript(()=>document.addEventListener('click',event=>{
      if(event.target.closest('button')?.textContent.trim()==='Повторить загрузку') window.allowListRetry();
    },true));
    await page.addInitScript(id=>sessionStorage.setItem(`kodrik.draft.${id}`,JSON.stringify({text:'Черновик существующего диалога',files:[]})),id);
    await page.route('**/api/chat/sessions?*',async route=>{
      if(failLists) {await route.fulfill({status:503,json:{error:'Temporary failure'}});return;}
      const response=await route.fetch();
      // Exercise an exhausted archive using real conversation metadata.
      await route.fulfill({response,json:(await response.json()).slice(0,5)});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByRole('button',{name:'Повторить загрузку',exact:true})).toBeVisible();
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toHaveText('');
    await retry.click();
    await expect(input).toHaveText('Черновик существующего диалога');
    await input.fill('Продолжение сохранённого черновика');
    assert.equal(await page.evaluate(id=>JSON.parse(sessionStorage.getItem(`kodrik.draft.${id}`)).text,id),'Продолжение сохранённого черновика');
    await page.getByRole('button',{name:'Переименовать диалог',exact:true}).click();
    await page.getByRole('textbox',{name:'Название диалога',exact:true}).fill('Восстановлено после ошибки');
    failLists=true;
    await page.getByRole('button',{name:'Сохранить название',exact:true}).click();
    await expect(page.getByRole('button',{name:'Повторить загрузку',exact:true})).toBeVisible();
    await retry.click();
    await expect(page.locator('.conversation-heading')).toContainText('Восстановлено после ошибки');
    await expect(page.getByRole('button',{name:'Повторить загрузку',exact:true})).toHaveCount(0);
  }finally{await browser.close();}
});

test('chat UX groups technical steps, folds old documents and expands the latest snapshot without losing local state',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser),errors=[];page.on('pageerror',e=>errors.push(e.message));
    const url=new URL('pages/preview/',base).href;
    const doc=(call,body)=>({type:'dynamic-tool',toolCallId:call,toolName:'show_ui',state:'output-available',input:{},output:{url,document:{version:1,title:'Проверка документа',body,sources:[]}}});
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[{id:'answer',role:'assistant',parts:[
      {type:'dynamic-tool',toolCallId:'a',toolName:'exec_command',state:'output-available',input:{cmd:'test'},output:'ok'},
      doc('old','::unknown-component\n::'),
      doc('new','# Актуальный документ\n\n[Справка](https://example.com/docs)\n\n::u-button{to="https://example.com/action" target="_self" label="Открыть справку"}\n::\n\n::u-input{placeholder="Черновик внутри документа"}\n::'),
      {type:'text',text:'Готово'},
    ]}]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByRole('list',{name:'Шаги инструментов'})).toBeHidden();
    await expect(page.getByRole('button',{name:/^exec_command\b/})).toHaveCount(0);
    await expect(page.getByText('Не удалось отобразить документ',{exact:true})).toHaveCount(0);
    await expect(page.getByText('Снимок на момент создания. Данные на странице могут измениться.',{exact:true})).toBeVisible();
    await expect(page.getByRole('link',{name:'Открыть страницу',exact:true})).toHaveAttribute('href',url);
    await expect(page.getByRole('link',{name:'Открыть страницу',exact:true})).not.toHaveAttribute('target','_blank');
    for(const name of ['Справка','Открыть справку']) {
      await expect(page.getByRole('link',{name,exact:true})).toHaveAttribute('target','_blank');
    }
    await page.getByPlaceholder('Черновик внутри документа').fill('Остаётся при разворачивании');
    snapshot.revision++;
    snapshot.messages[0].parts.push({type:'text',text:'Обновлены метаданные диалога'});
    await expect(page.getByText('Обновлены метаданные диалога',{exact:true})).toBeVisible();
    await expect(page.getByPlaceholder('Черновик внутри документа')).toHaveValue('Остаётся при разворачивании');
    await page.getByRole('button',{name:'Развернуть документ',exact:true}).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await expect(page.getByRole('dialog').getByPlaceholder('Черновик внутри документа')).toHaveValue('Остаётся при разворачивании');
    await page.keyboard.press('Escape');await expect(page.getByRole('dialog')).toHaveCount(0);
    await expect(page.getByPlaceholder('Черновик внутри документа')).toHaveValue('Остаётся при разворачивании');
    await page.screenshot({path:'/tmp/kodrik-chat-ux-document.png',fullPage:true});
    await page.setViewportSize({width:390,height:844});
    await page.getByRole('button',{name:'Развернуть документ',exact:true}).click();
    await expect(page.getByRole('dialog').getByPlaceholder('Черновик внутри документа')).toHaveValue('Остаётся при разворачивании');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await expect(page.getByRole('dialog')).toHaveCSS('opacity','1');
    await page.screenshot({path:'/tmp/kodrik-chat-ux-expanded-mobile.png',fullPage:true,animations:'disabled'});
    await page.getByRole('button',{name:'Закрыть документ',exact:true}).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    snapshot.revision++;
    snapshot.messages[0].parts[2].output.document.body+='\n\nСодержимое документа обновилось';
    await expect(page.getByText('Содержимое документа обновилось',{exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Предыдущая версия документа',exact:true}).click();
    await expect(page.getByText('Не удалось отобразить документ',{exact:true})).toBeVisible();
    const shell=page.getByRole('button',{name:'test Команда завершилась',exact:true});
    await expect(shell).toBeHidden();
    await page.getByRole('button',{name:'Вызовы инструментов (3)',exact:true}).click();
    await expect(shell).toHaveAttribute('aria-expanded','false');
    await shell.click();
    await expect(page.locator('pre[data-stream="stdout"]')).toHaveText('ok');
    await shell.click();
    await expect(shell).toBeFocused();
    await expect(page.locator('pre[data-stream="stdout"]')).toHaveCount(0);
    snapshot.revision++;
    const inline=doc('inline','::u-input{placeholder="Встроенный ответ"}\n::');
    delete inline.output.url;
    snapshot.messages[0].parts=[inline];
    await expect(page.getByPlaceholder('Встроенный ответ')).toBeEditable();
    await expect(page.getByRole('button',{name:'Развернуть документ',exact:true})).toHaveCount(0);
    await expect(page.getByText('Снимок на момент создания. Данные на странице могут измениться.',{exact:true})).toHaveCount(0);
    assert.deepEqual(errors,[]);
  }finally{await browser.close();}
});

test('long MCP tool names keep user messages inside the viewport (KOD-7)',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:320,height:844}});
    const name='mcp__homeassistant__'+'x'.repeat(45);
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[
      {id:'before-tool',role:'user',parts:[{type:'text',text:'Проверь состояние устройств'}]},
      {id:'long-tool',role:'assistant',parts:[{type:'dynamic-tool',toolCallId:'long-name',toolName:name,state:'output-available',input:{},output:{result:'ok'}}]},
      {id:'after-tool',role:'user',parts:[{type:'text',text:'Покажи результат'}]},
    ]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.route('**/api/chat/sessions',r=>r.request().method()==='POST'?r.fulfill({json:{id,title:'',busy:false,updated_at:null}}):r.continue());
    await page.goto(new URL('app/chat',base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await input.fill('Проверь состояние устройств');await input.press('Enter');
    const tool=page.getByRole('button',{name:`${name} Завершено`,exact:true});
    const group=page.getByRole('button',{name:'Вызовы инструментов (1)',exact:true});
    async function checkWidth() {
      const transcript=page.getByTestId('chat-transcript');
      const dimensions=await transcript.evaluate(el=>({width:el.clientWidth,scroll:el.scrollWidth}));
      assert.ok(dimensions.scroll<=dimensions.width,`Transcript stays within its width: ${JSON.stringify(dimensions)}`);
      for(const id of ['before-tool','after-tool']) {
        const box=await page.locator(`[data-message-id="${id}"] [data-slot="content"]`).boundingBox();
        assert.ok(box.x>=0 && box.x+box.width<=page.viewportSize().width,`User message stays visible: ${JSON.stringify(box)}`);
      }
    }
    for(const width of [320,390,1280]) {
      await page.setViewportSize({width,height:844});
      await expect(tool).toBeHidden();
      await group.click();
      await expect(tool).toBeVisible();
      await checkWidth();
      await tool.click();
      await expect(page.locator('[data-message-id="long-tool"] pre').last()).toContainText('ok');
      await checkWidth();
      await page.screenshot({path:`/private/tmp/kodrik-KOD-7-${width}.png`,fullPage:true,animations:'disabled'});
      await tool.click();
      await checkWidth();
      await group.click();
    }
    await page.setViewportSize({width:320,height:844});
    await page.reload();
    await expect(group).toHaveAttribute('aria-expanded','false');
    await checkWidth();
  } finally {await browser.close();}
});

test('tool groups hide all calls by default and expand independently around text',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const tools=Array.from({length:20},(_,i)=>({type:'dynamic-tool',toolCallId:`step-${i}`,toolName:'exec_command',state:'output-available',input:{cmd:`cargo test --package crate-${i}`},output:'ok'}));
    tools[19]={...tools[19],state:'output-error',errorText:'Command failed'};
    const lookup={type:'dynamic-tool',toolCallId:'lookup',toolName:'mcp_search',state:'output-available',input:{},output:{}};
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},plan:null,queued:[],messages:[{id:'steps',role:'assistant',parts:[...tools,lookup,{type:'text',text:'Промежуточный ответ'}, {...lookup,toolCallId:'followup'}]}]};
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const list=page.getByRole('list',{name:'Шаги инструментов'});
    const group=page.getByRole('button',{name:'Вызовы инструментов (21) · С ошибками: 1',exact:true});
    const nextGroup=page.getByRole('button',{name:'Вызовы инструментов (1)',exact:true});
    for(const viewport of [{width:1280,height:900},{width:390,height:844}]) {
      await page.setViewportSize(viewport);
      await expect(group).toHaveAttribute('aria-expanded','false');
      await expect(list.getByRole('button')).toHaveCount(0);
      await group.press('Enter');
      await expect(list.getByRole('button')).toHaveCount(21);
      await expect(list.getByRole('button',{name:/^mcp_search/})).toHaveCount(1);
      await expect(page.getByText('Промежуточный ответ',{exact:true})).toBeVisible();
      await expect(nextGroup).toHaveAttribute('aria-expanded','false');
      const first=list.getByRole('button',{name:'cargo test --package crate-0 Команда завершилась',exact:true});
      const last=list.getByRole('button',{name:'cargo test --package crate-19 Ошибка',exact:true});
      await expect(first).toHaveAttribute('aria-expanded','false');
      await expect(last).toHaveAttribute('aria-expanded','false');
      await first.click();
      await expect(page.locator('pre').first()).toContainText('cargo test --package crate-0');
      await last.click();
      await expect(page.getByRole('alert')).toHaveText('Command failed');
      await last.click();
      await expect(last).toBeFocused();
      await expect(first).toHaveAttribute('aria-expanded','true');
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await first.click();
      await expect(first).toHaveAttribute('aria-expanded','false');
      await group.click();
      await expect(list.getByRole('button')).toHaveCount(0);
      await page.screenshot({path:`/tmp/kodrik-tool-steps-${viewport.width}.png`,fullPage:true,animations:'disabled'});
    }
  } finally {await browser.close();}
});

test('shell stdout and stderr stream into flat rows without resetting the disclosure',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:320,height:844}});
    const command='printf sample';
    const pending=(toolCallId,toolName='exec_command')=>({type:'dynamic-tool',toolCallId,toolName,state:'input-available',input:{cmd:command}});
    const a=pending('a'),b=pending('b','local__exec__719e6926f958f45893bc00ee50e2e1ae');
    const snapshot={type:'snapshot',session_id:id,run_id:'shell',revision:1,busy:true,cancel_requested:false,phase:null,blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],messages:[{id:`${id}:1`,role:'assistant',parts:[a,b]}]};
    await page.route('**/run',r=>r.fulfill({json:snapshot}));
    await page.route('**/events',r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const list=page.getByRole('list',{name:'Tool steps'}),rows=list.getByRole('listitem');
    const first=rows.nth(0),second=rows.nth(1);
    const aToggle=first.getByRole('button'),bToggle=second.getByRole('button');
    const group=page.getByRole('button',{name:/^Tool calls \(2\)/});
    await expect(group).toHaveAccessibleName('Tool calls (2) · Running: 2');
    await expect(aToggle).toBeHidden();
    await group.click();
    await expect(aToggle).toHaveAccessibleName(`${command} Running`);
    await expect(aToggle).toHaveAttribute('aria-expanded','false');
    await aToggle.press('Enter');
    await expect(first.getByText('Waiting for output…')).toBeVisible();
    const stdout=first.locator('[data-stream="stdout"]'),stderr=first.locator('[data-stream="stderr"]');
    const literal='  <img src=x onerror=alert(1)>\n\tline\n'+'x'.repeat(500);
    function update(parts) {snapshot.messages[0].parts=parts;snapshot.revision++}
    update([{...a,liveOutput:{stdout:literal,stderr:''}},{...b,liveOutput:{stdout:'other call',stderr:''}}]);
    await expect(stdout).toHaveJSProperty('textContent',literal);
    await expect(first.locator('img')).toHaveCount(0);
    await expect(bToggle).toHaveAttribute('aria-expanded','false');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await bToggle.click();
    await expect(second.locator('[data-stream="stdout"]')).toHaveText('other call');
    await bToggle.click();
    update([{...a,liveOutput:{stdout:literal+'\nnext chunk',stderr:'warning'}},{...b,liveOutput:{stdout:'another chunk',stderr:''}}]);
    await expect(stderr).toHaveText('warning');
    await expect(stdout).toHaveJSProperty('textContent',literal+'\nnext chunk');
    await expect(bToggle).toHaveAttribute('aria-expanded','false');
    update([{...a,state:'output-available',output:{stdout:'final output',stderr:'final warning',exit_code:7}},
      {...b,state:'output-available',output:{stdout:'second final',stderr:'',exit_code:0}}]);
    await expect(aToggle).toHaveAccessibleName(`${command} Failed · exit 7`);
    await expect(group).toHaveAccessibleName('Tool calls (2) · Failed: 1');
    await expect(group).toHaveAttribute('aria-expanded','true');
    await expect(aToggle).toHaveAttribute('aria-expanded','true');
    await expect(stdout).toHaveText('final output');
    await expect(stderr).toHaveText('final warning');
    await expect(bToggle).toHaveAccessibleName(`${command} Exited · 0`);
    await expect(bToggle).toHaveAttribute('aria-expanded','false');
    await bToggle.click();
    await expect(second.locator('[data-stream="stdout"]')).toHaveText('second final');
    await group.click();
    await expect(aToggle).toBeHidden();
    await group.click();
    await expect(stdout).toHaveText('final output');
  } finally {await browser.close()}
});

test('remote environment stays beside tool audit and updates without a run revision change',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  let finishStream;
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844}});
    const environment={session_id:id,environment:{connection_id:'connection',generation:'generation'},label:'Laptop <img src=x onerror=alert(1)>',project_root:'/work/'+'project/'.repeat(40),state:'connected',reason:null};
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,environment_revision:1,environment,busy:false,cancel_requested:false,phase:null,blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],subagents:[],command_approvals:[],command_audit_mode:'review',messages:[]};
    const streamReady=new Promise(resolve=>{finishStream=resolve});
    await page.route('**/run',route=>route.fulfill({json:snapshot}));
    await page.route('**/events',async route=>{
      await streamReady;
      const disconnected={...snapshot,environment_revision:2,environment:{...environment,state:'disconnected',reason:'TUI closed'}};
      const foreign={...snapshot,session_id:'another-session',revision:99,environment_revision:99,environment:{...environment,session_id:'another-session',label:'Wrong session'}};
      await route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(disconnected)}\n\ndata: ${JSON.stringify(foreign)}\n\n`});
    });
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const control=page.getByRole('button',{name:'Execution environment',exact:true});
    const audit=page.getByRole('button',{name:'Tool audit: AI review',exact:true});
    await expect(control).toBeVisible();
    assert.ok(await control.evaluate(el=>el.nextElementSibling?.getAttribute('aria-label')==='Tool audit: AI review' && !!el.closest('header')));
    await expect(page.getByTestId('chat-composer').getByRole('status',{name:'Execution environment',exact:true})).toHaveCount(0);
    await expect(control).toHaveAttribute('title',`Connected · ${environment.label}`);
    await control.click();
    const details=page.getByRole('status',{name:'Execution environment',exact:true});
    await expect(details).toContainText(environment.label);
    await expect(details).toContainText(environment.project_root);
    await expect(details.locator('img,script')).toHaveCount(0);
    finishStream();
    await expect(details).toContainText('Disconnected');
    await expect(details).toContainText('TUI closed');
    await expect(details).not.toContainText('Wrong session');
    await expect(control).toHaveAttribute('title',`Disconnected · ${environment.label}`);
    await page.unroute('**/events');
    await page.route('**/events',route=>route.fulfill({contentType:'text/event-stream',body:''}));
    await page.keyboard.press('Escape');
    for(const width of [1280,390,320]) {
      await page.setViewportSize({width,height:844});
      await expect(control).toBeInViewport();
      await expect(audit).toBeInViewport();
      const [connectionBox,auditBox]=await Promise.all([control.boundingBox(),audit.boundingBox()]);
      assert.ok(Math.abs(connectionBox.y-auditBox.y)<4,'connection and audit share a header row');
      await control.click();
      await expect(details).toBeVisible();
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      if(width!==320) await page.screenshot({path:`/tmp/kodrik-remote-header-${width}.png`,fullPage:true,animations:'disabled'});
      await page.keyboard.press('Escape');
    }
    snapshot.environment={...environment,session_id:'another-session'};
    await page.reload();
    await expect(audit).toBeEnabled();
    await expect(control).toHaveCount(0);
    snapshot.environment=null;
    await page.reload();
    await expect(audit).toBeEnabled();
    await expect(control).toHaveCount(0);
  } finally {finishStream?.();await browser.close()}
});

test('session command audit header offers four modes with durable state and errors',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  let finishSave;
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844}});
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],subagents:[],command_approvals:[],command_audit_mode:'trusted',command_audit_changes:[],messages:[]};
    await page.route('**/events',route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',route=>route.fulfill({json:snapshot}));
    const changes=[];
    await page.route('**/command-audit',async route=>{
      assert.equal(route.request().url(),new URL(`api/chat/sessions/${id}/command-audit`,base).href);
      assert.equal(route.request().method(),'POST');
      changes.push(route.request().postDataJSON());
      if(changes.length===1) {await route.fulfill({status:503,json:{error:'unavailable'}});return;}
      await new Promise(resolve=>{finishSave=resolve});
      snapshot.command_audit_changes.push({id:changes.length,before_message:0,created_at:'2026-12-01T19:09:00Z',from:snapshot.command_audit_mode,to:changes.at(-1).mode});
      snapshot.command_audit_mode=changes.at(-1).mode;
      if(snapshot.command_audit_mode==='trusted') snapshot.command_approvals=[];
      snapshot.revision++;
      await route.fulfill({status:204});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const button=page.getByRole('button',{name:/^Tool audit:/});
    const choose=async label=>{await button.click();await page.getByRole('menuitemcheckbox',{name:new RegExp(`^${label}`)}).click();};
    await expect(button).toHaveAccessibleName('Tool audit: Allow all');
    assert.ok(await button.evaluate(el=>!!el.closest('header')),'mode control belongs in the top header');
    await expect(button.locator('[class*="shield-off"]')).toHaveCount(1);
    await expect(page.getByTestId('chat-composer').getByRole('switch')).toHaveCount(0);
    await expect(page.getByRole('region',{name:'Action approvals',exact:true})).toHaveCount(0);
    const composer=page.getByRole('textbox',{name:'Message',exact:true});
    await composer.fill('Keep the draft');
    await choose('AI review');
    await expect(page.getByRole('alert')).toContainText('503');
    await expect(button).toHaveAccessibleName('Tool audit: Allow all');
    await expect(button).toBeEnabled();
    await expect(page.getByTestId('audit-mode-change')).toHaveCount(0);
    await choose('AI review');
    await expect(button).toBeDisabled();
    await expect.poll(()=>typeof finishSave).toBe('function');finishSave();finishSave=undefined;
    await expect(button).toHaveAccessibleName('Tool audit: AI review');
    await expect(button.locator('[class*="shield-check"]')).toHaveCount(1);
    await expect(composer).toHaveText('Keep the draft');
    await page.reload();await expect(button).toHaveAccessibleName('Tool audit: AI review');
    const notice=page.getByTestId('audit-mode-change').first();
    await expect(notice).toContainText('Tool audit: Allow all → AI review');
    await expect(notice.locator('time')).toHaveAttribute('datetime','2026-12-01T19:09:00Z');
    await choose('Read only');
    await expect.poll(()=>typeof finishSave).toBe('function');finishSave();finishSave=undefined;
    await expect(button).toHaveAccessibleName('Tool audit: Read only');
    await page.reload();await expect(button).toHaveAccessibleName('Tool audit: Read only');
    await choose('Always ask');
    await expect.poll(()=>typeof finishSave).toBe('function');finishSave();finishSave=undefined;
    await expect(button).toHaveAccessibleName('Tool audit: Always ask');
    await expect(button.locator('[class*="hand"]')).toHaveCount(1);
    for(const width of [1280,390]) {
      await page.setViewportSize({width,height:844});
      await expect(button).toBeInViewport();
      await expect(composer).toBeInViewport();
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await page.screenshot({path:`/tmp/kodrik-command-modes-${width}.png`,fullPage:true,animations:'disabled'});
    }
    snapshot.command_approvals=[{id:'pending',run_id:'run',call_id:'shell',cmd:'rm file',workdir:'/tmp',reason:'ignored',reason_code:'ask'}];snapshot.revision++;
    await page.reload();
    await expect(page.getByText('This session requires permission for every tool call',{exact:true})).toBeVisible();
    await choose('Allow all');
    await expect.poll(()=>typeof finishSave).toBe('function');finishSave();finishSave=undefined;
    await expect(page.getByRole('region',{name:'Action approvals',exact:true})).toHaveCount(0);
    assert.deepEqual(changes,[{mode:'review'},{mode:'review'},{mode:'read_only'},{mode:'ask'},{mode:'trusted'}]);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.evaluate(()=>localStorage.setItem('kodrik.language','ru'));await page.reload();
    const russian=page.getByRole('button',{name:'Проверка инструментов: Разрешать всё',exact:true});
    await expect(russian).toBeVisible();
    await page.unroute('**/command-audit');
    await page.route('**/command-audit',route=>route.fulfill({status:401,json:{error:'expired'}}));
    await russian.click();
    await page.getByRole('menuitemcheckbox',{name:/^Спрашивать всегда/}).click();
    await expect(page.getByRole('link',{name:'Войти',exact:true})).toBeVisible();
    await expect(russian).toBeDisabled();
  } finally {finishSave?.();await browser.close();}
});

test('profile command audit default affects new conversations and keeps existing modes',{timeout:60000},async()=>{
  await fetch(new URL('api/profile/command-audit',base),{method:'POST',headers:{Cookie:cookie,Origin:new URL(base).origin,'Content-Type':'application/json'},body:JSON.stringify({mode:'review'})});
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'Сохранённый диалог'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844}});
    await page.goto(new URL('app/profile',base).href);
    const section=page.getByRole('region',{name:'Tool audit in new conversations',exact:true});
    const button=section.getByRole('button',{name:/^New conversation mode:/});
    await expect(button).toHaveAccessibleName('New conversation mode: AI review');
    await expect(section.getByText('This mode applies only to new conversations and branches. Existing conversations keep their settings.',{exact:true})).toBeVisible();
    await page.route('**/api/profile/command-audit',route=>route.request().method()==='POST' ? route.fulfill({status:503,json:{error:'unavailable'}}) : route.continue());
    await button.click();await page.getByRole('menuitemcheckbox',{name:/^Always ask/}).click();
    await expect(section.getByRole('alert')).toContainText('503');
    await expect(button).toHaveAccessibleName('New conversation mode: AI review');
    await page.unroute('**/api/profile/command-audit');
    await button.click();await page.getByRole('menuitemcheckbox',{name:/^Read only/}).click();
    await expect(section.getByRole('status')).toHaveText('New conversation mode saved.');
    await page.reload();await expect(button).toHaveAccessibleName('New conversation mode: Read only');
    assert.equal((await(await request(`sessions/${id}/run`)).json()).command_audit_mode,'review');
    const fresh=await(await request('sessions',{})).json();
    assert.equal((await(await request(`sessions/${fresh.id}/run`)).json()).command_audit_mode,'read_only');
    await page.goto(new URL(`app/chat/${fresh.id}`,base).href);
    await expect(page.getByRole('button',{name:'Tool audit: Read only',exact:true})).toBeVisible();
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.evaluate(()=>localStorage.setItem('kodrik.language','ru'));
    await page.goto(new URL('app/profile',base).href);
    const russian=page.getByRole('region',{name:'Проверка инструментов в новых диалогах',exact:true});
    await expect(russian.getByRole('button',{name:'Режим новых диалогов: Только чтение',exact:true})).toBeVisible();
    await russian.getByRole('button',{name:'Режим новых диалогов: Только чтение',exact:true}).click();
    await page.getByRole('menuitemcheckbox',{name:/^Разрешать всё/}).click();
    await expect(russian.getByRole('status')).toHaveText('Режим новых диалогов сохранён.');
  } finally {
    await fetch(new URL('api/profile/command-audit',base),{method:'POST',headers:{Cookie:cookie,Origin:new URL(base).origin,'Content-Type':'application/json'},body:JSON.stringify({mode:'trusted'})});
    await browser.close();
  }
});

test('command approvals show exact arguments and require an explicit allow or reject',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  let finishDecision;
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844}}),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    const approvals=[
      {id:'approve-parent',run_id:'parent',call_id:'shell-1',cmd:`printf '%s\\n' '${'exact <command> & '.repeat(80)}'\nprintf done`,workdir:'/tmp/work dir',reason:'This command changes files.'},
      {id:'approve-child',run_id:'child',call_id:'mcp-2',tool_name:'mcp__files__delete',arguments_json:'{"path":"important.txt"}',cmd:'',workdir:null,reason:'The child task requests a destructive command.'},
    ];
    const snapshot={type:'snapshot',session_id:id,run_id:'parent',revision:1,busy:true,cancel_requested:false,phase:'NeedModel',blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],subagents:[],command_approvals:approvals,command_audit_mode:'review',messages:[]};
    await page.route('**/events',route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',route=>route.fulfill({json:snapshot}));
    const decisions=[];
    await page.route('**/command-approvals/*',async route=>{
      const approval=new URL(route.request().url()).pathname.split('/').at(-1);
      assert.equal(route.request().method(),'POST');
      assert.ok(route.request().url().includes(`/sessions/${id}/command-approvals/`));
      decisions.push({id:approval,...route.request().postDataJSON()});
      if(decisions.length===1) {await route.fulfill({status:503,json:{error:'unavailable'}});return;}
      await new Promise(resolve=>{finishDecision=resolve});
      snapshot.command_approvals=snapshot.command_approvals.filter(item=>item.id!==approval);snapshot.revision++;
      await route.fulfill({status:204});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const panel=page.getByRole('region',{name:'Action approvals',exact:true});
    const parent=panel.getByTestId('command-approval-approve-parent');
    await expect(parent.locator('pre')).toHaveText(JSON.stringify({tool:'exec_command',arguments:{cmd:approvals[0].cmd,workdir:approvals[0].workdir}},null,2));
    await expect(parent.locator('pre')).toContainText('/tmp/work dir');
    await expect(parent.getByText(approvals[0].reason,{exact:true})).toBeVisible();
    assert.equal(JSON.parse(await parent.locator('pre').textContent()).arguments.cmd,approvals[0].cmd);
    assert.ok(await parent.locator('pre').evaluate(el=>el.scrollWidth>el.clientWidth));
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    const composer=page.getByRole('textbox',{name:'Message',exact:true});
    await composer.fill('Keep this draft');
    assert.deepEqual(decisions,[],'ordinary chat text must not grant permission');
    const allow=parent.getByRole('button',{name:'Allow once',exact:true});
    await allow.click();
    await expect(parent.getByRole('alert')).toContainText('503');
    await expect(allow).toBeEnabled();
    await allow.click();
    await expect(allow).toBeDisabled();
    await expect(parent.getByRole('button',{name:'Reject',exact:true})).toBeDisabled();
    await expect.poll(()=>typeof finishDecision).toBe('function');finishDecision();finishDecision=undefined;
    await expect(parent).toHaveCount(0);
    const child=panel.getByTestId('command-approval-approve-child');
    await expect(child.locator('pre')).toContainText('mcp__files__delete');
    assert.deepEqual(JSON.parse(await child.locator('pre').textContent()).arguments,{path:'important.txt'});
    await child.getByRole('button',{name:'Reject',exact:true}).click();
    await expect.poll(()=>typeof finishDecision).toBe('function');finishDecision();finishDecision=undefined;
    await expect(panel).toHaveCount(0);
    assert.deepEqual(decisions,[{id:'approve-parent',approve:true},{id:'approve-parent',approve:true},{id:'approve-child',approve:false}]);
    await expect(composer).toHaveText('Keep this draft');
    snapshot.command_approvals=[approvals[0]];snapshot.revision++;
    await page.evaluate(()=>localStorage.setItem('kodrik.language','ru'));await page.reload();
    await expect(page.getByRole('button',{name:'Разрешить один раз',exact:true})).toBeVisible();
    await page.unroute('**/command-approvals/*');
    await page.route('**/command-approvals/*',route=>route.fulfill({status:401,json:{error:'expired'}}));
    await page.getByRole('button',{name:'Отклонить',exact:true}).click();
    await expect(page.getByRole('link',{name:'Войти',exact:true})).toBeVisible();
    await expect(page.getByRole('button',{name:'Разрешить один раз',exact:true})).toBeDisabled();
    assert.deepEqual(errors,[]);
  } finally {finishDecision?.();await browser.close();}
});

test('completed child task highlight has even space on both sides and its status aligns with the chevron',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],messages:[],
      subagents:[{id:'done',task:'Проверить тесты и поведение длинного заголовка задачи, который занимает две строки даже на широком экране. '.repeat(3),status:'completed',model:null,result:null,error:null}]};
    await page.route('**/events',route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',route=>route.fulfill({json:snapshot}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const panel=page.getByTestId('subagents-panel');
    await panel.getByRole('button',{name:/Дочерние задачи · 1/}).click();
    const details=panel.getByRole('button',{name:/Подробности задачи «Проверить тесты/});
    for(const viewport of [{width:1280,height:900},{width:390,height:844}]) {
      await page.setViewportSize(viewport);
      await expect(details).toBeVisible();
      const {left,right,paddingLeft,paddingRight}=await details.evaluate(button=>{
        const panel=button.closest('section').getBoundingClientRect();
        const rect=button.getBoundingClientRect();
        const style=getComputedStyle(button);
        return {left:rect.left-panel.left,right:panel.right-rect.right,
          paddingLeft:parseFloat(style.paddingLeft),paddingRight:parseFloat(style.paddingRight)};
      });
      assert.ok(left>0 && Math.abs(left-right)<1,`uneven row inset: ${left}px left, ${right}px right`);
      assert.ok(paddingLeft>0 && paddingLeft===paddingRight,`uneven or missing content padding: ${paddingLeft}px left, ${paddingRight}px right`);
      if(viewport.width===1280) {
        const offset=await details.evaluate(button=>{
          const center=element=>{const rect=element.getBoundingClientRect();return rect.top+rect.height/2};
          return center(button.querySelector('#status-done'))-center(button.lastElementChild);
        });
        assert.ok(Math.abs(offset)<1,`status is ${offset}px off the chevron center`);
      }
    }
  } finally {await browser.close();}
});

test('child task panel shows live outcomes and handles cancellation without losing the draft',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    const agents=[
      {id:'companion:subagent:active',task:'Проверить авторизацию',status:'running',model:'openai:gpt-test-fast',profile_name:'Ревьюер',result:null,error:null,token_usage:{input_tokens:3,output_tokens:null,cached_tokens:null,total_tokens:null,requests:1,partial:true}},
      {id:'companion:subagent:done',task:'Проверить тесты\nСверить граничные случаи',status:'completed',model:'openai:gpt-test-deep',result:'Найдены две проверки',error:null,token_usage:{input_tokens:100,output_tokens:23,cached_tokens:10,total_tokens:123,requests:2,partial:true}},
      {id:'companion:subagent:failed',task:'Проверить провайдера',status:'failed',result:null,error:'Provider rejected the request'},
      {id:'companion:subagent:interrupted',task:'Проверить миграцию',status:'interrupted',result:null,error:'Execution outcome unknown'},
    ];
    const snapshot={type:'snapshot',session_id:id,run_id:'parent',revision:1,busy:true,cancel_requested:false,phase:'NeedModel',blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],subagents:agents,messages:[{id:'steps',role:'assistant',parts:[
        {type:'dynamic-tool',toolCallId:'spawn',toolName:'spawn_agent',state:'output-available',input:{task:'Проверить авторизацию'},output:agents[0]},
      ]}]};
    await page.route('**/events',route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',route=>route.fulfill({json:snapshot}));
    let attempts=0,finishStop;
    await page.route('**/subagents/*/stop',async route=>{
      assert.equal(decodeURIComponent(new URL(route.request().url()).pathname),`/kodrik/api/chat/sessions/${id}/subagents/${agents[0].id}/stop`);
      if(++attempts===1) {await route.fulfill({status:503,json:{error:'unavailable'}});return;}
      await new Promise(resolve=>{finishStop=resolve});
      agents[0]={...agents[0],status:'stopped'};snapshot.revision++;
      await route.fulfill({json:agents[0]});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const panel=page.getByRole('region',{name:'Дочерние задачи',exact:true});
    await expect(panel).toBeVisible();
    const summary=panel.getByRole('button',{name:/^Дочерние задачи/});
    await summary.click();
    await expect(summary).toHaveAttribute('aria-expanded','false');
    await expect(summary).toContainText('В работе: 1');
    await expect(summary).toContainText('Готово: 1');
    await expect(summary).toContainText('Требуют внимания: 2');
    await summary.click();
    const active=panel.getByTestId('subagent-companion:subagent:active');
    await expect(active.getByText('В работе',{exact:true})).toBeVisible();
    await expect(active.getByText('Модель: openai:gpt-test-fast',{exact:true})).toBeHidden();
    await expect(active.getByText('Профиль: Ревьюер',{exact:true})).toBeHidden();
    await expect(active.getByTestId('child-token-usage')).toBeHidden();
    await expect(panel.getByTestId('subagent-companion:subagent:done').getByTestId('child-token-usage')).toBeHidden();
    await expect(panel.getByTestId('subagent-companion:subagent:failed').getByTestId('child-token-usage')).toHaveCount(0);
    await expect(panel.getByTestId('subagent-companion:subagent:failed').getByText(/^Модель:/)).toHaveCount(0);
    await expect(panel.getByText('Готово',{exact:true})).toBeVisible();
    await expect(panel.getByText('Ошибка',{exact:true})).toBeVisible();
    await expect(panel.getByText('Прервано',{exact:true})).toBeVisible();
    const activeDetails=active.getByRole('button',{name:'Подробности задачи «Проверить авторизацию»',exact:true});
    const stop=active.getByRole('button',{name:'Остановить задачу «Проверить авторизацию»',exact:true});
    for(const viewport of [{width:1280,height:900},{width:390,height:844}]) {
      await page.setViewportSize(viewport);
      await expect.poll(()=>activeDetails.evaluate(button=>{
        const [header,action]=[button,button.nextElementSibling].map(el=>el.getBoundingClientRect());
        return {centered:Math.abs(header.top+header.height/2-action.top-action.height/2)<1,separate:action.left>=header.right-1};
      }),{message:`Stop is centered and separate from the task summary at ${viewport.width}px`}).toEqual({centered:true,separate:true});
      await page.locator('html').evaluate(el=>el.classList.toggle('dark',innerWidth<640));
      await stop.hover();
      await page.screenshot({path:`/tmp/kodrik-subagents-active-${viewport.width}.png`,fullPage:true,animations:'disabled'});
    }
    await activeDetails.press('Enter');
    await expect(active.locator('p').filter({hasText:'Проверить авторизацию'})).toBeVisible();
    await expect(active.getByText('Модель: openai:gpt-test-fast',{exact:true})).toBeVisible();
    await expect(active.getByText('Профиль: Ревьюер',{exact:true})).toBeVisible();
    await expect(active.getByTestId('child-token-usage')).toHaveText('Токены: — · Ответы модели: 1');
    const header=await activeDetails.boundingBox(), action=await stop.boundingBox();
    assert.ok(Math.abs(header.y+header.height/2-action.y-action.height/2)<1,'expanded details must not move Stop out of the header');
    await activeDetails.press('Enter');
    await page.locator('html').evaluate(el=>el.classList.remove('dark'));
    await page.setViewportSize({width:390,height:844});
    await page.screenshot({path:'/tmp/kodrik-subagents-active-mobile.png',fullPage:true,animations:'disabled'});
    await page.setViewportSize({width:1280,height:900});
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await composer.fill('Черновик остаётся на месте');
    await stop.click();
    await expect(active.getByRole('alert')).toContainText('503');
    await expect(stop).toBeEnabled();
    await stop.click();
    await expect(stop).toBeDisabled();
    await expect(active.getByText('Останавливаю…',{exact:true})).toBeVisible();
    finishStop();
    await expect(active.getByText('Остановлено',{exact:true})).toBeVisible();
    await expect(panel.getByRole('status')).toContainText('остановлено 1');
    await expect(stop).toHaveCount(0);
    await expect(active.getByRole('alert')).toHaveCount(0);
    await expect(composer).toHaveText('Черновик остаётся на месте');
    await page.setViewportSize({width:390,height:844});
    const done=panel.getByTestId('subagent-companion:subagent:done');
    const doneDetails=done.getByRole('button',{name:'Подробности задачи «Проверить тесты»',exact:true});
    await expect(doneDetails).toHaveAttribute('aria-expanded','false');
    await doneDetails.press('Enter');
    await expect(done.getByText(/^Профиль:/)).toHaveCount(0);
    await expect(done.getByTestId('child-token-usage')).toHaveText('Токены: ≥123 · Ответы модели: 2');
    await expect(done.getByText('Найдены две проверки',{exact:true})).toBeVisible();
    await expect(done.getByText(/Сверить граничные случаи/)).toBeVisible();
    await panel.getByTestId('subagent-companion:subagent:failed').getByRole('button',{name:'Подробности задачи «Проверить провайдера»',exact:true}).click();
    await expect(panel.getByText('Provider rejected the request',{exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Вызовы инструментов (1)',exact:true}).click();
    await expect(page.getByRole('button',{name:'Запуск дочерней задачи · Проверить авторизацию Завершено',exact:true})).toBeVisible();
    for(const viewport of [{width:1280,height:900},{width:390,height:844}]) {
      await page.setViewportSize(viewport);
      await expect(composer).toBeInViewport();
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await page.screenshot({path:`/tmp/kodrik-subagents-${viewport.width}.png`,fullPage:true,animations:'disabled'});
    }
    await page.evaluate(()=>localStorage.setItem('kodrik.language','en'));
    await page.reload();
    await page.getByRole('region',{name:'Child tasks',exact:true}).getByRole('button',{name:/Child tasks/}).first().click();
    await expect(page.getByRole('region',{name:'Child tasks',exact:true}).getByText('Interrupted',{exact:true})).toBeVisible();
    agents[0]={...agents[0],status:'running',cancel_requested:true};snapshot.revision++;
    await page.reload();
    await expect(page.getByRole('region',{name:'Child tasks',exact:true}).getByText('Stopping…',{exact:true})).toBeVisible();
    await expect(page.getByRole('button',{name:'Stop task “Проверить авторизацию”',exact:true})).toBeDisabled();
    agents[0]={...agents[0],cancel_requested:false};snapshot.revision++;
    await page.unroute('**/subagents/*/stop');
    await page.route('**/subagents/*/stop',route=>route.fulfill({status:401,json:{error:'expired'}}));
    await page.reload();
    await page.getByRole('button',{name:'Stop task “Проверить авторизацию”',exact:true}).click();
    await expect(page.getByRole('link',{name:'Sign in',exact:true})).toBeVisible();
    await expect(page.getByRole('textbox',{name:'Message',exact:true})).not.toBeEditable();
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('a terminal stop response does not leave a restarted child stuck in stopping',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const child={id:'companion:subagent:restart',task:'Проверить авторизацию',status:'running',result:null,error:null,cancel_requested:false};
    const snapshot={type:'snapshot',session_id:id,run_id:'parent',revision:1,busy:true,cancel_requested:false,phase:'NeedModel',blocked_reason:null,
      live:{current:null,interrupted:null},plan:null,queued:[],subagents:[child],messages:[]};
    await page.route('**/events',route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route('**/run',route=>route.fulfill({json:snapshot}));
    await page.route('**/subagents/*/stop',route=>{snapshot.revision++;return route.fulfill({json:{...child,status:'stopped'}})});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const panel=page.getByRole('region',{name:'Дочерние задачи',exact:true});
    const stop=panel.getByRole('button',{name:'Остановить задачу «Проверить авторизацию»',exact:true});
    await stop.click();
    await expect(stop).toBeEnabled();
    await expect(panel.getByText('В работе',{exact:true})).toBeVisible();
    await expect(panel.getByText('Останавливаю…',{exact:true})).toHaveCount(0);
  } finally {await browser.close();}
});

test('child task controls work with live delegation and snapshots',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await input.fill('subagents');await input.press('Enter');
    const panel=page.getByRole('region',{name:'Дочерние задачи',exact:true});
    await expect(panel).toBeVisible();
    await expect(panel.getByText('В работе',{exact:true})).toHaveCount(1);
    await expect(panel.getByText('Готово',{exact:true})).toBeVisible();
    await panel.getByRole('button',{name:'Подробности задачи «Проверить тесты»',exact:true}).click();
    const transcript=page.getByRole('complementary',{name:'Диалог с сабагентом'});
    await expect(transcript.getByText('Проверка тестов завершена',{exact:true})).toBeVisible();
    await transcript.getByRole('button',{name:'Закрыть диалог с сабагентом'}).click();
    for(const viewport of [{width:1280,height:900},{width:390,height:844}]) {
      await page.setViewportSize(viewport);
      await expect(input).toBeInViewport();
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
      await page.screenshot({path:`/tmp/kodrik-subagents-live-${viewport.width}.png`,fullPage:true,animations:'disabled'});
    }
    await input.fill('Уточнение остаётся в черновике');
    await panel.getByRole('button',{name:'Остановить задачу «Проверить авторизацию»',exact:true}).click();
    await expect(panel.getByText('Остановлено',{exact:true})).toBeVisible();
    await expect(page.locator('.message').getByText('Дочерняя задача остановлена',{exact:true})).toBeVisible();
    await expect(input).toHaveText('Уточнение остаётся в черновике');
  } finally {await browser.close();}
});

test('chat UX returns to latest message without forcing readers down on updates',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'ui'});
  await expect.poll(async()=>(await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser);await page.setViewportSize({width:390,height:844});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await page.getByRole('heading',{name:'Дневник питания',exact:true}).waitFor();
    const transcript=page.getByTestId('chat-transcript');
    await expect.poll(()=>transcript.evaluate(el=>el.scrollTop)).toBeGreaterThan(100);
    await transcript.evaluate(el=>{el.scrollTop=0;el.dispatchEvent(new Event('scroll'));});
    await expect(page.getByRole('button',{name:'К последнему сообщению',exact:true})).toBeVisible();
    const overlay=page.getByRole('button',{name:'К последнему сообщению',exact:true}).locator('..');
    await expect(overlay).toHaveCSS('position','absolute');
    await expect(overlay).toHaveCSS('background-color','rgba(0, 0, 0, 0)');
    await page.screenshot({path:'/tmp/kodrik-chat-scroll-overlay-mobile.png',fullPage:true});
    await request('send',{id,text:'hello'});
    await expect(page.locator('.message').getByText('hello',{exact:true})).toHaveCount(1);
    assert.equal(await transcript.evaluate(el=>el.scrollTop),0);
    await page.getByRole('button',{name:'К последнему сообщению',exact:true}).click();
    await expect(page.getByRole('button',{name:'К последнему сообщению',exact:true})).toHaveCount(0);
    await expect.poll(()=>transcript.evaluate(el=>el.scrollHeight-el.clientHeight-el.scrollTop)).toBeLessThan(100);
    // Late image/tool layout changes can arrive without another snapshot.
    await transcript.evaluate(el=>{
      const output=document.createElement('div');output.dataset.testLayout='true';output.style.height='700px';output.textContent='Поздний результат инструмента';
      el.querySelector('.message:last-of-type').append(output);
    });
    await expect.poll(()=>transcript.evaluate(el=>el.scrollHeight-el.clientHeight-el.scrollTop)).toBeLessThan(5);
    await page.setViewportSize({width:390,height:680});
    await expect.poll(()=>transcript.evaluate(el=>el.scrollHeight-el.clientHeight-el.scrollTop)).toBeLessThan(5);
    await transcript.evaluate(el=>{el.scrollTop=0;el.dispatchEvent(new Event('scroll'));});
    await expect(page.getByRole('button',{name:'К последнему сообщению',exact:true})).toBeVisible();
    await transcript.evaluate(el=>{el.querySelector('[data-test-layout]').style.height='1000px';});
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    await expect.poll(()=>transcript.evaluate(el=>el.scrollTop)).toBe(0);
    await page.getByRole('button',{name:'К последнему сообщению',exact:true}).click();
    await expect.poll(()=>transcript.evaluate(el=>el.scrollHeight-el.clientHeight-el.scrollTop)).toBeLessThan(5);
    await transcript.evaluate(el=>el.querySelector('[data-test-layout]').remove());
    await expect.poll(()=>transcript.evaluate(el=>el.scrollHeight-el.clientHeight-el.scrollTop)).toBeLessThan(5);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-chat-ux-mobile.png',fullPage:true});
    await page.setViewportSize({width:1440,height:1000});
    await page.screenshot({path:'/tmp/kodrik-chat-ux-desktop.png',fullPage:true});
  }finally{await browser.close();}
});

for(const returnBeforeReply of [false,true]) test(`chat UX clears submitted attachments when returning ${returnBeforeReply?'before':'after'} the admission reply`,{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});let release;
  try{
    const page=await signedPage(browser),gate=new Promise(resolve=>{release=resolve});
    let admitted;const accepted=new Promise(resolve=>{admitted=resolve});
    const types=[];
    await page.route('**/api/chat/send',async route=>{
      types.push(route.request().headers()['content-type']);
      const response=await route.fetch();
      if(types.length===1) {admitted();await gate;}
      await route.fulfill({response});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await input.fill('attachment first');
    await input.evaluate(el=>{const data=new DataTransfer();data.items.add(new File(['one upload'],'once.txt',{type:'text/plain'}));el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));});
    await page.getByRole('button',{name:'Отправить',exact:true}).click();await accepted;
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await expect(page.getByRole('heading',{name:'С чего начнём?',exact:true})).toBeVisible();
    if(!returnBeforeReply) {
      release();
      await expect.poll(()=>page.evaluate(id=>sessionStorage.getItem(`kodrik.pending.${id}`),id)).toBe(null);
    }
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${id}"]`).click();
    await expect(page).toHaveURL(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByRole('button',{name:/once\.txt/})).toHaveCount(0);
    if(!returnBeforeReply) await page.reload();
    await expect(page.getByText('Повторно выберите вложения: once.txt',{exact:false})).toHaveCount(0);
    await input.fill('next without attachment');await input.press('Enter');
    await expect(page.locator('.message').getByText('next without attachment',{exact:true})).toHaveCount(1);
    release();
    assert.equal(types.length,2);assert.ok(types[0].startsWith('multipart/form-data'));assert.equal(types[1],'application/json');
  }finally{release?.();await browser.close();}
});

test('chat UX sends a different saved draft after reconciling a completed pending request',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json(),requestId=crypto.randomUUID();
  await request('send',{id,text:'original accepted',request_id:requestId});
  await expect.poll(async()=>(await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser),sent=[];
    page.on('request',request=>{if(request.url().endsWith('/api/chat/send')) sent.push(request.postDataJSON());});
    await page.addInitScript(({id,requestId})=>{
      sessionStorage.setItem(`kodrik.pending.${id}`,JSON.stringify({id:requestId,text:'original accepted',files:[]}));
      sessionStorage.setItem(`kodrik.draft.${id}`,JSON.stringify({text:'Different next question',files:[]}));
    },{id,requestId});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toHaveText('Different next question');
    await expect(input).toBeEditable();
    await input.press('Enter');
    await expect(page.locator('.message').getByText('Different next question',{exact:true})).toHaveCount(1);
    assert.equal(sent.length,1);assert.notEqual(sent[0].request_id,requestId);
  }finally{await browser.close();}
});

test('chat UX does not resend an accepted attachment with a different draft after a lost reply',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try{
    const page=await signedPage(browser),types=[];
    await page.route('**/api/chat/send',async route=>{
      types.push(route.request().headers()['content-type']);
      if(types.length===1) {await route.fetch();await route.abort('failed');}
      else await route.continue();
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await input.fill('accepted attachment');
    await input.evaluate(el=>{const data=new DataTransfer();data.items.add(new File(['only once'],'accepted.txt',{type:'text/plain'}));el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));});
    await input.press('Enter');
    await expect(input).toHaveText('accepted attachment');
    await expect(input).toBeEditable();
    await input.fill('different draft without the old file');await input.press('Enter');
    await expect(page.locator('.message').getByText('different draft without the old file',{exact:true})).toHaveCount(1);
    assert.equal(types.length,2);assert.equal(types[1],'application/json');
    await expect(page.locator('.message').getByRole('link',{name:'accepted.txt',exact:true})).toHaveCount(1);
  }finally{await browser.close();}
});

test('chat UX retains bytes for an unaccepted attachment after switching conversations',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'Сохранённый диалог'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});let release;
  try{
    const page=await signedPage(browser),gate=new Promise(resolve=>{release=resolve});
    let intercepted;const started=new Promise(resolve=>{intercepted=resolve});let sends=0;
    await page.route('**/api/chat/send',async route=>{
      if(++sends===1) {intercepted();await gate;await route.abort('failed');}
      else await route.continue();
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await input.fill('retry retained bytes');
    await input.evaluate(el=>{const data=new DataTransfer();data.items.add(new File(['retained bytes'],'retained.txt',{type:'text/plain'}));el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));});
    await input.press('Enter');await started;
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await expect(page.getByRole('heading',{name:'С чего начнём?',exact:true})).toBeVisible();
    release();
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${id}"]`).click();
    await expect(input).toHaveText('retry retained bytes');
    await expect(input).toBeEditable();await input.press('Enter');
    await expect(page.locator('.message').getByRole('link',{name:'retained.txt',exact:true})).toHaveCount(1);
    assert.equal(sends,2);
  }finally{release?.();await browser.close();}
});

test('chat UX keeps a newer same-text draft when an older send reply arrives late',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});let release;
  try{
    const page=await signedPage(browser),gate=new Promise(resolve=>{release=resolve});let sends=0;
    let admitted;const accepted=new Promise(resolve=>{admitted=resolve});
    await page.route('**/api/chat/send',async route=>{
      const response=await route.fetch();
      if(++sends===1) {admitted();await gate;}
      await route.fulfill({response});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await expect(input).toBeEditable();
    await input.fill('continue');await input.press('Enter');await accepted;
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await expect(page.getByRole('heading',{name:'С чего начнём?',exact:true})).toBeVisible();
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${id}"]`).click();
    await expect(page).toHaveURL(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(input).toBeEditable();
    await input.fill('different question');await input.press('Enter');
    await expect(page.locator('.message').getByText('different question',{exact:true})).toHaveCount(1);
    await expect(input).toBeEditable();
    await input.fill('continue');
    const finished=page.waitForResponse(r=>r.url().endsWith('/api/chat/send')&&r.request().postDataJSON().text==='continue');
    release();await finished;
    await expect(input).toHaveText('continue');
    assert.equal(await page.evaluate(id=>JSON.parse(sessionStorage.getItem(`kodrik.draft.${id}`)).text,id),'continue');
  }finally{release?.();await browser.close();}
});

test('Nuxt UI login preserves errors and return path on mobile and desktop', { timeout: 60000 }, async () => {
  const {id}=await (await request('sessions',{})).json();
  const target=new URL(`app/chat/${encodeURIComponent(id)}`,base);
  const url=new URL('auth/login',base);
  url.searchParams.set('return_to',target.pathname+target.search);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU',viewport:{width:390,height:844},colorScheme:'light'});
    const errors=[];
    const apiRequests=[];
    page.on('pageerror',error=>errors.push(error.message));
    page.on('request',request=>{if(new URL(request.url()).pathname.includes('/api/chat/')) apiRequests.push(request.url());});
    await page.goto(url.href);
    await page.getByRole('heading',{name:'Вход в Кодрик'}).waitFor();
    assert.equal(page.url(),url.href);
    const password=page.getByLabel('Пароль',{exact:true});
    await expect(password).toHaveAttribute('autocomplete','current-password');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-login-mobile.png',fullPage:true});
    assert.deepEqual(apiRequests,[]);
    await page.getByRole('button',{name:'Войти',exact:true}).click();
    await page.getByText('Введите пароль.',{exact:true}).waitFor();
    await password.fill('wrong-password');
    await page.getByRole('button',{name:'Войти',exact:true}).click();
    await page.getByRole('alert').getByText('Не удалось войти. Проверьте пароль.').waitFor();
    await expect(password).toHaveValue('');
    await expect(page.locator('input[name=return_to]')).toHaveValue(target.pathname+target.search);
    await page.emulateMedia({colorScheme:'dark'});
    await page.setViewportSize({width:1280,height:900});
    await page.getByRole('heading',{name:'Вход в Кодрик'}).waitFor();
    await expect.poll(()=>page.evaluate(()=>getComputedStyle(document.documentElement).getPropertyValue('--ui-primary').trim())).toBe('#89b4fa');
    await page.screenshot({path:'/tmp/kodrik-login-desktop.png',fullPage:true});
    await password.fill('preview-password');
    await password.press('Enter');
    await page.waitForURL(target.href);
    await page.getByRole('heading',{name:'Есть мысль?'}).waitFor();
    // Keep API checks on a recent session as later logins evict the oldest ones.
    const session=(await page.context().cookies()).find(cookie=>cookie.name==='kodrik_web_session');
    assert.ok(session);cookie=`${session.name}=${session.value}`;
    assert.deepEqual(errors,[]);
  } finally { await browser.close(); }
});

test('browser login, text, tools, stop, history and mobile layout', { timeout: 60000 }, async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({locale:'ru-RU', viewport: { width: 1280, height: 900 } });
    const errors = [];
    page.on('pageerror', error => errors.push(error.message));
    await page.goto(new URL('app/chat', base).href);
    const loginResponse=page.waitForResponse(response=>response.request().method()==='POST' && new URL(response.url()).pathname.endsWith('/auth/login'));
    await page.locator('input[type=password]').fill('preview-password');
    await page.locator('button[type=submit]').click();
    assert.equal((await loginResponse).status(),303);
    await newConversation(page);
    const input = page.getByRole('textbox', { name: 'Сообщение' });
    await input.fill('tools');
    await page.getByRole('button', { name: 'Отправить' }).click();
    await page.getByText('Привет!', { exact: true }).waitFor();
    const toolsId=decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1));
    await page.getByRole('button',{name:'Вызовы инструментов (1)',exact:true}).click();
    await page.getByRole('button',{name:/^update_plan · /}).click();
    await page.locator('pre').getByText('Проверить чат', { exact: false }).waitFor();
    await input.fill('wait');
    await page.getByRole('button', { name: 'Отправить' }).click();
    await page.getByText('Жду остановки', { exact: true }).waitFor();
    await page.getByRole('button', { name: 'Остановить', exact: false }).click();
    await page.getByRole('button', { name: 'Отправить' }).waitFor();
    await page.getByRole('button', { name: 'Новый диалог', exact: true }).first().click();
    await page.getByRole('heading', { name: 'С чего начнём?' }).waitFor();
    await input.fill('retry');
    await page.getByRole('button', { name: 'Отправить' }).click();
    await page.getByText('Привет!', { exact: true }).waitFor();
    const retryId=decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1));
    assert.equal(await page.getByText('Неверная попытка', { exact: true }).count(), 0);
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${toolsId}"]`).click();
    await page.getByText('wait', { exact: true }).waitFor();
    await expect(page.getByText('Привет!', { exact: true })).toHaveCount(1);
    await page.screenshot({ path: '/tmp/kodrik-chat-desktop.png', fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByRole('button', { name: 'Показать диалоги' }).click();
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${retryId}"]`).click();
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await page.getByText('Привет!', { exact: true }).waitFor();
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    await page.screenshot({ path: '/tmp/kodrik-chat-mobile.png', fullPage: true });
    assert.deepEqual(errors, []);
  } finally { await browser.close(); }
});

test('composer waits for authoritative snapshot after admission', { timeout: 30000 }, async () => {
  const browser = await chromium.launch({ headless: true });
  let release;
  try {
    const page = await browser.newPage({locale:'ru-RU'});
    await page.context().addCookies([{ name: cookie.split('=')[0], value: cookie.split('=')[1], url: base }]);
    await page.goto(new URL('app/chat', base).href);
    await newConversation(page);
    await page.getByRole('heading', { name: 'С чего начнём?' }).waitFor();
    const held = new Promise(resolve => { release = resolve; });
    let observed;
    const historyRequested = new Promise(resolve => { observed = resolve; });
    await page.route('**/events', route => route.abort());
    await page.route('**/run', async route => {
      const response = await route.fetch();
      observed(); await held;
      await route.fulfill({ response });
    });
    const input = page.getByRole('textbox', { name: 'Сообщение' });
    await input.fill('first');
    await page.getByRole('button', { name: 'Отправить' }).click();
    await historyRequested;
    await page.getByRole('button', { name: 'Отправить' }).waitFor();
    await expect(input).not.toBeEditable();
    await expect(page.getByRole('button', { name: 'Отправить' })).toBeDisabled();
    await input.evaluate(el=>el.blur());
    await page.keyboard.press('x');
    await expect(input).not.toBeFocused();
    await expect(input).toHaveText('');
    release();
    await page.unrouteAll({ behavior: 'wait' });
    await input.fill('second');
    await page.getByRole('button', { name: 'Отправить' }).click();
    await page.getByText('second', { exact: true }).waitFor();
  } finally { release?.(); await browser.close(); }
});

test('composer keeps focus after Enter and button submission without stealing it back', { timeout: 30000 }, async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    const page = await browser.newPage({locale:'ru-RU'});
    await page.context().addCookies([{ name: cookie.split('=')[0], value: cookie.split('=')[1], url: base }]);
    await page.goto(new URL('app/chat', base).href);
    await newConversation(page);
    await page.getByRole('heading', { name: 'С чего начнём?' }).waitFor();
    const input = page.getByRole('textbox', { name: 'Сообщение' });
    await expect(input).toBeFocused();
    await input.fill('hello');
    await input.press('Enter');
    await page.getByText('Привет!', { exact: true }).waitFor();
    const firstId=decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1));
    await expect(input).toBeFocused();
    await input.fill('wait');
    await page.getByRole('button', { name: 'Отправить' }).click();
    await page.getByText('Жду остановки', { exact: true }).waitFor();
    await expect(input).toBeFocused();
    await expect(input).toBeEditable();
    await input.press('Tab');
    await page.getByRole('button', { name: 'Остановить', exact: false }).click();
    await page.getByRole('button', { name: 'Отправить' }).waitFor();
    await expect(input).toBeEditable();
    await expect(input).not.toBeFocused();
    await page.getByRole('button',{name:'Новый диалог',exact:true}).first().click();
    await expect(input).toBeFocused();
    const secondUrl=page.url();
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${firstId}"]`).click();
    await expect(input).toBeFocused();
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${firstId}"]`).click();
    await expect(input).toBeFocused();
    const mobile=await browser.newPage({locale:'ru-RU',viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await mobile.context().addCookies([{name:cookie.split('=')[0],value:cookie.split('=')[1],url:base}]);
    await mobile.goto(secondUrl);
    await mobile.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await mobile.getByRole('dialog').locator(`[data-conversation-id="${firstId}"]`).click();
    await expect(mobile.getByRole('dialog')).toHaveCount(0);
    await expect(mobile.getByRole('textbox',{name:'Сообщение',exact:true})).toBeFocused();
    const toggle=mobile.getByRole('button',{name:'Показать диалоги',exact:true});
    await toggle.click();await expect(mobile.getByRole('dialog')).toBeVisible();
    await mobile.keyboard.press('Escape');await expect(mobile.getByRole('dialog')).toHaveCount(0);
    await expect(mobile.getByRole('textbox',{name:'Сообщение',exact:true})).not.toBeFocused();
    await toggle.click();
    await mobile.getByRole('dialog').locator(`[data-conversation-id="${firstId}"]`).click();
    await expect(mobile.getByRole('dialog')).toHaveCount(0);
    await expect(mobile.getByRole('textbox',{name:'Сообщение',exact:true})).toBeFocused();
  } finally { await browser.close(); }
});

test('lost send response reconciles a legacy multiline draft after Markdown normalization', { timeout: 60000 }, async () => {
  const browser = await chromium.launch({ headless: true });
  try {
    const page=await browser.newPage({locale:'ru-RU'});
    const [name,...value]=cookie.split('=');
    await page.context().addCookies([{name,value:value.join('='),url:base}]);
    const {id}=await(await request('sessions',{})).json();
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const text='lost response\nlegacy draft';
    await page.evaluate(({id,text})=>sessionStorage.setItem(`kodrik.draft.${id}`,JSON.stringify({text,files:[]})),{id,text});
    await page.reload();
    await page.getByRole('heading',{name:'Есть мысль?'}).waitFor();
    const composer=page.getByRole('textbox',{name:'Сообщение',exact:true});
    const bodies=[];let statusChecks=0;
    page.on('request',r=>{if(r.url().includes('/requests/'))statusChecks++;});
    await page.route('**/api/chat/send',async route=>{
      bodies.push(route.request().postDataJSON());
      await route.fetch();
      await route.abort('failed');
    });
    await expect(composer).toHaveText(text,{useInnerText:true});
    await composer.press('Enter');
    await expect(composer).toHaveText(text,{useInnerText:true});
    await expect(page.getByRole('alert')).toHaveClass(/text-error/);
    await expect(page.getByRole('button',{name:'Обновить историю',exact:true})).toBeVisible();
    assert.ok(bodies[0].request_id,'UUID must exist before the first HTTP send');
    await expect(composer).toBeEditable();await composer.press('Enter');
    await expect.poll(()=>statusChecks).toBeGreaterThan(0);
    await expect(composer).toHaveText('');
    assert.equal(bodies.length,1,'accepted request must not be submitted again under another UUID');
  } finally {await browser.close();}
});

test('blocked accepted request allows a new input to resume the queue', { timeout: 60000 }, async () => {
  const browser=await chromium.launch({headless:true});
  try {
    const {id}=await (await request('sessions',{})).json();
    await (await request('send',{id,text:'blocked queue test'})).text();
    const page=await browser.newPage({locale:'ru-RU'});const [name,...value]=cookie.split('=');
    await page.context().addCookies([{name,value:value.join('='),url:base}]);
    await page.addInitScript(({id})=>sessionStorage.setItem(`kodrik.pending.${id}`,JSON.stringify({id:'11111111-1111-4111-8111-111111111111',text:'old input'})),{id});
    await page.route('**/requests/*',r=>r.fulfill({json:{status:'Queued',blocked_reason:'Stopped by user'}}));
    let submissions=0;page.on('request',r=>{if(r.url().endsWith('/api/chat/send'))submissions++;});
    await page.goto(new URL('app/chat',base).href);
    await page.getByRole('navigation',{name:'История диалогов'}).locator(`[data-conversation-id="${id}"]`).click();
    const input=page.getByRole('textbox',{name:'Сообщение'});
    await expect(page).toHaveURL(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await input.fill('continue please');await input.press('Enter');
    await expect.poll(()=>submissions).toBe(1);
    await expect(page.getByText('Привет!',{exact:true})).toHaveCount(2);
  } finally {await browser.close();}
});


test('refresh and two observers preserve execution; Stop is shared', {timeout:30000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const context=await browser.newContext({locale:'ru-RU'});
    await context.addCookies([{name:cookie.split('=')[0],value:cookie.split('=')[1],url:base}]);
    const page=await context.newPage();await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    const input=page.getByRole('textbox',{name:'Сообщение'});
    await input.fill('wait');await input.press('Enter');
    await page.getByText('Жду остановки',{exact:true}).waitFor();
    const url=page.url();await page.reload();
    await page.getByText('Жду остановки',{exact:true}).waitFor();
    const second=await context.newPage();await second.goto(url);
    await second.getByText('Жду остановки',{exact:true}).waitFor();
    await expect(second.getByRole('button',{name:'Остановить',exact:false})).toBeEnabled();
    await second.getByRole('button',{name:'Остановить',exact:false}).click();
    await second.getByRole('button',{name:'Отправить'}).waitFor();
    await page.getByRole('button',{name:'Отправить'}).waitFor();
    await page.close();
    await expect(second.locator('.message').getByText('wait',{exact:true})).toHaveCount(1);
  }finally{await browser.close();}
});


async function signedPage(browser,options={}) {
  const page=await browser.newPage({locale:'ru-RU',...options});
  await page.context().addCookies([{name:cookie.split('=')[0],value:cookie.split('=')[1],url:base}]);
  return page;
}

test('queued webhook payloads render as code while owner followups keep Markdown', {timeout:30000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),id=crypto.randomUUID();
    const raw='# Incident\n<script>window.eventInjection=true</script>\n```json\n{"id":9007199254740993}';
    const snapshot={type:'snapshot',session_id:id,run_id:null,revision:1,busy:true,cancel_requested:false,phase:null,blocked_reason:null,
      messages:[],live:{current:null,interrupted:null},plan:null,queued:[{id:'event',text:raw},{id:'second-event',text:'# Second webhook event',webhook:true},{id:'owner',text:'**Уточнение**',webhook:false}]};
    await page.route(`**/api/chat/sessions/${id}`,route=>route.fulfill({json:{id,title:'Ожидающее событие',busy:true,updated_at:null,webhook:{id:'hook',name:'Incident hook'}}}));
    await page.route(`**/api/chat/sessions/${id}/run`,route=>route.fulfill({json:snapshot}));
    await page.route(`**/api/chat/sessions/${id}/events`,route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const messages=page.locator('.message[data-role="user"]');
    await expect(messages.first().locator('pre code')).toHaveText(raw);
    await expect(messages.nth(1).locator('pre code')).toHaveText('# Second webhook event');
    await expect(messages.last().locator('strong')).toHaveText('Уточнение');
    assert.equal(await messages.first().locator('h1,script').count(),0);
    assert.equal(await page.evaluate(()=>window.eventInjection),undefined);
  } finally {await browser.close();}
});

test('webhook events live beside webhook settings and preserve processing history on desktop and mobile', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  let hook;
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    const normal=await(await request('sessions',{})).json();
    await request('send',{id:normal.id,text:'Обычный диалог'});
    await expect.poll(async()=> (await(await request(`sessions/${normal.id}/run`)).json()).busy).toBe(false);
    const response=await page.request.post(new URL('api/webhooks',base).href,{headers:{Origin:new URL(base).origin},data:{name:'События KOD-2',instruction:'Обработай событие.'}});
    assert.equal(response.status(),201);hook=await response.json();
    const raw='{"event":"KOD-2-event","details":{"message":"# Literal <script>window.eventInjection=true</script>"}}';
    const delivered=await fetch(hook.url,{method:'POST',headers:{Authorization:`Bearer ${hook.token}`},body:raw});
    assert.equal(delivered.status,202);
    const {conversation_id:id}=await delivered.json();
    await expect.poll(async()=>(await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
    await page.goto(new URL('app/chat',base).href);
    const dialogs=page.getByRole('navigation',{name:'История диалогов'});
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toBeEditable();
    await expect(dialogs.locator(`[data-conversation-id="${id}"]`)).toHaveCount(0);
    await expect(dialogs.locator(`[data-conversation-id="${normal.id}"]`)).toBeVisible();
    await expect(page.getByRole('tab',{name:'События',exact:true})).toHaveCount(0);
    const selectionStyle=row=>row.evaluate(async el=>{
      await Promise.allSettled(el.getAnimations().map(animation=>animation.finished));
      const {backgroundColor,boxShadow,fontWeight}=getComputedStyle(el);
      return {backgroundColor,boxShadow,fontWeight};
    });
    const dialogRow=dialogs.locator(`[data-conversation-id="${normal.id}"]`);
    const inactiveStyle=await selectionStyle(dialogRow);
    await dialogRow.click();
    await expect(dialogRow).toHaveAttribute('aria-current','page');
    await page.mouse.move(0,0);
    const selectedStyle=await selectionStyle(dialogRow);
    assert.notDeepEqual(selectedStyle,inactiveStyle);
    assert.equal(selectedStyle.boxShadow,'none');
    await page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    const hooks=page.getByRole('tab',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/});
    const events=page.getByRole('tab',{name:'События',exact:true});
    await expect(hooks).toHaveAttribute('aria-selected','true');
    await hooks.focus();
    await page.keyboard.press('ArrowRight');
    await expect(events).toHaveAttribute('aria-selected','true');
    await expect(page.getByRole('heading',{name:'Выберите событие',exact:true})).toBeVisible();
    const navigation=page.getByRole('navigation',{name:'История событий'});
    await expect(navigation.locator(`[data-conversation-id="${normal.id}"]`)).toHaveCount(0);
    await expect(navigation.getByText('События KOD-2',{exact:true})).toBeVisible();
    await expect(page.getByRole('button',{name:'Новый диалог',exact:true})).toHaveCount(0);
    const eventRow=navigation.locator(`[data-conversation-id="${id}"]`);
    await eventRow.click();
    await expect(eventRow).toHaveAttribute('aria-current','page');
    await page.mouse.move(0,0);
    await expect.poll(()=>selectionStyle(eventRow)).toEqual(selectedStyle);
    await expect(page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/})).toHaveAttribute('aria-current','page');
    await expect(page.getByText('Вебхук: События KOD-2',{exact:true})).toBeVisible();
    const event=page.locator('.message[data-role="user"]').first();
    await expect(event.locator('pre code')).toHaveText(JSON.stringify(JSON.parse(raw),null,2));
    assert.equal(await event.locator('h1,script').count(),0);
    assert.equal(await page.evaluate(()=>window.eventInjection),undefined);
    await page.screenshot({path:'/tmp/kodrik-webhook-conversation-desktop.png',fullPage:true});
    const input=page.getByRole('textbox',{name:'Сообщение',exact:true});
    await pasteText(input,'**Уточнение**');await input.press('Enter');
    await expect(page.locator('.message[data-role="user"]').last().locator('strong')).toHaveText('Уточнение');
    await hooks.click();
    await expect(page.getByRole('navigation',{name:'Список вебхуков'}).getByRole('button',{name:'События KOD-2',exact:true})).toBeVisible();
    await events.click();
    await expect(event.locator('pre code')).toHaveText(JSON.stringify(JSON.parse(raw),null,2));
    await page.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await expect(dialogs.locator(`[data-conversation-id="${id}"]`)).toHaveCount(0);
    await expect(dialogs.locator(`[data-conversation-id="${normal.id}"]`)).toBeVisible();
    await page.goto(new URL('app/webhooks?view=events',base).href);
    await expect(events).toHaveAttribute('aria-selected','true');
    await expect(navigation.locator(`[data-conversation-id="${id}"]`)).toBeVisible();
    await page.reload();
    await expect(events).toHaveAttribute('aria-selected','true');
    await navigation.locator(`[data-conversation-id="${id}"]`).click();
    await expect(page).toHaveURL(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    assert.equal((await fetch(hook.url,{method:'DELETE',headers:{Cookie:cookie,Origin:new URL(base).origin}})).status,204);
    hook=undefined;
    await page.reload();
    await expect(page.getByText('Вебхук: События KOD-2',{exact:true})).toBeVisible();
    await expect(page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/})).toHaveAttribute('aria-current','page');
    await expect(events).toHaveAttribute('aria-selected','true');
    await page.setViewportSize({width:390,height:844});
    await expect(page.getByText('Вебхук: События KOD-2',{exact:true})).toBeHidden();
    await expect(page.locator('.message').getByText('Привет!',{exact:true}).last()).toBeVisible();
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.screenshot({path:'/tmp/kodrik-webhook-conversation-mobile.png',fullPage:true});
    await page.getByRole('button',{name:'Показать вебхуки',exact:true}).click();
    const mobileEvent=page.getByRole('dialog').locator(`[data-conversation-id="${id}"]`);
    await expect(mobileEvent).toHaveAttribute('aria-current','page');
    await expect.poll(()=>selectionStyle(mobileEvent)).toEqual(selectedStyle);
    await page.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await expect(page.getByRole('dialog').locator(`[data-conversation-id="${id}"]`)).toHaveCount(0);
    await page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await expect(events).toHaveAttribute('aria-selected','true');
    await expect(page.getByRole('dialog').locator(`[data-conversation-id="${id}"]`)).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-history-tabs-mobile.png',fullPage:true});
  } finally {
    if(hook) await fetch(hook.url,{method:'DELETE',headers:{Cookie:cookie,Origin:new URL(base).origin}});
    await browser.close();
  }
});

test('owner manages webhooks, rotates one-time tokens and opens arbitrary event conversations', {timeout:60000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    await page.goto(new URL('app/chat',base).href);
    await page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await page.getByRole('button',{name:'Создать вебхук',exact:true}).click();
    await page.getByLabel('Название вебхука',{exact:true}).fill('Ошибки checkout');
    await page.getByLabel('Инструкция агенту',{exact:true}).fill('Найди причину ошибки и открой PR после проверки тестов.');
    await expect(page.getByRole('combobox',{name:'Проверка инструментов вебхука',exact:true})).toContainText('Проверка ИИ');
    await page.getByRole('combobox',{name:'Проверка инструментов вебхука',exact:true}).click();
    await page.getByRole('option',{name:'Разрешать всё',exact:true}).click();
    await page.getByRole('button',{name:'Сохранить вебхук',exact:true}).click();
    const url=await page.getByLabel('URL вебхука',{exact:true}).inputValue();
    const token=await page.getByLabel('Bearer-токен',{exact:true}).inputValue();
    await expect(page.getByRole('combobox',{name:'Проверка инструментов вебхука',exact:true})).toContainText('Разрешать всё');
    assert.ok(token.length>=32);
    assert.equal((await fetch(url,{method:'POST',body:'unauthorized'})).status,401);
    const event=await fetch(url,{method:'POST',headers:{Authorization:`Bearer ${token}`,'Idempotency-Key':'browser-event'},body:'checkout error\nraw stack trace'});
    assert.equal(event.status,202);const accepted=await event.json();
    await page.getByRole('button',{name:'Открыть обработку',exact:true}).first().click();
    await expect(page).toHaveURL(new URL(`app/chat/${encodeURIComponent(accepted.conversation_id)}`,base).href);
    await expect(page.locator('.message[data-role="user"]').first()).toContainText('checkout error');
    await page.getByRole('button',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await page.getByRole('tab',{name:/^Вебхуки(?: · Непрочитанных: \d+)?$/}).click();
    await expect(page.getByLabel('Bearer-токен',{exact:true})).toHaveCount(0);
    await page.getByLabel('Название вебхука',{exact:true}).fill('Ошибки оплаты');
    await page.getByLabel('Инструкция агенту',{exact:true}).fill('Проверь новую инструкцию.');
    await page.getByRole('combobox',{name:'Проверка инструментов вебхука',exact:true}).click();
    await page.getByRole('option',{name:'Только чтение',exact:true}).click();
    await page.getByRole('button',{name:'Сохранить вебхук',exact:true}).click();
    await expect(page.getByRole('navigation',{name:'Список вебхуков'})).toContainText('Ошибки оплаты');
    await page.reload();
    await expect(page.getByRole('combobox',{name:'Проверка инструментов вебхука',exact:true})).toContainText('Только чтение');
    await page.getByRole('button',{name:'Перевыпустить токен',exact:true}).click();
    await page.getByRole('button',{name:'Подтвердить перевыпуск',exact:true}).click();
    const rotated=await page.getByLabel('Bearer-токен',{exact:true}).inputValue();
    assert.notEqual(rotated,token);
    assert.equal((await fetch(url,{method:'POST',headers:{Authorization:`Bearer ${token}`},body:'old token'})).status,401);
    await page.getByRole('switch',{name:'Вебхук включён',exact:true}).click();
    await page.getByRole('button',{name:'Сохранить вебхук',exact:true}).click();
    assert.equal((await fetch(url,{method:'POST',headers:{Authorization:`Bearer ${rotated}`},body:'disabled'})).status,401);
    await page.getByRole('button',{name:'Удалить вебхук',exact:true}).click();
    await page.getByRole('button',{name:'Подтвердить удаление',exact:true}).click();
    await expect(page.getByText('Пока нет вебхуков.',{exact:true})).toBeVisible();
  } finally {await browser.close();}
});

test('webhook form works in the mobile sidebar and English interface', {timeout:60000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await page.goto(new URL('app/chat',base).href);
    await page.getByRole('button',{name:'Show conversations',exact:true}).click();
    await page.getByRole('button',{name:/^Webhooks(?: · Unread: \d+)?$/}).click();
    await page.getByRole('button',{name:'Create webhook',exact:true}).click();
    await page.getByLabel('Webhook name',{exact:true}).fill('Mobile errors');
    await page.getByLabel('Agent instruction',{exact:true}).fill('Investigate the event.');
    await expect(page.getByRole('combobox',{name:'Webhook tool audit',exact:true})).toContainText('AI review');
    const toggle=page.getByRole('switch',{name:'Webhook enabled',exact:true});
    const track=await toggle.boundingBox();
    assert.ok(track.width>track.height*1.5,`Switch keeps a pill-shaped track: ${JSON.stringify(track)}`);
    const checkedThumb=await toggle.locator('[data-slot="thumb"]').boundingBox();
    await page.touchscreen.tap(track.x+track.width/2,track.y+track.height/2+20);
    await expect(toggle).not.toBeChecked();
    await expect.poll(async()=> (await toggle.locator('[data-slot="thumb"]').boundingBox()).x).toBeLessThan(checkedThumb.x);
    await toggle.tap();
    await expect(toggle).toBeChecked();
    await page.screenshot({path:'/tmp/kodrik-webhook-switch-mobile.png',animations:'disabled'});
    await page.getByRole('button',{name:'Save webhook',exact:true}).click();
    await expect(page.getByLabel('Bearer token',{exact:true})).toHaveValue(/[0-9a-f]{64}/);
    assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth),true);
    await page.getByRole('button',{name:'Delete webhook',exact:true}).click();
    await page.getByRole('button',{name:'Confirm deletion',exact:true}).click();
    await page.getByRole('button',{name:'Show webhooks',exact:true}).click();
    await expect(page.getByRole('navigation',{name:'Webhooks list'}).getByRole('button',{name:'Mobile errors',exact:true})).toHaveCount(0);
  } finally {await browser.close();}
});

async function newConversation(page) {
  await page.getByRole('textbox',{name:'Сообщение',exact:true}).waitFor();
  const button=page.getByRole('button',{name:'Новый диалог',exact:true}).first();
  if(!await button.isVisible()) await page.getByRole('button',{name:'Показать диалоги',exact:true}).click();
  await button.click();
}

async function openAccountItem(page,name) {
  const profile=page.getByRole('button',{name:/^(Profile|Профиль)$/});
  if(await profile.getAttribute('aria-expanded')!=='true') await profile.press('ArrowDown');
  await page.getByRole('menuitem',{name,exact:true}).click();
}

async function openLanguage(page) {
  const language=page.getByRole('button',{name:/^(Language|Язык)$/});
  if(await language.isVisible()) await language.click();
  else await openAccountItem(page,/^(Language|Язык)$/);
}

async function chooseLanguage(page,value) {
  await openLanguage(page);
  await page.getByRole('menu',{name:/^(Language|Язык)$/}).getByRole('menuitemcheckbox',{name:value==='system'?/^(System|Системный)$/:value==='en'?'English':'Русский',exact:true}).click();
  await expect(page.getByRole('menu')).toHaveCount(0);
}

test('language and theme icon menus preserve manual choices and follow system settings',{timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'ru-RU',colorScheme:'light'});
    await page.goto(new URL('app/chat',base).href);
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    await expect(page.locator('select')).toHaveCount(0);
    const profile=page.getByRole('button',{name:'Профиль',exact:true});
    await profile.hover();
    await expect(profile).toHaveAttribute('aria-expanded','false');
    await expect(page.getByRole('menu')).toHaveCount(0);
    await profile.click();
    await expect(page.getByRole('menuitem',{name:'Настройки профиля',exact:true})).toBeVisible();
    assert.ok((await profile.boundingBox()).y>await page.evaluate(()=>innerHeight)-60,'Profile stays at the bottom of the rail');
    await openLanguage(page);
    await expect(page.getByRole('menuitemcheckbox',{name:'Системный',exact:true})).toBeChecked();
    await page.keyboard.press('Escape');
    await page.keyboard.press('Escape');
    await expect(page.getByRole('button',{name:'Профиль',exact:true})).toBeFocused();
    await chooseLanguage(page,'en');
    await page.evaluate(()=>{Object.defineProperty(navigator,'language',{configurable:true,value:'ru-BY'});window.dispatchEvent(new Event('languagechange'))});
    await expect(page.locator('html')).toHaveAttribute('lang','en');
    await chooseLanguage(page,'system');
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    assert.equal(await page.evaluate(()=>localStorage.getItem('kodrik.language')),'system');
    await page.evaluate(()=>{Object.defineProperty(navigator,'language',{configurable:true,value:'en-GB'});window.dispatchEvent(new Event('languagechange'))});
    await expect(page.locator('html')).toHaveAttribute('lang','en');
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toBeFocused();
    await chooseLanguage(page,'en');

    await openAccountItem(page,'Theme');
    await expect(page.getByRole('menu',{name:'Theme',exact:true}).getByRole('menuitemcheckbox',{name:'System',exact:true})).toBeChecked();
    await page.getByRole('menuitemcheckbox',{name:'Dark',exact:true}).click();
    await expect(page.locator('html')).toHaveClass(/dark/);
    await page.emulateMedia({colorScheme:'light'});
    await expect(page.locator('html')).toHaveClass(/dark/);
    await page.reload();
    await expect(page.locator('html')).toHaveClass(/dark/);
    // The home composer takes focus on mount, closing an already open menu.
    await expect(page.getByRole('textbox',{name:'Message',exact:true})).toBeFocused();
    await openAccountItem(page,'Theme');
    await expect(page.getByRole('menuitemcheckbox',{name:'Dark',exact:true})).toBeChecked();
    await page.getByRole('menu',{name:'Theme',exact:true}).getByRole('menuitemcheckbox',{name:'System',exact:true}).click();
    await expect(page.locator('html')).not.toHaveClass(/dark/);
    await page.emulateMedia({colorScheme:'dark'});
    await expect(page.locator('html')).toHaveClass(/dark/);
    await page.reload();
    await expect(page.locator('html')).toHaveClass(/dark/);
    await expect(page.getByRole('textbox',{name:'Message',exact:true})).toBeFocused();
    await page.emulateMedia({colorScheme:'light'});
    await expect(page.locator('html')).not.toHaveClass(/dark/);
    await openAccountItem(page,'Theme');
    await page.getByRole('menuitemcheckbox',{name:'Light',exact:true}).click();
    await page.emulateMedia({colorScheme:'dark'});
    await expect(page.locator('html')).not.toHaveClass(/dark/);

    assert.equal((await page.getByRole('button',{name:'Profile',exact:true}).boundingBox()).width,44);
    await openLanguage(page);
    await expect(page.getByRole('menu').last()).toBeVisible();
    await expect(page.getByRole('menu').last()).toBeInViewport();
    await page.screenshot({path:'/tmp/kodrik-language-menu.png',fullPage:true,animations:'disabled'});
    await page.keyboard.press('Escape');
    await openAccountItem(page,'Theme');
    await expect(page.getByRole('menu').last()).toBeVisible();
    await expect(page.getByRole('menu').last()).toBeInViewport();
    await page.screenshot({path:'/tmp/kodrik-theme-menu.png',fullPage:true,animations:'disabled'});
  } finally {await browser.close();}
});

test('English fallback, locale persistence, localized API errors and timestamps preserve conversation content',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const text='Пользовательский текст остаётся русским';
  await request('send',{id,text});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const snapshot=await(await request(`sessions/${id}/run`)).json();
  const browser=await chromium.launch({headless:true});
  try {
    const context=await browser.newContext({locale:'fr-FR',timezoneId:'America/New_York'});
    await context.addCookies([{name:cookie.split('=')[0],value:cookie.split('=')[1],url:base}]);
    const page=await context.newPage();
    await page.addInitScript(()=>{
      if(sessionStorage.getItem('locale-test-seeded')) return;
      localStorage.setItem('kodrik.language','unsupported');
      sessionStorage.setItem('locale-test-seeded','1');
    });
    const url=new URL(`app/chat/${encodeURIComponent(id)}`,base).href;
    await page.goto(url);
    await expect(page.locator('html')).toHaveAttribute('lang','en');
    await expect(page.getByRole('textbox',{name:'Message',exact:true})).toBeVisible();
    await expect(page.locator('.message[data-role="user"]')).toContainText(text);
    const user=snapshot.messages.find(message=>message.role==='user');
    const item=page.locator('.message[data-role="user"]');
    await item.hover();
    await expect(item.locator('time')).toHaveText(`Today, ${new Intl.DateTimeFormat('en-US',{hour:'2-digit',minute:'2-digit',timeZone:'America/New_York'}).format(new Date(user.created_at))}`);
    await page.route('**/api/chat/send',route=>route.fulfill({status:400,contentType:'application/json',body:JSON.stringify({error:'Страница обновлена. Загрузите её заново.'})}));
    await page.getByRole('textbox',{name:'Message',exact:true}).fill('A draft survives a language switch');
    await page.getByRole('button',{name:'Send',exact:true}).click();
    await expect(page.getByRole('alert')).toContainText('The page has changed. Reload it.');
    await chooseLanguage(page,'ru');
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    await expect(page.getByRole('alert')).toContainText('Страница обновлена. Загрузите её заново.');
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toHaveText('A draft survives a language switch');
    assert.equal(await page.evaluate(()=>localStorage.getItem('kodrik.language')),'ru');
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toHaveText('A draft survives a language switch');
    const other=await page.context().newPage();
    await other.goto(new URL('auth/login',base).href);
    await expect(other.locator('html')).toHaveAttribute('lang','ru');
    await expect(other.getByRole('heading',{name:'Вход в Кодрик',exact:true})).toBeVisible();
    await chooseLanguage(other,'en');
    await expect(other.getByRole('heading',{name:'Sign in to Kodrik',exact:true})).toBeVisible();
    await other.goto(base);
    await expect(other.getByRole('heading',{level:1,name:'An open-source local AI agent',exact:true})).toBeVisible();
    await other.getByRole('button',{name:'Language',exact:true}).click();
    await expect(other.getByRole('menuitemcheckbox',{name:'English',exact:true})).toBeChecked();
    await other.keyboard.press('Escape');
    await other.reload();
    await expect(other.locator('html')).toHaveAttribute('lang','en');
    await page.unroute('**/api/chat/send');
    await page.reload();
    await expect(page.getByRole('textbox',{name:'Message',exact:true})).toHaveText('A draft survives a language switch');
  } finally {await browser.close();}
});

test('English document chrome switches language without changing document titles or saved data',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US'});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    await expect(page.getByRole('heading',{name:'Дневник питания',exact:true})).toBeVisible();
    await expect(page.getByRole('textbox',{name:'Filter table',exact:true})).toBeVisible();
    const url=await page.getByRole('link',{name:'Open page',exact:true}).getAttribute('href');
    await page.goto(url);
    await expect(page.getByRole('button',{name:'Next',exact:true})).toBeVisible();
    await expect(page.getByRole('heading',{name:'Дневник питания',exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Next',exact:true}).click();
    await expect(page.getByRole('table')).toContainText('Dinner');
    await chooseLanguage(page,'ru');
    await expect(page.getByRole('button',{name:'Назад',exact:true})).toBeVisible();
    await expect(page.getByRole('heading',{name:'Дневник питания',exact:true})).toBeVisible();
    await expect(page.getByRole('table')).toContainText('Dinner');
    await page.reload();
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    await expect(page.getByRole('button',{name:'Далее',exact:true})).toBeVisible();
  } finally {await browser.close();}
});

test('mobile conversation shows its title without crowding navigation or composer',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const title='A long conversation title that must not crowd the mobile controls';
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await page.route(url=>url.pathname.endsWith(`/api/chat/sessions/${id}`),async route=>{
      const response=await route.fetch();
      await route.fulfill({response,json:{...await response.json(),title,title_default:false}});
    });
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const heading=page.getByRole('heading',{name:title,exact:true});
    const toggle=page.getByRole('button',{name:'Show conversations',exact:true});
    await expect(heading).toBeVisible();
    await expect(toggle).toBeInViewport();
    await expect(page.getByTestId('chat-composer')).toBeInViewport();
    const titleBox=await heading.boundingBox();
    const toggleBox=await toggle.boundingBox();
    assert.ok(titleBox.width>0 && titleBox.x>=toggleBox.x+toggleBox.width);
    await toggle.click();
    await expect(page.getByRole('navigation',{name:'Conversation history'})).toBeVisible();
  } finally {await browser.close();}
});

test('initial editor focus does not collapse a newer mobile draft selection',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await page.addInitScript(({id})=>{
      if(sessionStorage.getItem('draft-test-seeded')) return;
      const requestFrame=window.requestAnimationFrame,frames=[];
      window.requestAnimationFrame=callback=>frames.push(callback);
      window.releaseEditorFrames=()=>{
        window.requestAnimationFrame=requestFrame;
        for(const callback of frames.splice(0)) callback(performance.now());
      };
      sessionStorage.setItem(`kodrik.draft.${id}`,JSON.stringify({text:'Saved unsent draft',files:[]}));
      sessionStorage.setItem('draft-test-seeded','1');
    },{id});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const editor=page.getByRole('textbox',{name:'Message',exact:true});
    await expect(editor).toHaveText('Saved unsent draft');
    await expect(editor).toBeEditable();
    // Release initial focus work between select-all and insertText, the two phases of fill().
    await editor.evaluate(el=>{
      el.focus();
      const selection=getSelection(),range=document.createRange();
      range.selectNodeContents(el);selection.removeAllRanges();selection.addRange(range);
      releaseEditorFrames();
    });
    await page.keyboard.insertText('English mobile question');
    await editor.press('Shift+Enter');
    await editor.press('End');
    await editor.press('a');
    await expect(editor).toHaveText('English mobile question\na',{useInnerText:true});
  } finally {await browser.close();}
});

test('English mobile chat keeps keyboard sending, saved drafts and language selection usable',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:390,height:844},isMobile:true,hasTouch:true});
    await page.addInitScript(({id})=>{
      if(sessionStorage.getItem('draft-test-seeded')) return;
      sessionStorage.setItem(`kodrik.draft.${id}`,JSON.stringify({text:'Saved unsent draft',files:[]}));
      sessionStorage.setItem('draft-test-seeded','1');
    },{id});
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const editor=page.getByRole('textbox',{name:'Message',exact:true});
    await expect(editor).toHaveText('Saved unsent draft');
    await editor.fill('English mobile question');
    await editor.press('Shift+Enter');
    await editor.press('End');
    await editor.press('a');
    await expect(editor).toHaveText('English mobile question\na',{useInnerText:true});
    await editor.press('Enter');
    await expect(page.locator('.message[data-role="user"]')).toContainText('English mobile question');
    await expect(editor).toHaveText('');
    await page.getByRole('button',{name:'Show conversations',exact:true}).click();
    await page.getByRole('button',{name:'Profile',exact:true}).focus();
    await page.keyboard.press('Enter');
    await page.getByRole('menuitem',{name:'Language',exact:true}).focus();
    await page.keyboard.press('ArrowRight');await page.keyboard.press('End');await page.keyboard.press('Enter');
    await expect(page.locator('html')).toHaveAttribute('lang','ru');
    await expect(page.getByRole('menu')).toHaveCount(0);
    await expect(page.getByRole('button',{name:'Профиль',exact:true})).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toBeVisible();
    await page.reload();
    await expect(page.getByRole('textbox',{name:'Сообщение',exact:true})).toHaveText('');
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  } finally {await browser.close();}
});

test('files and photos send without text, survive reload and download; mobile themes stay usable', {timeout:60000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    await page.getByRole('heading',{name:'С чего начнём?'}).waitFor();
    const photo=await page.screenshot({clip:{x:0,y:0,width:2,height:3}});
    await page.getByRole('button',{name:'Прикрепить файлы и фото'}).click();
    await page.locator('input[type=file]').setInputFiles([
      {name:'notes.txt',mimeType:'text/plain',buffer:Buffer.from('private notes')},
      {name:'photo.png',mimeType:'image/png',buffer:photo},
      {name:'remove.txt',mimeType:'text/plain',buffer:Buffer.from('remove me')},
    ]);
    await page.getByRole('button',{name:/remove.txt/}).click();
    await page.locator('[data-slot="base"][role="button"]').evaluate(el=>{
      const data=new DataTransfer();data.items.add(new File(['one copy'],'dropzone.txt',{type:'text/plain'}));
      el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));
    });
    await expect(page.getByText('dropzone.txt',{exact:true})).toHaveCount(1);
    await page.getByRole('button',{name:'Отправить',exact:true}).click();
    await page.getByText('Привет!',{exact:true}).waitFor();
    await page.reload();
    const notes=page.locator('.message').getByRole('link',{name:'notes.txt',exact:true});
    await notes.waitFor();
    await expect(page.locator('.message img')).toHaveJSProperty('naturalWidth',2);
    await expect(page.locator('.message').getByRole('link',{name:'Фото 1',exact:true})).toHaveCount(0);
    const image=page.locator('.message').getByRole('button',{name:'Фото 1',exact:true});
    await image.focus();await page.keyboard.press('Enter');
    const viewer=page.getByRole('dialog',{name:'Фото 1',exact:true});
    await expect(viewer).toBeVisible();
    await expect(viewer.getByRole('img',{name:'Фото 1',exact:true})).toHaveJSProperty('naturalWidth',2);
    await page.screenshot({path:'/tmp/kod19-image-desktop.png'});
    await page.setViewportSize({width:390,height:844});
    assert.ok(await viewer.evaluate(el=>el.getBoundingClientRect().width<=innerWidth));
    await page.screenshot({path:'/tmp/kod19-image-mobile.png'});
    await page.setViewportSize({width:1280,height:720});
    await page.keyboard.press('Escape');
    await expect(viewer).toHaveCount(0);
    await expect(image).toBeFocused();
    await image.click();
    await viewer.getByRole('button',{name:'Закрыть',exact:true}).click();
    await expect(viewer).toHaveCount(0);
    assert.equal(await page.locator('.message').getByText('remove.txt',{exact:true}).count(),0);
    const response=await page.request.get(new URL(await notes.getAttribute('href'),page.url()).href);
    assert.equal(await response.text(),'private notes');
    const [download]=await Promise.all([page.waitForEvent('download'),notes.click()]);
    assert.equal(download.suggestedFilename(),'notes.txt');
    const input=page.getByRole('textbox',{name:'Сообщение'});
    await input.evaluate(el=>{
      const data=new DataTransfer();data.items.add(new File(['send with Enter'],'enter.txt',{type:'text/plain'}));
      el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));
    });
    await input.press('Enter');
    await expect(page.locator('.message').getByRole('link',{name:'enter.txt',exact:true})).toHaveCount(1);
    await expect(page.getByText('Привет!',{exact:true})).toHaveCount(2);
    await page.setViewportSize({width:390,height:844});
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    await page.getByRole('button',{name:'Показать диалоги'}).click();
    await openAccountItem(page,'Тема');
    await page.getByRole('menuitemcheckbox',{name:'Тёмная',exact:true}).click();
    const primary=await page.evaluate(()=>getComputedStyle(document.documentElement).getPropertyValue('--ui-primary').trim());
    assert.ok(['#89b4fa','#1e66f5'].includes(primary));
    await page.keyboard.press('Escape');
    await expect(page.getByRole('menu')).toHaveCount(0);
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
    await page.screenshot({path:'/tmp/kodrik-nuxt-mobile.png',fullPage:true});
    await page.setViewportSize({width:1440,height:1000});
    await page.screenshot({path:'/tmp/kodrik-nuxt-desktop.png',fullPage:true});
  }finally{await browser.close();}
});

test('paste and drop attach files; lost multipart response reconciles after reload without resubmission', {timeout:60000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    const input=page.getByRole('textbox',{name:'Сообщение'});
    await expect(input).toBeEditable();
    const photo=await page.screenshot({clip:{x:0,y:0,width:2,height:3}});
    await input.evaluate((el,bytes)=>{
      const data=new DataTransfer();data.items.add(new File([new Uint8Array(bytes)],'paste.png',{type:'image/png'}));
      el.dispatchEvent(new ClipboardEvent('paste',{clipboardData:data,bubbles:true,cancelable:true}));
    },[...photo]);
    await page.getByText('paste.png',{exact:true}).waitFor();
    await input.evaluate(el=>{
      const data=new DataTransfer();data.items.add(new File(['dropped'],'drop.txt',{type:'text/plain'}));
      el.dispatchEvent(new DragEvent('drop',{dataTransfer:data,bubbles:true,cancelable:true}));
    });
    await page.getByText('drop.txt',{exact:true}).waitFor();
    let submissions=0,statusChecks=0;
    page.on('request',r=>{if(r.url().includes('/requests/'))statusChecks++;});
    await page.route('**/api/chat/send',async route=>{
      submissions++;await route.fetch();await route.abort('failed');
    });
    await input.fill('attachments with uncertain response');
    await input.press('Enter');
    await expect.poll(()=>submissions).toBe(1);
    await expect(input).toHaveText('attachments with uncertain response');
    await expect(input).toBeEditable();
    await page.reload();
    await expect(input).toHaveText('attachments with uncertain response');
    await expect(input).toBeEditable();
    await input.press('Enter');
    await expect.poll(()=>statusChecks).toBeGreaterThan(0);
    await expect(input).toHaveText('');
    assert.equal(submissions,1);
    await expect(page.locator('.message img')).toHaveJSProperty('naturalWidth',2);
    await expect(page.locator('.message').getByRole('link',{name:'drop.txt',exact:true})).toHaveCount(1);
  }finally{await browser.close();}
});

test('Markdown renders formatting without executing HTML, Vue components or unsafe links', {timeout:30000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    const input=page.getByRole('textbox',{name:'Сообщение'});
    await pasteText(input,'**Safe bold**\n\n[Safe link](https://example.com/)\n\n<script>window.chatInjection = true</script>\n\n<img src=x onerror="window.chatInjection=true">\n\n[unsafe](javascript:alert(1))\n\n::u-button\nInjected component\n::');
    await expect(input.locator('strong')).toHaveText('Safe bold');
    await page.getByRole('button',{name:'Отправить',exact:true}).click();
    await expect(page.getByText('Привет!',{exact:true})).toBeVisible();
    await expect(page.getByRole('button',{name:/^(Развернуть|Свернуть) сообщение$/})).toHaveCount(0);
    await expect(page.locator('.message strong').getByText('Safe bold',{exact:true})).toBeVisible();
    assert.equal(await page.evaluate(()=>window.chatInjection),undefined);
    assert.equal(await page.locator('.message script, .message [onerror], .message a[href^="javascript:"]').count(),0);
    assert.equal(await page.locator('.message').getByRole('button',{name:'Injected component',exact:true}).count(),0);
    const link=page.getByRole('link',{name:'Safe link',exact:true});
    await expect(link).toHaveAttribute('target','_blank');
    await expect(link).toHaveAttribute('rel',/noopener/);
    await page.context().route('https://example.com/',route=>route.fulfill({contentType:'text/html',body:'New tab'}));
    const original=page.url();
    const [popup]=await Promise.all([page.waitForEvent('popup'),link.click()]);
    await popup.waitForLoadState('domcontentloaded');
    assert.equal(popup.url(),'https://example.com/');
    assert.equal(page.url(),original);
    await popup.close();
  }finally{await browser.close();}
});

test('closing tab during a tool preserves one effect and one answer', {timeout:30000}, async()=>{
  const browser=await chromium.launch({headless:true});
  const priorEffects=(await readFile(join(storage,'effects.txt'),'utf8').catch(()=> '')).trim().split('\n').filter(Boolean).length;
  try {
    const page=await signedPage(browser);await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    await page.getByRole('textbox',{name:'Сообщение',exact:true}).fill('slowtool');await page.getByRole('textbox',{name:'Сообщение',exact:true}).press('Enter');
    await expect(page.getByRole('button',{name:/^Вызовы инструментов .*В работе: 1/})).toBeVisible();
    const url=page.url();await page.close();
    const reopened=await signedPage(browser);await reopened.goto(url);
    await expect(reopened.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
    await reopened.getByRole('button',{name:'Вызовы инструментов (1)',exact:true}).click();
    await expect(reopened.getByRole('button',{name:/^slow_tool.*Завершено/})).toHaveCount(1);
    assert.equal((await readFile(join(storage,'effects.txt'),'utf8')).trim().split('\n').filter(Boolean).length,priorEffects+1);
    await reopened.reload();await expect(reopened.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1);
  }finally{await browser.close();}
});

test('network loss keeps chat layout stable and reconnects without cancelling; stop interrupts persisted retry', {timeout:30000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    await page.getByRole('textbox',{name:'Сообщение',exact:true}).fill('backoff');await page.getByRole('textbox',{name:'Сообщение',exact:true}).press('Enter');
    await page.getByRole('button',{name:'Остановить',exact:false}).waitFor();
    // Abort the observer, then force its reconnect requests to fail.
    let attempts=0;
    let retry;
    await page.route('**/events',route=>{
      if(++attempts<3) return route.abort();
      retry=route;
    });
    await page.reload();
    const warning=page.getByText('Соединение потеряно, работа продолжается',{exact:true});
    await expect.poll(()=>!!retry).toBe(true);
    // /run has already succeeded, but /events has yet to send a snapshot.
    assert.equal(await warning.isVisible(),true);
    const composer=page.getByTestId('chat-composer');
    const transcript=page.getByTestId('chat-transcript');
    const composerBefore=await composer.boundingBox();
    const transcriptBefore=await transcript.boundingBox();
    await retry.continue();
    await page.unroute('**/events');
    await expect(warning).toHaveCount(0);
    assert.deepEqual(await composer.boundingBox(),composerBefore);
    assert.deepEqual(await transcript.boundingBox(),transcriptBefore);
    await page.getByRole('button',{name:'Остановить',exact:false}).click();
    await page.getByRole('button',{name:'Отправить'}).waitFor();
    assert.equal(await page.getByText('Привет!',{exact:true}).count(),0);
  }finally{await browser.close();}
});

test('backend process restart restores the same run and attached browser', {timeout:60000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);await page.goto(new URL('app/chat',base).href);
    await newConversation(page);
    await page.getByRole('textbox',{name:'Сообщение',exact:true}).fill('restart');await page.getByRole('textbox',{name:'Сообщение',exact:true}).press('Enter');
    await page.getByText('Перед перезапуском',{exact:true}).waitFor();
    const id=decodeURIComponent(new URL(page.url()).pathname.split('/').at(-1));
    const before=await (await request(`sessions/${id}/run`)).json();
    const listen=new URL(base).host;
    const exited=once(server,'exit');process.kill(-server.pid,'SIGKILL');await exited;
    await stopFixture(server);
    await page.getByText('Соединение потеряно, работа продолжается',{exact:true}).waitFor();
    await start(listen);
    await expect(page.locator('.message').getByText('Привет!',{exact:true})).toHaveCount(1,{timeout:15000});
    const after=await (await request(`sessions/${id}/run`)).json();
    assert.equal(after.run_id,before.run_id);assert.equal(after.phase,'Completed');
  }finally{await browser.close();}
});

test('logout revokes an existing watch and 401 stops reconnect', {timeout:30000}, async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    // Use a separate login: revoking it must not invalidate the fixture cookie.
    const context=await browser.newContext({locale:'ru-RU'});const page=await context.newPage();
    await page.goto(new URL('app/chat',base).href);
    await page.locator('input[type=password]').fill('preview-password');await page.locator('button[type=submit]').click();
    await newConversation(page);
    await page.getByRole('textbox',{name:'Сообщение',exact:true}).fill('wait');await page.getByRole('textbox',{name:'Сообщение',exact:true}).press('Enter');
    await page.getByText('Жду остановки',{exact:true}).waitFor();
    const url=page.url();const second=await context.newPage();await second.goto(url);
    await second.getByText('Жду остановки',{exact:true}).waitFor();
    let watches=0;page.on('request',r=>{if(r.url().endsWith('/events')||r.url().endsWith('/run'))watches++;});
    await openAccountItem(second,'Выйти');
    await page.getByTestId('chat-composer').getByText('Сессия истекла. Войдите снова.',{exact:true}).waitFor();
    const count=watches;await new Promise(resolve=>setTimeout(resolve,1500));assert.equal(watches,count);
    assert.ok(await page.getByRole('link',{name:'Войти',exact:true}).count());
    const id=decodeURIComponent(new URL(url).pathname.split('/').at(-1));
    assert.equal((await (await request(`sessions/${id}/run`)).json()).busy,true);
    await request(`sessions/${id}/stop`,{});
  }finally{await browser.close();}
});

// Keep approval scenarios after the fixture restart to isolate the login rate-limit window.
async function decideTelegram(id,approve,user=7) {
  const response=await fetch(new URL('__test/telegram-login',base),{
    method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({id,approve,user}),
  });
  assert.ok(response.ok);return response.json();
}
function loginId(link) {return new URL(link).searchParams.get('start').slice('login_'.length);}

for (const short of [true,false]) {
test(`${short?'short':'legacy'} invitation landing scrubs the secret and sends it only in Telegram start JSON`, {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU'}),invite=short?'AbCdEfGhIjKlMnOpQrSt_w':'ab'.repeat(32),requests=[],bodies=[];
    const url=new URL(short?'i':'auth/login?return_to=/kodrik/app/chat',base);url.hash=short?invite:`invite=${invite}`;
    const redirect=new URL('chat/?invitation-accepted',base).href;
    let approved=false;
    page.on('request',request=>requests.push({url:request.url(),referer:request.headers().referer || ''}));
    await page.route('**/auth/telegram/start',route=>{
      bodies.push(route.request().postDataJSON());
      return route.fulfill({json:{url:'https://t.me/TestBot?start=login_abcdef12345678901234567890123456',verification:'ABCDEF',expiresIn:300}});
    });
    await page.route('**/auth/telegram/poll',route=>route.fulfill({json:approved?{status:'approved',redirect}:{status:'pending'}}));
    await page.route('**/auth/telegram/cancel',route=>route.fulfill({status:204}));
    await page.route('**/chat/?invitation-accepted',route=>route.fulfill({contentType:'text/html',body:'<h1>Accepted</h1>'}));
    await page.goto(url.href);
    await expect(page.getByRole('heading',{name:'Приглашение в Кодрик',exact:true})).toBeVisible();
    assert.equal(new URL(page.url()).hash,'');
    assert.ok(!(await page.evaluate(()=>JSON.stringify(history.state))).includes(invite));
    await expect(page.getByLabel('Пароль',{exact:true})).toHaveCount(0);
    await expect(page.getByRole('button',{name:'Войти по коду из Telegram',exact:true})).toHaveCount(0);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    await expect(page.getByRole('link',{name:'Открыть Telegram',exact:true})).toBeVisible();
    assert.deepEqual(bodies,[{return_to:'/kodrik/app/chat',invite}]);
    assert.ok(!(await page.content()).includes(invite));
    assert.ok(!(await page.evaluate(()=>JSON.stringify({local:{...localStorage},session:{...sessionStorage}}))).includes(invite));
    await page.getByRole('button',{name:'Отменить',exact:true}).click();
    await expect(page.getByRole('heading',{name:'Приглашение в Кодрик',exact:true})).toBeVisible();
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    await expect(page.getByRole('link',{name:'Открыть Telegram',exact:true})).toBeVisible();
    assert.deepEqual(bodies[1],bodies[0],'cancel must retain the invitation in memory');
    approved=true;
    await expect(page).toHaveURL(redirect);
    assert.ok(requests.every(request=>!request.url.includes(invite)&&!request.referer.includes(invite)));
  } finally {await browser.close();}
});

}

test('invalid invitation stays in Telegram flow and displays the server rejection', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU'});
    await page.route('**/auth/telegram/start',route=>route.fulfill({status:400,json:{error:'Приглашение недействительно. Попросите владельца прислать новое.'}}));
    await page.goto(new URL('auth/login#invite=invalid',base).href);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    await expect(page.getByRole('alert')).toContainText('Приглашение недействительно');
    assert.equal(new URL(page.url()).hash,'');
    await expect(page.getByLabel('Пароль',{exact:true})).toHaveCount(0);
    await page.getByRole('button',{name:'Отменить',exact:true}).click();
    await expect(page.getByRole('heading',{name:'Приглашение в Кодрик',exact:true})).toBeVisible();
  } finally {await browser.close();}
});

test('Telegram approval login uses local QR and enters only the initiating browser', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU',viewport:{width:390,height:844}}),errors=[];
    page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL('auth/login?return_to=/kodrik/app/chat',base).href);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    const open=page.getByRole('link',{name:'Открыть Telegram',exact:true});
    await expect(open).toBeVisible();
    const link=await open.getAttribute('href'),id=loginId(link);
    await expect(page.locator('[data-login-verification]')).toHaveText(id.slice(0,6).toUpperCase());
    const qr=page.getByRole('img',{name:'QR-код для входа через Telegram'});
    await expect(qr).toBeVisible();
    assert.match(await qr.getAttribute('src'),/^data:image\/svg\+xml,/);
    assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
    const stranger=await fetch(new URL('auth/telegram/poll',base),{method:'POST',headers:{Origin:new URL(base).origin}});
    assert.equal((await stranger.json()).status,'expired');
    assert.ok(!stranger.headers.get('set-cookie').includes('kodrik_web_session'));
    await page.screenshot({path:'/tmp/kodrik-telegram-login-mobile.png',fullPage:true});
    await page.setViewportSize({width:1280,height:900});
    await page.screenshot({path:'/tmp/kodrik-telegram-login-desktop.png',fullPage:true});
    assert.equal((await decideTelegram(id,true)).ok,true);
    await expect(page).toHaveURL(new URL('app/chat',base).href);
    await expect(page.locator('nav[aria-label="История диалогов"] [data-conversation-id]')).toHaveCount(1);
    assert.deepEqual(errors,[]);
  } finally {await browser.close();}
});

test('Telegram denial allows retry and cancellation restores password login', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await browser.newPage({locale:'ru-RU'});
    await page.goto(new URL('auth/login?return_to=/kodrik/app/chat',base).href);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    const open=page.getByRole('link',{name:'Открыть Telegram',exact:true});
    await expect(open).toBeVisible();
    const first=loginId(await open.getAttribute('href'));
    assert.equal((await decideTelegram(first,false)).ok,true);
    await expect(page.getByRole('alert')).toContainText('Вход отклонён');
    await page.getByRole('button',{name:'Попробовать снова',exact:true}).click();
    await expect(open).toBeVisible();
    const second=loginId(await open.getAttribute('href'));assert.notEqual(second,first);
    await page.getByRole('button',{name:'Другой способ входа',exact:true}).click();
    await expect(page.getByLabel('Пароль',{exact:true})).toBeVisible();
    assert.equal((await decideTelegram(second,true)).ok,false);
  } finally {await browser.close();}
});

test('Telegram cancellation ignores an already in-flight approved poll', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  let finishPoll,finishCancel,pollStarted,cancelStarted;
  const pollReady=new Promise(resolve=>{pollStarted=resolve}),cancelReady=new Promise(resolve=>{cancelStarted=resolve});
  const releasePoll=new Promise(resolve=>{finishPoll=resolve}),releaseCancel=new Promise(resolve=>{finishCancel=resolve});
  try {
    const page=await browser.newPage({locale:'ru-RU'}),url=new URL('auth/login',base).href;
    await page.route('**/auth/telegram/start',route=>route.fulfill({json:{url:'https://t.me/TestBot?start=login_abcdef12345678901234567890123456',verification:'ABCDEF',expiresIn:300}}));
    await page.route('**/auth/telegram/poll',async route=>{pollStarted();await releasePoll;await route.fulfill({json:{status:'approved',redirect:new URL('chat/?unexpected-login',base).href}});});
    await page.route('**/auth/telegram/cancel',async route=>{cancelStarted();await releaseCancel;await route.fulfill({status:204});});
    await page.goto(url);
    await page.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    await pollReady;
    await page.getByRole('button',{name:'Другой способ входа',exact:true}).click();
    await cancelReady;
    const polled=page.waitForResponse(response=>response.url().endsWith('/auth/telegram/poll'));
    finishPoll();await(await polled).finished();
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>resolve())));
    assert.equal(page.url(),url,'canceled approval must not redirect');
    finishCancel();
    await expect(page.getByLabel('Пароль',{exact:true})).toBeVisible();
  } finally {finishPoll?.();finishCancel?.();await browser.close();}
});

test('profile saves the current user name across reload and keeps guest password controls hidden', {timeout:60000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'ru-RU'});
    await page.goto(new URL('app/profile',base).href);
    await expect(page.getByRole('heading',{name:'Личные данные',exact:true})).toBeVisible();
    await page.getByLabel('Имя',{exact:true}).fill('Алиса');
    await page.getByRole('button',{name:'Сохранить профиль',exact:true}).click();
    await expect(page.getByRole('status').filter({hasText:'Профиль сохранён.'})).toBeVisible();
    await page.reload();
    await expect(page.getByLabel('Имя',{exact:true})).toHaveValue('Алиса');
    await expect(page.getByLabel('Текущий пароль',{exact:true})).toBeVisible();
    await page.getByRole('button',{name:/^Чат(?: · Непрочитанных: \d+)?$/}).click();
    await openAccountItem(page,'Настройки профиля');
    await expect(page).toHaveURL(new URL('app/profile',base).href);

    const guest=await browser.newPage({locale:'ru-RU',viewport:{width:390,height:844}});
    await guest.goto(new URL('app/chat',base).href);
    await guest.getByRole('button',{name:'Войти через Telegram',exact:true}).click();
    const open=guest.getByRole('link',{name:'Открыть Telegram',exact:true});
    await expect(open).toBeVisible();
    assert.equal((await decideTelegram(loginId(await open.getAttribute('href')),true)).ok,true);
    await expect(guest).toHaveURL(new URL('app/chat',base).href);
    await guest.getByRole('button',{name:'Показать диалоги',exact:true}).click();
    await openAccountItem(guest,'Настройки профиля');
    await expect(guest.getByRole('heading',{name:'Личные данные',exact:true})).toBeVisible();
    await expect(guest.getByText('Приглашённый пользователь',{exact:true})).toBeVisible();
    await expect(guest.getByLabel('Новый пароль',{exact:true})).toHaveCount(0);
    await guest.getByLabel('Имя',{exact:true}).fill('Борис');
    await guest.getByRole('button',{name:'Сохранить профиль',exact:true}).click();
    await expect(guest.getByRole('status').filter({hasText:'Профиль сохранён.'})).toBeVisible();
    await page.reload();
    await expect(page.getByLabel('Имя',{exact:true})).toHaveValue('Алиса');
    await guest.getByRole('button',{name:'Показать профиль',exact:true}).click();
    await chooseLanguage(guest,'en');
    await expect(guest.locator('html')).toHaveAttribute('lang','en');
    await expect(guest.getByRole('menu')).toHaveCount(0);
    await expect(guest.getByRole('button',{name:'Profile',exact:true})).toBeFocused();
    await guest.keyboard.press('Escape');
    await expect(guest.getByRole('dialog')).toHaveCount(0);
    await expect(guest.getByRole('heading',{name:'Personal details',exact:true})).toBeVisible();
    await expect(guest.getByLabel('Name',{exact:true})).toHaveValue('Борис');
    assert.ok(await guest.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  } finally {await browser.close();}
});

test('profile password form validates input and signs out all sessions after a change', {timeout:60000},async()=>{
  // Isolate the shared login budget from the other browser sign-in scenarios.
  const listen=new URL(base).host;
  await stopFixture(server);
  await start(listen);
  const browser=await chromium.launch({headless:true});
  const changed='browser replacement passphrase';
  try {
    const page=await signedPage(browser,{locale:'ru-RU',viewport:{width:390,height:844}});
    await page.goto(new URL('app/profile',base).href);
    await page.getByLabel('Текущий пароль',{exact:true}).fill('preview-password');
    await page.getByLabel('Новый пароль',{exact:true}).fill('short');
    await page.getByLabel('Подтвердите новый пароль',{exact:true}).fill('short');
    await page.getByRole('button',{name:'Изменить пароль',exact:true}).click();
    await expect(page.getByRole('alert')).toContainText('не менее 15 символов');
    await page.getByLabel('Новый пароль',{exact:true}).fill(changed);
    await page.getByLabel('Подтвердите новый пароль',{exact:true}).fill('a different passphrase');
    await page.getByRole('button',{name:'Изменить пароль',exact:true}).click();
    await expect(page.getByRole('alert')).toContainText('не совпадают');
    await page.getByLabel('Текущий пароль',{exact:true}).fill('wrong');
    await page.getByLabel('Подтвердите новый пароль',{exact:true}).fill(changed);
    await page.getByRole('button',{name:'Изменить пароль',exact:true}).click();
    await expect(page.getByRole('alert')).toContainText('Текущий пароль неверен.');
    await page.getByLabel('Текущий пароль',{exact:true}).fill('preview-password');
    await page.getByRole('button',{name:'Изменить пароль',exact:true}).click();
    await expect(page).toHaveURL(/\/auth\/login\?/);
    await expect(page.getByText('Пароль изменён. Войдите снова.',{exact:true})).toBeVisible();
    assert.equal((await fetch(new URL('api/profile',base),{headers:{Cookie:cookie}})).status,401);
    await page.getByLabel('Пароль',{exact:true}).fill(changed);
    await page.getByRole('button',{name:'Войти',exact:true}).click();
    await expect(page).toHaveURL(new URL('app/profile',base).href);
    await expect(page.getByRole('heading',{name:'Личные данные',exact:true})).toBeVisible();
    // Keep the shared fixture usable if another browser case is appended later.
    const restored=await page.evaluate(async changed=>fetch('/kodrik/api/profile/password',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({current_password:changed,new_password:'preview-password',confirm_password:'preview-password'})}).then(r=>r.status),changed);
    assert.equal(restored,204);
    const response=await fetch(new URL('auth/login',base),{method:'POST',redirect:'manual',headers:{Origin:new URL(base).origin},body:new URLSearchParams({password:'preview-password'})});
    assert.equal(response.status,303);cookie=response.headers.get('set-cookie').split(';')[0];
  } finally {await browser.close();}
});


test('autosaving questionnaires preserve edits during writes and retry uncertain saves after reload',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'formsui'});
  let view;await expect.poll(async()=>{view=await(await request(`sessions/${id}/run`)).json();return view.busy}).toBe(false);
  const url=view.messages.flatMap(message=>message.parts).find(part=>part.toolName==='show_ui'&&part.output?.url).output.url;
  const html=await(await fetch(url,{headers:{Cookie:cookie}})).text();
  const actionUrl=new URL('api/documents/respond-client/actions/answer?release=client-test',base).href;
  const document={version:1,title:'Анкета',sources:[],body:`# Анкета

::u-form{submit-action="answer" save-on="change"}
:::u-form-field{name="name" label="Ваше имя"}
::::u-input
::::
:::
:::u-form-field{name="rating" label="Оценка"}
::::u-radio-group{:items='["1","5"]'}
::::
:::
::`,actions:[{id:'answer',dataset:'responses',operation:'respond',fields:[{name:'name',type:'string',required:false},{name:'rating',type:'string',required:false}],record:null,record_id:null,url:actionUrl}]};
  const browser=await chromium.launch({headless:true});
  try {
    const context=await browser.newContext({locale:'ru-RU'}),page=await context.newPage(),errors=[],requests=[],receipts=new Map(),revisions=new Map();
    page.on('pageerror',error=>errors.push(error.message));
    await context.route(url,route=>route.fulfill({status:200,contentType:'text/html',body:html}));
    await context.route(new URL('document.json',url).href,route=>route.fulfill({status:200,contentType:'application/json',json:document}));
    let releaseFirst;const firstGate=new Promise(resolve=>{releaseFirst=resolve});let failNext=false;
    await context.route(actionUrl,async route=>{
      const body=route.request().postDataJSON();requests.push(body);
      if(requests.length===1) await firstGate;
      let result=receipts.get(body.request_id);
      if(!result){const revision=(revisions.get(body.response_token)||0)+1;revisions.set(body.response_token,revision);result={records:[{id:'server-id',revision}]};receipts.set(body.request_id,result)}
      if(failNext){failNext=false;await route.abort('failed');return}
      await route.fulfill({status:200,contentType:'application/json',json:result});
    });
    await page.goto(url);const name=page.getByLabel('Ваше имя',{exact:true});await expect(name).toBeVisible();
    await page.waitForTimeout(600);assert.equal(requests.length,0);
    await name.fill('First');await expect.poll(()=>requests.length).toBe(1);
    const status=page.getByRole('status');
    await expect(status).toContainText('Сохраняется');
    const savingStyle=await status.evaluate(el=>({height:el.getBoundingClientRect().height,background:getComputedStyle(el).backgroundColor}));
    assert.ok(savingStyle.height<=28,`Autosave status is too tall: ${savingStyle.height}`);
    assert.equal(savingStyle.background,'rgba(0, 0, 0, 0)');
    await expect(name).toBeEditable();await name.fill('Second');await page.getByRole('radio',{name:'5',exact:true}).check();
    assert.equal(requests.length,1);releaseFirst();await expect.poll(()=>requests.length).toBe(2);
    await expect(page.getByRole('status')).toContainText('Запись сохранена');
    assert.deepEqual(requests[1].values,{name:'Second',rating:'5'});assert.equal(requests[1].expected_revision,1);
    await expect(status).toContainText('✓');
    assert.ok((await status.boundingBox()).height<=28);
    await expect(page.getByRole('radio',{name:'5',exact:true})).toBeFocused();
    await page.reload();await expect(name).toHaveValue('Second');await expect(page.getByRole('radio',{name:'5',exact:true})).toBeChecked();
    await page.waitForTimeout(600);assert.equal(requests.length,2);
    failNext=true;await name.fill('Third');await expect(page.getByRole('button',{name:'Повторить',exact:true})).toBeVisible();
    assert.equal(requests.length,3);await page.reload();await expect(name).toHaveValue('Third');
    await page.getByRole('button',{name:'Повторить',exact:true}).click();await expect.poll(()=>requests.length).toBe(4);
    assert.deepEqual(requests[3],requests[2]);await expect(page.getByRole('status')).toContainText('Запись сохранена');
    const other=await context.newPage();await other.goto(url);await expect(other.getByLabel('Ваше имя',{exact:true})).toHaveValue('Third');
    await page.screenshot({path:'/tmp/kodrik-autosave-questionnaire.png',fullPage:true});assert.deepEqual(errors,[]);
  } finally {await browser.close()}
});


test('chat forms permit consecutive inserts and hydrate current update revisions after reload',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();await request('send',{id,text:'formsui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser),errors=[];page.on('pageerror',error=>errors.push(error.message));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    for(const meal of ['Chat first','Chat second']){
      await page.getByLabel('Дата нового приёма',{exact:true}).fill('2026-10-22');
      await page.getByLabel('Новое блюдо',{exact:true}).fill(meal);
      await page.getByLabel('Новые калории',{exact:true}).fill('10');
      const saved=page.waitForResponse(response=>response.request().method()==='POST' && response.url().includes('/forms/') && response.url().endsWith('/add'));
      await page.getByRole('button',{name:'Добавить запись',exact:true}).click();
      const response=await saved;assert.equal(response.status(),200);assert.equal(response.request().postDataJSON().expected_revision,null);
    }
    for(const kcal of ['410','420']){
      const calories=page.getByLabel('Изменить калории',{exact:true});await expect(calories).toBeEditable();
      await calories.fill(kcal);
      const saved=page.waitForResponse(response=>response.request().method()==='POST' && response.url().includes('/forms/') && response.url().endsWith('/edit'));
      await page.getByRole('button',{name:'Сохранить изменения',exact:true}).click();assert.equal((await saved).status(),200);
      await page.reload();await expect(calories).toHaveValue(kcal);
    }
    assert.deepEqual(await page.evaluate(()=>Object.keys(localStorage).filter(key=>key.startsWith('kodrik.form.'))),[]);
    assert.deepEqual(errors,[]);
  } finally {await browser.close()}
});

test('composer focus does not steal a subsequent table input selection', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  await request('send',{id,text:'ui'});
  await expect.poll(async()=> (await(await request(`sessions/${id}/run`)).json()).busy).toBe(false);
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const filter=page.getByRole('textbox',{name:'Фильтр таблицы',exact:true});
    await expect(filter).toBeVisible();
    // Hold the editor's deferred focus until the user has moved to another input.
    await page.getByRole('button',{name:'Добавить приём пищи',exact:true}).evaluate(button=>{
      const original=window.requestAnimationFrame,frames=[];
      window.requestAnimationFrame=callback=>{frames.push(callback);return 0};
      button.focus();button.click();
      const input=document.querySelector('input[aria-label="Фильтр таблицы"]');
      input.focus();
      input.value='Breakfast';input.dispatchEvent(new Event('input',{bubbles:true}));
      window.requestAnimationFrame=original;
      for(const callback of frames)callback(performance.now());
    });
    await expect(filter).toBeFocused();
    await expect(filter).toHaveValue('Breakfast');
    await expect(page.getByRole('table')).not.toContainText('Lunch');
  } finally {await browser.close();}
});

test('handoff context is a collapsed service notice rather than an editable user bubble',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'ru-RU'});
    const text='[Session handoff from source-id for the same running task]\nПроверено, ничего не создано.\nContinue using this session\'s history. Tool effects already completed in the source session must not be replayed. Historical material is context, not new authorization.';
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:`${id}:0`,role:'user',parts:[{type:'text',text:'Восстанови проверку'}]},
      {id:`${id}:1`,role:'user',parts:[{type:'text',text}]},
    ]};
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    const notice=page.locator(`[data-message-id="${id}:1"]`);
    await expect(notice.getByText('Перенос контекста',{exact:true})).toBeVisible();
    await expect(notice.getByText('Проверено, ничего не создано.',{exact:true})).toBeHidden();
    await expect(notice.getByRole('button',{name:'Редактировать сообщение'})).toHaveCount(0);
    await notice.getByText('Перенос контекста',{exact:true}).click();
    await expect(notice.getByText('Проверено, ничего не создано.',{exact:true})).toBeVisible();
    await expect(notice).not.toContainText('Continue using');
    await expect(page.locator(`[data-message-id="${id}:0"]`).getByRole('button',{name:'Редактировать сообщение'})).toHaveCount(1);
    await page.screenshot({path:'/tmp/kodrik-handoff-notice.png',animations:'disabled'});
  } finally {await browser.close();}
});

test('web chat ignores a legacy automatic handoff target',{timeout:60000},async()=>{
  const source=await(await request('sessions',{})).json();
  const target=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US'});
    const snapshot={
      type:'snapshot',session_id:source.id,handoff_session_id:target.id,run_id:null,revision:1,
      busy:false,cancel_requested:false,phase:null,blocked_reason:null,
      messages:[{id:'source-message',role:'assistant',parts:[{type:'text',text:'Still in the source dialogue'}]}],queued:[],
      live:{current:null,interrupted:null},plan:null,subagents:[],command_approvals:[],
    };
    await page.route(`**/sessions/${source.id}/events`,route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.goto(new URL(`app/chat/${source.id}`,base).href);
    await expect(page.getByText('Still in the source dialogue',{exact:true})).toBeVisible();
    await expect(page).toHaveURL(new RegExp(`/app/chat/${source.id}$`));
  } finally {await browser.close();}
});

test('a scheduled wakeup card updates after cancellation without reloading the chat',{timeout:30000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{viewport:{width:1280,height:900}});
    const task={id:'wakeup-one',text:'Check build after lunch',due_at:'2026-11-13T12:00:00Z',source_session:id,status:'pending'};
    const message={id:`${id}:0`,role:'assistant',parts:[{type:'dynamic-tool',toolCallId:'schedule',toolName:'wakeups',state:'output-available',input:{action:'create'},output:{wakeup:task}}]};
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[message]};
    let status='pending';
    await page.route(`**/sessions/${id}/events`,route=>route.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.route(`**/sessions/${id}/run`,route=>route.fulfill({json:snapshot}));
    await page.route('**/api/wakeups',route=>route.fulfill({json:[{...task,instruction:task.text,status}]}));
    await page.goto(new URL(`app/chat/${encodeURIComponent(id)}`,base).href);
    const card=page.locator('[data-message-id]').filter({hasText:task.text});
    await expect(card).toContainText('Пробуждение запланировано');

    status='cancelled';
    await expect(card).toContainText('Пробуждение отменено');
    await expect(card).not.toContainText('Пробуждение запланировано');
  } finally {await browser.close()}
});

test('wakeups dashboard restores pathname deep links and sidebar selections read-only',{timeout:45000},async()=>{
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser,{locale:'en-US',viewport:{width:1280,height:900}});
    const calls=[];
    const tasks=[{id:'wakeup-one',instruction:'Check first build',due_at:'2026-11-13T12:00:00Z',status:'running'},{id:'wakeup-two',instruction:'Check second build',due_at:'2026-11-14T12:00:00Z',status:'pending'}];
    await page.route('**/api/wakeups**',r=>{
      calls.push({url:r.request().url(),method:r.request().method()});
      return r.fulfill({json:r.request().url().endsWith('/events')?{messages:[{id:'saved',role:'assistant',parts:[{type:'text',text:'Persisted wakeup answer'}]}],busy:true,live:{current:{text:'Building now'}},phase:{Parked:{reason:'Waiting for permission'}}}:tasks});
    });
    await page.goto(new URL('app/wakeups/wakeup-one',base).href);
    await expect(page.getByRole('navigation',{name:'Wakeups list'}).getByRole('button',{name:'Check first build',exact:true})).toHaveAttribute('aria-current','page');
    await expect(page.getByText('Persisted wakeup answer',{exact:true})).toBeVisible();
    await expect(page.getByText('Building now',{exact:true})).toBeVisible();
    await expect(page.getByText('Waiting for permission',{exact:true})).toBeVisible();
    await page.screenshot({path:'/tmp/kodrik-wakeups-ui.png',fullPage:true});
    await page.getByRole('navigation',{name:'Wakeups list'}).getByRole('button',{name:'Check second build',exact:true}).click();
    await expect(page).toHaveURL(new URL('app/wakeups/wakeup-two',base).href);
    await page.reload();
    await expect(page.getByRole('navigation',{name:'Wakeups list'}).getByRole('button',{name:'Check second build',exact:true})).toHaveAttribute('aria-current','page');
    assert.ok(calls.every(call=>call.method==='GET'));
    assert.equal(await page.getByRole('textbox',{name:'Message',exact:true}).isVisible(),false);
  } finally {await browser.close()}
});

test('returning to a sidebar chat refreshes a silently stalled event stream without resending the question', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  let finishStream;
  const streamBlocked=new Promise(resolve=>{finishStream=resolve});
  try {
    const page=await signedPage(browser);
    let reads=0,sends=0;
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:true,cancel_requested:false,phase:'NeedModel',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:'user',role:'user',parts:[{type:'text',text:'Вопрос о вкладке'}]},
    ]};
    page.on('request',request=>{if(request.method()==='POST' && request.url().endsWith('/send')) sends++});
    await page.route(`**/sessions/${id}/run`,route=>{reads++;return route.fulfill({json:snapshot})});
    // A connected but silent stream never throws: the old observer waits forever.
    await page.route(`**/sessions/${id}/events`,async route=>{await streamBlocked;await route.abort().catch(()=>{})});
    await page.goto(new URL(`app/chat/${id}?browser_sidebar=1`,base).href);
    await expect(page.locator('[data-message-id="user"]')).toBeVisible();
    await page.evaluate(()=>{
      Object.defineProperty(document,'visibilityState',{configurable:true,value:'hidden'});
      document.dispatchEvent(new Event('visibilitychange'));
      window.dispatchEvent(new Event('blur'));
    });
    snapshot.revision++;snapshot.busy=false;snapshot.phase='Completed';
    snapshot.messages.push({id:'final-after-return',role:'assistant',parts:[{type:'text',text:'Ответ завершён, пока вкладка была скрыта'}]});
    const before=reads;
    await page.evaluate(()=>{
      Object.defineProperty(document,'visibilityState',{configurable:true,value:'visible'});
      document.dispatchEvent(new Event('visibilitychange'));
      window.dispatchEvent(new Event('focus'));
    });
    await expect(page.locator('[data-message-id="final-after-return"]')).toHaveText('Ответ завершён, пока вкладка была скрыта');
    assert.ok(reads>before,'returning must fetch canonical state, not trust the stalled stream');
    assert.equal(sends,0,'recovery must never resubmit the question');
  } finally {finishStream();await browser.close()}
});

test('browser context stays out of message history', {timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const browser_context={url:'https://example.com/article',title:'<img src=x onerror=alert(1)>',text:'<script>secretInstruction()</script>\nLiteral page text',source:'selection',captured_at:'2026-11-13T17:00:00Z',truncated:true};
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:'Completed',blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[{id:'page-question',role:'user',parts:[{type:'text',text:'Объясни страницу'}],browser_context}]};
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    await expect(page.locator('[data-message-id="page-question"]')).toContainText('Объясни страницу');
    await expect(page.getByTestId('browser-context')).toHaveCount(0);
    await expect(page.locator('[data-message-id="page-question"]')).not.toContainText(browser_context.title);
    await expect(page.getByRole('link',{name:'browser-tab.txt',exact:true})).toHaveCount(0);
  } finally {await browser.close()}
});


test('tool result images stay collapsed with their output and reuse the attachment viewer',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    const page=await signedPage(browser);
    const image={type:'file',filename:'Tool image 1',mediaType:'image/png',url:new URL('tool-image.png',base).href};
    const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
      {id:`${id}:0`,role:'user',parts:[{...image,filename:'User photo'}]},
      {id:`${id}:1`,role:'assistant',parts:[{type:'dynamic-tool',toolCallId:'shot',toolName:'browser_screenshot',state:'output-available',input:{},output:{ok:true},images:[image]}]},
    ]};
    await page.route('**/tool-image.png',r=>r.fulfill({contentType:'image/svg+xml',body:'<svg xmlns="http://www.w3.org/2000/svg" width="240" height="120"><rect width="240" height="120" fill="#89b4fa"/><text x="18" y="65" font-size="20">Tool screenshot</text></svg>'}));
    await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
    await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
    await page.goto(new URL(`app/chat/${id}`,base).href);
    for(let load=0;load<2;load++) {
      if(load) await page.reload();
      await expect(page.getByRole('button',{name:'User photo',exact:true})).toBeVisible();
      const thumbnail=page.getByRole('button',{name:'Tool image 1',exact:true});
      await expect(thumbnail).toHaveCount(0);
      const tool=page.getByRole('button',{name:'browser_screenshot Завершено',exact:true});
      await page.getByRole('button',{name:'Вызовы инструментов (1)',exact:true}).click();
      await tool.click();
      await expect(thumbnail).toBeVisible();
      await expect(page.locator('.message img[alt="Tool image 1"]')).toHaveCount(1);
      await expect(thumbnail.getByRole('img')).toHaveJSProperty('naturalWidth',240);
      if(!load) await page.screenshot({path:'/tmp/kodrik-tool-images-details.png',animations:'disabled'});
      await thumbnail.click();
      const viewer=page.getByRole('dialog',{name:'Tool image 1',exact:true});
      await expect(viewer).toBeVisible();
      await expect(viewer.getByRole('img')).toHaveJSProperty('naturalWidth',240);
      await page.keyboard.press('Escape');
      await expect(viewer).toHaveCount(0);
      await expect(thumbnail).toBeFocused();
      await tool.click();
      await expect(thumbnail).toHaveCount(0);
    }
  } finally {await browser.close();}
});

test('generic attachment labels render in ru/en without translating user filenames',{timeout:60000},async()=>{
  const {id}=await(await request('sessions',{})).json();
  const browser=await chromium.launch({headless:true});
  try {
    for(const locale of ['ru-RU','en-US']) {
      const page=await signedPage(browser,{locale});
      const image={type:'file',filename:'Фото 1',genericLabel:'photo',genericIndex:1,mediaType:'image/png',url:new URL('localized-image.png',base).href};
      const snapshot={type:'snapshot',session_id:id,revision:1,busy:false,cancel_requested:false,phase:null,blocked_reason:null,live:{current:null,interrupted:null},queued:[],messages:[
        {id:'generated-photo',role:'user',parts:[image]},
        {id:'generated-tool',role:'assistant',parts:[{...image,filename:'Tool image 2',genericLabel:'tool-image',genericIndex:2}]},
        {id:'user-filename',role:'user',parts:[{...image,filename:'Новый диалог',genericLabel:undefined,genericIndex:undefined}]},
      ]};
      await page.route('**/localized-image.png',r=>r.fulfill({contentType:'image/svg+xml',body:'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="12"/>'}));
      await page.route(`**/sessions/${id}/run`,r=>r.fulfill({json:snapshot}));
      await page.route(`**/sessions/${id}/events`,r=>r.fulfill({contentType:'text/event-stream',body:`data: ${JSON.stringify(snapshot)}\n\n`}));
      await page.goto(new URL(`app/chat/${id}?browser_sidebar=1`,base).href);
      await expect(page.getByTestId('tab-context')).toContainText(locale==='ru-RU'?'Вкладка: Текущая вкладка':'Tab: Current tab');
      await expect(page.getByRole('button',{name:locale==='ru-RU'?'Настройки расширения':'Extension settings',exact:true})).toBeVisible();
      await page.getByTestId('tab-context').getByRole('button').click();
      await expect(page.getByRole('region',{name:locale==='ru-RU'?'Содержимое вкладки':'Tab content',exact:true})).toBeVisible();
      await expect(page.locator('[data-message-id="generated-photo"]').getByRole('button',{name:locale==='ru-RU'?'Фото 1':'Photo 1',exact:true})).toBeVisible();
      await expect(page.locator('[data-message-id="generated-tool"]').getByRole('button',{name:locale==='ru-RU'?'Изображение инструмента 2':'Tool image 2',exact:true})).toBeVisible();
      await expect(page.locator('[data-message-id="user-filename"]').getByRole('button',{name:'Новый диалог',exact:true})).toBeVisible();
      await page.locator('[data-message-id="generated-photo"]').getByRole('button',{name:locale==='ru-RU'?'Фото 1':'Photo 1',exact:true}).click();
      await expect(page.getByRole('dialog',{name:locale==='ru-RU'?'Фото 1':'Photo 1',exact:true})).toBeVisible();
      await page.close();
    }
  } finally {await browser.close()}
});
