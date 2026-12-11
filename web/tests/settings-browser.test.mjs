import {test} from 'node:test'
import assert from 'node:assert/strict'
import {expect} from '@playwright/test'
import {componentPage} from './devices.test.mjs'

const values={web:{enabled:true,listen:'0.0.0.0:8080',trusted_proxies:[],base_url:null,max_event_streams_per_user:4},companion:{learning_enabled:true,proactive_enabled:true,interface:null,chat_id:null,timezone:'Europe/Moscow',proactive_hour:12,quiet_start:22,quiet_end:9},sessions:{restart_limit:5,compact_threshold_tokens:250000,compact_background_margin_tokens:50000},research:{searxng_url:null,degoog_url:null,obscura_path:'obscura'},provider:{main:{type:'openai',api_key:'secret-key',model:'test',api_base:null,future:'keep'}},gateway:{main:{type:'telegram',token:'secret-token',stream:true}},mcp:{},future:{keep:true}}

test('mobile settings separates gateway actions and keeps configuration edits across areas',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let reads=0
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>{reads++;return r.fulfill({json:{values,revision:'r1'}})})
  await page.setViewportSize({width:390,height:844})
  await mount()
  const area=page.getByLabel('Settings area',{exact:true})
  const reveal=page.getByRole('button',{name:'Reveal full configuration'})
  const restart=page.getByRole('button',{name:'Restart gateway',exact:true})
  await expect(reveal).toBeVisible()
  await expect(restart).toBeHidden()
  await area.selectOption('gateway')
  await expect(restart).toBeEnabled()
  await expect(reveal).toBeHidden()
  assert.equal(reads,0)
  await area.selectOption('config')
  await reveal.click()
  await page.locator('summary').filter({hasText:'main'}).click()
  const model=page.getByLabel('provider.main.model',{exact:true})
  await model.fill('pending-model')
  await area.selectOption('gateway')
  await expect(restart).toBeDisabled()
  await area.selectOption('config')
  await expect(model).toHaveValue('pending-model')
  await expect(page.getByRole('button',{name:'Save configuration',exact:true})).toBeEnabled()
  assert.equal(reads,1)
 } finally {await browser.close()}
})

test('settings saves a model profile separately from legacy provider settings',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let saved
  const original={...values,model:{}}
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>{
   if(r.request().method()==='PUT') {saved=r.request().postDataJSON();return r.fulfill({json:{values:saved.values,revision:'r2'}})}
   return r.fulfill({json:{values:original,revision:'r1'}})
  })
  await mount();await page.getByRole('button',{name:'Reveal full configuration'}).click()
  const role=page.getByLabel('model name',{exact:true})
  const add=page.getByRole('button',{name:'Add Model profile',exact:true})
  await role.fill('not-a-role')
  await expect(add).toBeDisabled()
  await role.fill('deep')
  await add.click()
  await page.getByLabel('model.deep.provider',{exact:true}).fill('main')
  await page.getByLabel('model.deep.model',{exact:true}).fill('vendor/model-v2')
  await page.getByLabel('model.deep.reasoning_effort',{exact:true}).fill('minimal')
  const profile=page.getByRole('group',{name:'deep',exact:true})
  await profile.getByText('Advanced settings',{exact:true}).click()
  await profile.getByRole('checkbox',{name:'Enable Token prices',exact:true}).check()
  await page.getByLabel('model.deep.rates.input_usd_per_million',{exact:true}).fill('0.125')
  await page.getByRole('button',{name:'Save configuration',exact:true}).click()
  await expect.poll(()=>saved?.values.model).toEqual({deep:{provider:'main',model:'vendor/model-v2',reasoning_effort:'minimal',rates:{input_usd_per_million:0.125}}})
  assert.deepEqual(saved.values.provider,original.provider)
 } finally {await browser.close()}
})

