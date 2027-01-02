import {test} from 'node:test'
import assert from 'node:assert/strict'
import {createRequire} from 'node:module'
import {readFile} from 'node:fs/promises'
const {chromium,webkit}=createRequire(new URL('../web/package.json',import.meta.url))('playwright')

for(const engine of [chromium,webkit])test(`steady upper-right gaze and multiline hover (${engine.name()})`,async t=>{
  const browser=await engine.launch(engine===chromium?{channel:'chrome'}:{})
  t.after(()=>browser.close())
  const page=await browser.newPage({viewport:{width:375,height:760}})
  const html=await readFile(new URL('./web/index.html',import.meta.url),'utf8')
  await page.route('http://localhost/**',route=>{
    const path=new URL(route.request().url()).pathname
    if(path==='/')return route.fulfill({contentType:'text/html',body:html.replace('<html ','<html data-horizon ')})
    if(path==='/i18n.js')return route.fulfill({path:new URL('./web/i18n.js',import.meta.url).pathname})
    if(path==='/start.js')return route.fulfill({path:new URL('./web/start.js',import.meta.url).pathname})
    const body=path==='/portable.js'?`export function start(){
      document.body.append(document.createElement('canvas'))
      window.ready({place(l,t,x,y,open,visible,happy,mood){window.eye=[x,y];window.mood=mood}})
    }`:`export function mount({rows}){
      document.body.classList.add('unified')
      rows.innerHTML='<div class="assistant speaker" style="width:260px;white-space:pre-wrap;font:16px monospace"></div>'
    }`
    return route.fulfill({contentType:'text/javascript',body})
  })
  await page.goto('http://localhost/')
  await page.waitForSelector('.speaker',{state:'attached',timeout:3000})
  const gap=await page.locator('.speaker').evaluate(row=>{
    row.classList.add('markdown')
    row.style.lineHeight='1.55'
    row.innerHTML='<span data-emotion="happy">first line of a long phrase continuing here</span>'
    const [a,b]=row.firstChild.getClientRects()
    return {x:a.left+10,y:(a.bottom+b.top)/2}
  })
  await page.mouse.move(gap.x,gap.y-8)
  await page.mouse.move(gap.x,gap.y)
  const between=await page.evaluate(()=>window.mood)
  const update=text=>page.locator('.speaker').evaluate((row,text)=>{
    row.textContent=text
    dispatchEvent(new CustomEvent('horizon-state',{detail:'working'}))
  },text)
  await update('one two three four x')
  await page.waitForTimeout(900)
  const before=await page.evaluate(()=>window.eye)
  await update('one two three four x\nx')
  await page.waitForTimeout(900)
  const after=await page.evaluate(()=>window.eye)
  t.diagnostic(JSON.stringify({between,before,after}))
  assert.equal(between,'happy')
  assert.ok(before[0]>0 && before[1]<0)
  assert.deepEqual(after,before)
  const moods=await page.evaluate(async()=>{
    const cue=detail=>window.dispatchEvent(new CustomEvent('horizon-emotion',{detail}))
    const wait=ms=>new Promise(resolve=>setTimeout(resolve,ms))
    cue('happy')
    await wait(1000)
    cue('worried')
    await wait(1200)
    const replacement=window.mood
    await wait(1000)
    const streaming=window.mood
    window.dispatchEvent(new CustomEvent('horizon-state',{detail:'done'}))
    await wait(1750)
    const held=window.mood
    await wait(400)
    return [replacement,streaming,held,window.mood]
  })
  await page.locator('.speaker').evaluate(el=>el.innerHTML='<span data-emotion="happy">one</span> <span data-emotion="worried">two</span>')
  await page.getByText('one',{exact:true}).hover()
  assert.equal(await page.evaluate(()=>window.mood),'happy')
  await page.getByText('two',{exact:true}).hover()
  assert.equal(await page.evaluate(()=>window.mood),'worried')
  await page.mouse.move(1,1)
  assert.equal(await page.evaluate(()=>window.mood),'idle')
  await page.evaluate(()=>{
    dispatchEvent(new CustomEvent('horizon-state',{detail:'working'}))
    dispatchEvent(new CustomEvent('horizon-emotion',{detail:'surprised'}))
  })
  await page.getByText('one',{exact:true}).hover()
  assert.equal(await page.evaluate(()=>window.mood),'surprised')
  assert.deepEqual(moods,['worried','worried','worried','idle'],'only completion starts the two-second hold')
})
