import {test} from 'node:test'
import assert from 'node:assert/strict'
import {expect} from '@playwright/test'
import {componentPage} from './devices.test.mjs'

const skills=[{name:'search',description:'Search documentation'},{name:'notes',description:'<img src=x>'}]

test('owner Skills saves explicit selections, preserves unavailable names, and distinguishes none from all',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true})
 try {
  let document={skills,selected:['search','legacy'],revision:'r1'},reads=0
  const writes=[]
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/nested/api/config/skills',r=>{
   if(r.request().method()==='PUT') {
    const body=r.request().postDataJSON();writes.push(body)
    document={skills,selected:body.selected,revision:`r${writes.length+1}`}
   } else {reads++}
   return r.fulfill({json:document})
  })
  await mount()
  const area=page.getByLabel('Settings area',{exact:true})
  assert.equal(reads,0)
  await area.selectOption('skills')
  const section=page.getByRole('region',{name:'Skills',exact:true})
  const search=section.getByRole('checkbox',{name:'search',exact:true})
  const all=section.getByRole('checkbox',{name:'Use all skills, including new ones'})
  const save=section.getByRole('button',{name:'Save skills'})
  await expect(search).toBeChecked()
  await expect(section.getByText('Search documentation')).toBeVisible()
  await expect(section.getByText('<img src=x>',{exact:true})).toBeVisible()
  await expect(section.locator('img')).toHaveCount(0)
  await search.uncheck()
  await area.selectOption('gateway')
  await expect(page.getByRole('button',{name:'Restart gateway',exact:true})).toBeDisabled()
  await area.selectOption('skills')
  await expect(search).not.toBeChecked()
  await save.click()
  await expect(section.getByText('Skills saved. Changes apply to new sessions.')).toBeVisible()
  await section.getByRole('button',{name:'Remove legacy'}).click()
  await save.click()
  await expect(section.getByText('Skills saved. Changes apply to new sessions.')).toBeVisible()
  await all.check()
  await expect(search).toBeChecked()
  await expect(search).toBeDisabled()
  await save.click()
  await expect(section.getByText('Skills saved. Changes apply to new sessions.')).toBeVisible()
  assert.deepEqual(writes,[{selected:['legacy'],revision:'r1'},{selected:[],revision:'r2'},{selected:null,revision:'r3'}])
  assert.equal(reads,1)
 } finally {await browser.close()}
})

test('Skills shows loading and retries errors, then keeps stale edits until confirmed reload',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:true,area:'skills'},'ru')
 let releaseRead
 const firstRead=new Promise(resolve=>{releaseRead=resolve})
 try {
  let reads=0,writes=0
  await page.route('**/api/gateway',r=>r.fulfill({json:{instance_id:'old',pid:1,restart_available:true}}))
  await page.route('**/api/config/skills',async r=>{
   if(r.request().method()==='PUT') {writes++;return r.fulfill({status:409,json:{error:'stale'}})}
   if(++reads===1) {await firstRead;return r.fulfill({status:500,json:{}})}
   return r.fulfill({json:{skills,selected:reads===2?null:['notes'],revision:`r${reads}`}})
  })
  await mount()
  const section=page.getByRole('region',{name:'Навыки',exact:true})
  await expect(section.getByText('Загрузка навыков…')).toBeVisible()
  releaseRead()
  await expect(section.getByRole('alert')).toContainText('500')
  await section.getByRole('button',{name:'Повторить загрузку'}).click()
  const all=section.getByRole('checkbox',{name:'Использовать все навыки, включая новые'})
  const search=section.getByRole('checkbox',{name:'search',exact:true})
  const save=section.getByRole('button',{name:'Сохранить навыки'})
  await expect(all).toBeChecked()
  await all.uncheck()
  await search.uncheck()
  await save.click()
  await expect(section.getByRole('alert')).toContainText('Навыки изменились на сервере.')
  await expect(search).not.toBeChecked()
  await expect(save).toBeDisabled()
  const reload=section.getByRole('button',{name:'Загрузить с сервера'})
  page.once('dialog',d=>d.dismiss())
  await reload.click()
  await expect(section.getByRole('alert')).toBeVisible()
  assert.equal(reads,2)
  page.once('dialog',d=>d.accept())
  await reload.click()
  await expect(section.getByText('Нет несохранённых изменений.')).toBeVisible()
  await expect(search).not.toBeChecked()
  await expect(section.getByRole('checkbox',{name:'notes',exact:true})).toBeChecked()
  await expect(section.getByRole('alert')).toHaveCount(0)
  assert.equal(reads,3)
  assert.equal(writes,1)
 } finally {releaseRead();await browser.close()}
})

test('guests cannot open or load Skills',async()=>{
 const {page,browser,mount}=await componentPage('SettingsPage',{owner:false,area:'skills'})
 try {
  let requests=0
  await page.route('**/api/config/skills',r=>{requests++;return r.fulfill({status:403})})
  await mount()
  await expect(page.getByRole('alert')).toContainText('Settings are available to the owner only.')
  await expect(page.getByRole('region',{name:'Skills',exact:true})).toHaveCount(0)
  assert.equal(requests,0)
 } finally {await browser.close()}
})
