// Run via test-gateway.py --unified. Only the ephemeral fixture token crosses stdin.
import {createRequire} from 'node:module'
import {readFileSync} from 'node:fs'
import assert from 'node:assert/strict'
const {chromium,webkit}=createRequire(new URL('../web/package.json',import.meta.url))('playwright')
const [origin,port]=process.argv.slice(2)
assert.match(origin,/^http:\/\/127\.0\.0\.1:\d+$/)
assert.match(port,/^\d+$/)
const token=readFileSync(0,'utf8')
const hosted=process.argv.includes('--hosted')
const url=origin+(hosted?'/horizon':'/?horizon=unified')
const browser=process.argv.includes('--webkit')?await webkit.launch():await chromium.launch({channel:'chrome'})
try {
  const page=await browser.newPage({viewport:{width:375,height:760}})
  page.setDefaultTimeout(12000)
  const errors=[]
  page.on('pageerror',e=>errors.push(e.message))
  let posts=0
  if(hosted){
    if(process.argv.includes('--webkit'))await page.addInitScript(()=>Object.defineProperty(navigator,'userAgent',{value:'Mozilla/5.0 (iPhone) AppleWebKit/605.1.15 Mobile/15E148 Safari/604.1'}))
    // Offline emulation may leave an already-open localhost socket alive.
    await page.addInitScript(()=>{
      const original=window.fetch
      const cut=new AbortController()
      window.cutStream=()=>cut.abort()
      window.fetch=(url,options)=>{
        if(String(url).endsWith('/events') && !cut.signal.aborted)
          options={...options,signal:AbortSignal.any([options.signal,cut.signal])}
        return original(url,options)
      }
    })
    await page.goto(url)
    assert.equal(new URL(page.url()).pathname,'/auth/login')
    await page.context().addCookies([{url:origin,name:'kodrik_web_session',value:token,httpOnly:true}])
    page.on('request',req=>{if(req.url().endsWith('/horizon/messages'))posts++})
  }else await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url())
    if(url.origin!==origin) return route.abort()
    if(url.pathname==='/app/chat') return route.fulfill({contentType:'text/html',body:'Legacy destination'})
    if(url.pathname==='/horizon.js') return route.fulfill({path:new URL('./target/site/horizon.js',import.meta.url).pathname,contentType:'text/javascript'})
    if(!/^\/api\/chat\/horizon(\/(feed|messages|read))?$/.test(url.pathname)) return route.continue()
    if(url.pathname.endsWith('/messages')) posts++
    url.port=port
    const response=await route.fetch({url:url.href,headers:{...req.headers(),cookie:`kodrik_web_session=${token}`,origin},maxRedirects:0})
    if(!response.ok()) errors.push(`${url.pathname}: ${response.status()}`)
    await route.fulfill({response})
  })
  await page.goto(url)
  await page.getByText('Включить Горизонт').click()
  const msg=page.locator('#msg'), text='Synthetic Horizon greeting'
  await msg.fill('   ')
  assert.ok(await page.locator('#send').isHidden(),'hide empty send')
  await msg.fill(text)
  assert.ok(await page.locator('#send').isVisible())
  let start,connected
  page.on('request',req=>{
    if(req.url().endsWith('/horizon/messages')) start=Date.now()
    if(req.url().endsWith('/events')) connected??=Date.now()-start
  })
  const ack=page.waitForResponse(r=>r.url().endsWith('/horizon/messages'))
  await page.evaluate(()=>{
    window.steps=[]
    let previous
    function measure(){
      const me=document.querySelector('article .me'), reply=document.querySelector('article .speaker')
      if(me && reply){
        const top=me.getBoundingClientRect().top
        if(previous!==undefined && previous!==top)window.steps.push(Math.round((top-previous)*10)/10)
        previous=top
      }
      if(!reply?.querySelector('time')) requestAnimationFrame(measure)
    }
    requestAnimationFrame(measure)
    window.sawThought=false
    new MutationObserver(()=>{
      if(window.sawThought)return
      const node=document.querySelector('article .assistant:has(.thought i)')
      if(!node)return
      window.sawThought=node
      const bubble=node.getBoundingClientRect(), dot=node.querySelector('.thought i:nth-child(2)').getBoundingClientRect()
      window.centered=Math.abs(dot.left+dot.width/2-bubble.left-bubble.width/2)<1 && Math.abs(dot.top+dot.height/2-bubble.top-bubble.height/2)<4
    }).observe(document.body,{attributes:true,childList:true,subtree:true})
  })
  await msg.press('Enter')
  const response=await ack; assert.ok(response.ok(),String(response.status()))
  const feed=page.locator('article')
  async function checkAvatar(){
    await page.waitForFunction(()=>{
      const canvas=document.querySelector('form>canvas')
      const avatar=canvas.getBoundingClientRect()
      const x=avatar.left+avatar.width/2,y=avatar.top+avatar.height/2
      const box=document.querySelector('.speaker')?.getBoundingClientRect()
      const form=document.querySelector('form').getBoundingClientRect()
      const overlap=box?.bottom-(y-20)
      return overlap>=6 && overlap<=10 && x>box.left && x<box.right && form.top-y-21>=24 && Math.abs(x-21.5-form.left-8)<1 && !canvas.hidden
    },null,{timeout:1200})
  }
  const partial=feed.locator('.assistant[data-streaming]')
  if(hosted){
    await partial.waitFor({timeout:3500})
    const visible=Date.now()-start
    console.log(`First SSE request: ${connected} ms, visible text: ${visible} ms`)
    assert.ok(connected<1000 && visible<1800,'Do not wait for the 2500 ms feed timer')
    assert.ok(await partial.evaluate(el=>el===window.sawThought && !el.querySelector('.thought')),'same bubble from dots to text')
    assert.ok(await page.evaluate(()=>window.centered),'center thinking dots')
    assert.ok(!await feed.evaluate(el=>el.classList.contains('pending')))
    assert.notEqual(await partial.evaluate(el=>getComputedStyle(el).backgroundColor),'rgba(0, 0, 0, 0)')
    await checkAvatar()
    const first=await partial.innerText()
    assert.match(first,/^Synthetic/)
    assert.ok(!first.includes('testing.'))
    if(process.argv.includes('--webkit')) await page.reload()
    else {
      const retry=page.waitForRequest(/sessions\/[^/]+\/events$/,{timeout:3000})
      await page.evaluate(()=>window.cutStream())
      await retry
    }
    await partial.waitFor({timeout:3000})
    assert.ok((await partial.innerText()).startsWith(first.trim()))
  }else await page.reload()
  await feed.getByText(/Synthetic local response/).first().waitFor()
  await partial.waitFor({state:'detached'})
  assert.ok(await feed.locator('.assistant').evaluateAll(nodes=>nodes.length && nodes.every(el=>{
    return getComputedStyle(el).backgroundColor!=='rgba(0, 0, 0, 0)'
  })))
  assert.ok(await feed.locator('.assistant').first().evaluate(el=>{
    const feed=el.parentElement.getBoundingClientRect()
    return feed.right-el.getBoundingClientRect().right>=feed.width*.13
  }),'assistant needs a right gutter')
  if(hosted) await checkAvatar()
  if(hosted){
    const main=page.locator('main')
    await main.evaluate(el=>{
      el.querySelector('article').style.paddingTop='100vh'
      el.scrollTop=el.scrollHeight-el.clientHeight-85
    })
    await page.waitForFunction(()=>{
      const main=document.querySelector('main'), avatar=document.querySelector('form>canvas').getBoundingClientRect()
      const mid=avatar.top+avatar.height/2-main.getBoundingClientRect().top
      const style=getComputedStyle(main)
      return main.scrollTop>0 && Math.abs(parseFloat(style.getPropertyValue('--fade-start'))-mid)<1 && Math.abs(parseFloat(style.getPropertyValue('--fade-end'))-mid-25)<1
    })
    if(process.env.SWIPE_CAPTURE)await page.screenshot({path:'target/fade.png'})
    await main.evaluate(el=>{el.querySelector('article').style.paddingTop='';el.scrollTop=el.scrollHeight})
    assert.ok(await msg.evaluate(input=>parseFloat(getComputedStyle(input).fontSize)>=16),'avoid iOS focus zoom')
    if(process.argv.includes('--webkit')){
      const scales=await msg.evaluate(input=>{
        input.blur()
        const meta=document.querySelector('meta[name=viewport]'), initial=meta.content
        input.focus()
        const limited=meta.content.includes('maximum-scale=1')
        input.blur()
        const restored=meta.content===initial
        Object.defineProperty(visualViewport,'scale',{value:2,configurable:true})
        input.focus()
        const preserved=meta.content===initial
        input.blur()
        delete visualViewport.scale
        return {limited,restored,preserved}
      })
      assert.deepEqual(scales,{limited:true,restored:true,preserved:true})
    }
    await msg.focus()
    // Safari can scroll the document as well as pan the visual viewport on focus.
    const bounds=await msg.evaluate(async input=>{
      const vv=visualViewport, root=document.documentElement
      root.style.minHeight='1200px'
      Object.defineProperties(vv,{height:{value:410,configurable:true},offsetTop:{value:70,configurable:true}})
      vv.dispatchEvent(new Event('resize'))
      const canvas=document.querySelector('canvas')
      const gap=()=>input.form.getBoundingClientRect().top-(canvas.getBoundingClientRect().top+canvas.getBoundingClientRect().height/2)
      const first=gap()
      window.scrollTo(0,200)
      await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)))
      const result=[scrollY,document.querySelector('#app').getBoundingClientRect().top,input.form.getBoundingClientRect().bottom,first,gap()]
      window.scrollTo(0,0)
      root.style.minHeight=''
      delete vv.height; delete vv.offsetTop
      vv.dispatchEvent(new Event('resize'))
      return result
    })
    for(const gap of bounds.slice(3))assert.ok(Math.abs(gap-50)<3,`avatar gap: ${gap}`)
    assert.equal(bounds[0],200)
    assert.equal(bounds[1],70,'header stays in the visible viewport')
    assert.ok(Math.abs(bounds[2]-474)<1,'composer stays above keyboard')
  }
  if(hosted && !process.argv.includes('--webkit')) {
    const steps=await page.evaluate(()=>window.steps)
    assert.ok(steps.length>2 && steps.every(d=>Math.abs(d)<20),`stream frame shifts: ${steps}`)
  }
  const [mine,theirs]=await feed.locator('[role="group"]').evaluateAll(nodes=>nodes.map(el=>{
    const css=getComputedStyle(el)
    return {color:css.backgroundColor,left:parseFloat(css.borderBottomLeftRadius),right:parseFloat(css.borderBottomRightRadius)}
  }))
  assert.notEqual(mine.color,theirs.color)
  assert.ok(mine.right===mine.left && theirs.left===theirs.right,'Round all bubble corners')
  for(const row of await feed.locator('[role="group"]').all()) {
    assert.ok(await row.evaluate(el=>{
      const time=el.querySelector('time')
      if(!time || !/^\d\d:\d\d$/.test(time.textContent) || Math.abs(Date.parse(time.dateTime)-Date.now())>60000)return false
      const box=el.getBoundingClientRect(), stamp=time.getBoundingClientRect()
      return box.right-stamp.right<20 && box.bottom-stamp.bottom<14 && box.right>=stamp.right && box.bottom>=stamp.bottom
    }),'local message time in lower right')
  }
  if(hosted){
    const touch=process.argv.includes('--webkit')?null:await page.context().newCDPSession(page)
    if(touch)await touch.send('Emulation.setTouchEmulationEnabled',{enabled:true,maxTouchPoints:1})
    for(const [selector,dx,expected] of [['.assistant',68,'Synthetic local response'],['.me',-68,text]]){
      const box=await feed.locator(selector).boundingBox()
      const x=box.x+box.width/2,y=box.y+18
      const icon=()=>feed.locator(selector).evaluate(node=>{
        const style=getComputedStyle(node,'::after')
        return style.opacity==='1' && style.content!=='none' && (node.matches('.me')?parseFloat(style.left)>node.offsetWidth:parseFloat(style.left)<0)
      })
      if(touch){
        const send=(type,x)=>touch.send('Input.dispatchTouchEvent',{type,touchPoints:x==null?[]:[{x,y}]})
        await send('touchStart',x)
        for(let i=1;i<=5;i++)await send('touchMove',x+dx*i/5)
        assert.ok(await icon(),`reply icon beside ${selector}`)
        assert.equal(await page.locator('form .quote').innerText(),'','touch waits for release')
        await send('touchEnd')
      }else{
        await page.mouse.move(x,y)
        await page.mouse.down()
        await page.mouse.move(x+dx,y,{steps:5})
        assert.ok(await icon(),`reply icon beside ${selector}`)
        if(process.env.SWIPE_CAPTURE)await page.screenshot({path:`target/hold${selector}.png`})
        await page.mouse.up()
      }
      assert.ok((await page.locator('form').innerText()).includes(expected),`reply from center of ${selector}`)
      if(selector==='.me'){
        await msg.fill('draft')
        await page.waitForFunction(()=>getComputedStyle(document.querySelector('article .me')).translate==='none')
        for(const width of [375,700,780,781,960,375]){
          await page.setViewportSize({width,height:760})
          const gaps=await page.evaluate(()=>{
            const rect=sel=>document.querySelector(sel).getBoundingClientRect()
            const form=rect('form')
            return [rect('article .assistant').left-form.left,form.right-rect('article .me').right,
              rect('[aria-label="Прикрепить файлы"]').left-form.left,form.right-rect('#send').right]
          })
          assert.deepEqual(gaps,[0,0,6,6],`side gaps at ${width}: ${gaps}`)
          const offset=await page.locator('form').evaluate(form=>{
            const center=sel=>{const r=form.querySelector(sel).getBoundingClientRect();return r.left+r.width/2}
            return center('.quote button')-center('#send')
          })
          assert.ok(Math.abs(offset)<0.6,`cancel alignment at ${width}: ${offset}`)
          if(process.env.SWIPE_CAPTURE)await page.screenshot({path:`target/quote-${width}.png`})
        }
        await msg.fill('')
      }
      await checkAvatar()
      await page.getByRole('button',{name:'Убрать цитату'}).click()
    }
    if(touch)await touch.detach()
    for(const [selector,delta,expected] of [['.assistant',-30,'Synthetic local response'],['.me',30,text]]){
      const row=feed.locator(selector)
      await row.hover()
      // Separate gestures beyond the 180ms momentum guard.
      if(selector===".me")await page.waitForTimeout(220)
      await page.mouse.wheel(-delta*2,0)
      for(let n=0;n<5;n++){
        await page.mouse.wheel(delta,0)
        await page.waitForTimeout(65)
      }
      assert.ok((await page.locator('form .quote').innerText()).includes(expected),'trackpad replies before scrolling ends')
      assert.ok(await row.evaluate(node=>!node.classList.contains('dragging')),'trackpad bubble returns during momentum')
      await page.getByRole('button',{name:'Убрать цитату'}).click()
    }
  }
  const messages=await feed.locator(':scope > [role="group"]').evaluateAll(rows=>
    rows.map(row=>row.firstChild.textContent.trim()))
  assert.deepEqual(messages,[text,'Synthetic local response for Horizon streaming and reconnect testing.'])
  const click=name=>page.getByRole('button',{name,exact:true}).click()
  await click('Действия с перепиской')
  await click('Отключить Горизонт')
  await click('Отключить и вернуться в чат')
  await page.waitForURL(origin+'/app/chat',{waitUntil:'commit'})
  await page.goto(url)
  await page.getByText('Включить Горизонт').click()
  await feed.getByText(/Synthetic local response/).first().waitFor()
  assert.equal(await feed.locator(':scope > [role="group"]').count(),2)
  assert.equal(posts,1)
  if(hosted){
    const stop=page.getByRole('button',{name:'Остановить ответ',exact:true})
    const send=page.locator('#send')
    await feed.locator('.assistant').first().press('Enter')
    await msg.fill('Stop this synthetic response')
    await checkAvatar()
    await page.evaluate(()=>{
      const canvas=document.querySelector('form>canvas')
      const center=()=>{const r=canvas.getBoundingClientRect();return r.top+r.height/2-canvas.closest('form').getBoundingClientRect().top}
      const origin=center()
      window.avatarMoved=false
      function sample(){
        if(canvas.hidden || Math.abs(center()-origin)>1)window.avatarMoved=true
        if(!document.querySelector('[data-streaming]'))requestAnimationFrame(sample)
      }
      sample()
    })
    const next=page.waitForResponse(r=>r.url().endsWith('/horizon/messages'))
    await msg.press('Enter')
    const {session_id}=await (await next).json()
    await partial.waitFor()
    assert.equal(await page.evaluate(()=>window.avatarMoved),false,"avatar stays docked during send")
    await page.waitForFunction(()=>{
      const old=document.querySelector('article .assistant:not(.speaker)')
      if(!old)return false
      const css=getComputedStyle(old)
      return old.getBoundingClientRect().left===old.parentElement.getBoundingClientRect().left && css.borderBottomLeftRadius===css.borderTopRightRadius && css.borderBottomLeftRadius===getComputedStyle(document.querySelector('article .me')).borderBottomLeftRadius
    },null,{timeout:1000})
    await stop.waitFor({timeout:2000})
    await msg.press('Enter')
    await msg.fill('draft')
    assert.ok(await send.isEnabled() && await send.isVisible() && await stop.isHidden())
    await msg.fill('')
    const stopped=page.waitForResponse(r=>r.url().endsWith('/stop'))
    await stop.click()
    const result=await stopped
    assert.equal(result.status(),202)
    assert.ok(result.url().includes(`/sessions/${session_id}/runs/`))
    await stop.waitFor({state:'hidden'})
    await partial.waitFor({state:'detached'})
    assert.ok(await send.isDisabled())
    assert.equal(posts,2)
    const quote=feed.locator('.me .history-quote')
    for(const reload of [false,true]){
      if(reload)await page.reload()
      await quote.waitFor({timeout:3000})
      assert.equal(await quote.locator('strong').innerText(),'Кодрик')
      assert.match(await quote.locator('span').innerText(),/Synthetic local response/)
      assert.equal(await quote.count(),1)
    }
    if(process.env.SWIPE_CAPTURE)await feed.locator('.me').last().screenshot({path:'target/history-quote.png'})
  }
  assert.deepEqual(errors,[])
  console.log('Unified Gateway: enrollment, reload, single send, single answer, isolated history, disable and re-enable OK')
} finally { await browser.close() }