test('associative memory settings mask the optional key and save edits',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let saved
  const original={...values,associative_memory:{enabled:false,base_url:'http://127.0.0.1:8091/v1',model:'qwen3-embedding-0.6b',shadow_followup:true}}
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>{
   if(r.request().method()==='PUT') {saved=r.request().postDataJSON();return r.fulfill({json:{values:saved.values,revision:'r2'}})}
   return r.fulfill({json:{values:original,revision:'r1'}})
  })
  await page.setViewportSize({width:390,height:844})
  await mount();await page.getByRole('button',{name:'Reveal full configuration'}).click()
  await page.getByRole('combobox',{name:'Settings sections',exact:true}).selectOption('associative_memory')
  const group=page.getByRole('group',{name:'Associative memory',exact:true})
  const key=group.getByLabel('associative_memory.api_key',{exact:true})
  await expect(key).toHaveAttribute('type','password')
  await expect(key).toHaveValue('')
  await key.fill('memory-key-fixture')
  await key.clear()
  await group.getByRole('checkbox',{name:'Enabled',exact:true}).check()
  await group.getByRole('checkbox',{name:'Shadow follow-up',exact:true}).uncheck()
  await group.getByLabel('associative_memory.base_url',{exact:true}).fill('https://[::1]:8091/v1')
  await group.getByLabel('associative_memory.model',{exact:true}).fill('custom-embedding')
  await page.getByRole('button',{name:'Save configuration',exact:true}).click()
  await expect.poll(()=>saved?.values.associative_memory).toEqual({enabled:true,base_url:'https://[::1]:8091/v1',model:'custom-embedding',shadow_followup:false,api_key:null})
 } finally {await browser.close()}
})

test('sections keep edits and unknown values, keys are optional, and saving includes hidden sections',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let saved
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>{
   if(r.request().method()==='PUT') {saved=r.request().postDataJSON();return r.fulfill({json:{values:saved.values,revision:'r2'}})}
   return r.fulfill({json:{values,revision:'r1'}})
  })
  await page.setViewportSize({width:1200,height:900})
  await mount();await page.getByRole('button',{name:'Reveal full configuration'}).click()
  await page.locator('summary').filter({hasText:'main'}).click()
  await expect(page.getByLabel('provider.main.api_key',{exact:true})).toHaveAttribute('type','password')
  await page.getByLabel('provider.main.model',{exact:true}).fill('new-model')
  await page.getByRole('button',{name:'Web server',exact:true}).click()
  await expect(page.getByLabel('provider.main.model',{exact:true})).toHaveCount(0)
  await page.getByLabel('web.max_event_streams_per_user',{exact:true}).fill('12')
  await expect(page.locator('span.font-mono').filter({hasText:'web.max_event_streams_per_user'})).toHaveCount(0)
  await page.getByLabel('Show configuration keys',{exact:true}).check()
  await expect(page.locator('span.font-mono').filter({hasText:'web.max_event_streams_per_user'})).toBeVisible()
  await page.getByText('Advanced settings',{exact:true}).click()
  await page.getByLabel('web.listen',{exact:true}).fill('127.0.0.1:9999')
  await page.getByRole('button',{name:'Models',exact:true}).click()
  await page.locator('summary').filter({hasText:'main'}).click()
  await expect(page.getByLabel('provider.main.model',{exact:true})).toHaveValue('new-model')
  const area=page.getByLabel('Settings area',{exact:true})
  await area.selectOption('gateway')
  await expect(page.getByRole('button',{name:'Restart gateway',exact:true})).toBeDisabled()
  await area.selectOption('config')
  await page.getByRole('button',{name:'Save configuration',exact:true}).click()
  await area.selectOption('gateway')
  await expect(page.getByRole('button',{name:'Restart gateway',exact:true})).toBeEnabled()
  assert.equal(saved.revision,'r1');assert.equal(saved.values.web.max_event_streams_per_user,12)
  assert.equal(saved.values.web.listen,'127.0.0.1:9999')
  assert.equal(saved.values.provider.main.model,'new-model')
  assert.equal(saved.values.provider.main.future,'keep');assert.deepEqual(saved.values.future,{keep:true})
  await page.setViewportSize({width:390,height:844})
  await area.selectOption('config')
  await page.getByRole('combobox',{name:'Settings sections',exact:true}).selectOption('research')
  await expect(page.getByLabel('research.degoog_url',{exact:true})).toBeVisible()
  assert.equal(await page.evaluate(()=>document.documentElement.scrollWidth>innerWidth),false)
 } finally {await browser.close()}
})

test('conflict retains edits, reload requires discard, and validation is plain text',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let failure=409,reads=0
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>{
   if(r.request().method()==='PUT') return r.fulfill({status:failure,json:{error:'<img src=x onerror=alert(1)>'}})
   reads++;return r.fulfill({json:{values,revision:'r1'}})
  })
  await page.setViewportSize({width:1200,height:900})
  await mount();await page.getByRole('button',{name:'Reveal full configuration'}).click()
  await page.locator('summary').filter({hasText:'main'}).click()
  const model=page.getByLabel('provider.main.model',{exact:true})
  await model.fill('changed')
  await page.getByRole('button',{name:'Save configuration',exact:true}).click()
  await expect(page.getByRole('alert')).toContainText(/changed|измен/)
  await expect(model).toHaveValue('changed')
  page.once('dialog',d=>d.dismiss())
  await page.getByRole('button',{name:'Reload from server',exact:true}).click();assert.equal(reads,1)
  failure=422
  await page.getByRole('button',{name:'Save configuration',exact:true}).click()
  await expect(page.getByRole('alert')).toHaveText('<img src=x onerror=alert(1)>')
  assert.equal(await page.locator('img').count(),0)
  page.once('dialog',d=>d.accept())
  await page.getByRole('button',{name:'Reload from server',exact:true}).click()
  await page.locator('summary').filter({hasText:'main'}).click()
  await expect(model).toHaveValue('test')
  await page.getByLabel('Settings area',{exact:true}).selectOption('gateway')
  await expect(page.getByRole('button',{name:'Restart gateway',exact:true})).toBeEnabled()
 } finally {await browser.close()}
})


test('field labels switch between English and Russian without changing input values',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>r.fulfill({json:{values,revision:'r1'}}))
  await page.setViewportSize({width:1200,height:900})
  await mount();await page.getByRole('button',{name:'Reveal full configuration'}).click()
  await page.getByRole('button',{name:'Web server',exact:true}).click()
  await expect(page.getByLabel('web.max_event_streams_per_user',{exact:true}).locator('..')).toContainText('Live connections per user')
  await page.getByLabel('web.max_event_streams_per_user',{exact:true}).fill('12')
  await page.evaluate(()=>{
   Object.defineProperty(navigator,'language',{configurable:true,value:'ru-RU'})
   window.dispatchEvent(new Event('languagechange'))
  })
  await expect(page.getByLabel('web.max_event_streams_per_user',{exact:true}).locator('..')).toContainText('Подключения на пользователя')
  await expect(page.getByRole('button',{name:'Модели',exact:true})).toBeVisible()
  await expect(page.getByLabel('web.max_event_streams_per_user',{exact:true})).toHaveValue('12')
  await expect(page.getByRole('checkbox',{name:'Включено',exact:true})).toBeChecked()
 } finally {await browser.close()}
})

test('settings switches the search backend without clearing either URL',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let saved
  const research={...values.research,backend:'searxng',searxng_url:'https://search.example/',degoog_url:'http://localhost:4444/'}
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/form',r=>{
   if(r.request().method()==='PUT') {saved=r.request().postDataJSON();return r.fulfill({json:{values:saved.values,revision:'r2'}})}
   return r.fulfill({json:{values:{...values,research},revision:'r1'}})
  })
  await page.setViewportSize({width:390,height:844})
  await mount();await page.getByRole('button',{name:'Reveal full configuration'}).click()
  await page.getByRole('combobox',{name:'Settings sections',exact:true}).selectOption('research')
  const backend=page.getByRole('combobox',{name:'research.backend',exact:true})
  await expect(backend).toHaveValue('searxng')
  await backend.selectOption({label:'Default model provider'})
  await page.getByRole('button',{name:'Save configuration',exact:true}).click()
  await expect.poll(()=>saved?.values.research).toEqual({...research,backend:'provider'})
 } finally {await browser.close()}
})
