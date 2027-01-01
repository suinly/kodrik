// Run via test-gateway.py --unified. Only the ephemeral fixture token crosses stdin.
import {createRequire} from 'node:module'
import {readFileSync} from 'node:fs'
import assert from 'node:assert/strict'
const {chromium,webkit,firefox}=createRequire(new URL('../web/package.json',import.meta.url))('playwright')
const [origin,port]=process.argv.slice(2)
assert.match(origin,/^http:\/\/127\.0\.0\.1:\d+$/)
assert.match(port,/^\d+$/)
const token=readFileSync(0,'utf8')
const hosted=process.argv.includes('--hosted')
const url=origin+(hosted?'/horizon':'/?horizon=unified')
const engine=process.argv.includes('--firefox')?firefox:process.argv.includes('--webkit')?webkit:chromium
const browser=await engine.launch(engine===chromium?{channel:'chrome'}:{})
console.log(engine.name(),browser.version())
async function checkReadSync(page,msg,errors) {
  const peer=await browser.newPage({viewport:{width:1280,height:800}})
  peer.setDefaultTimeout(12000)
  await peer.context().addCookies([{url:origin,name:'kodrik_web_session',value:token,httpOnly:true}])
  peer.on('pageerror',err=>{errors.push(err.message)})
  await peer.goto(url)
  await peer.locator('#msg:enabled').waitFor()
  await peer.locator('#msg').fill('Desktop draft')
  const reads=[]
  for(const client of [page,peer]) client.on('request',req=>{
    if(req.url().endsWith('/horizon/read')) reads.push(client===page?'phone':'desktop')
  })
  // Neither client should acknowledge the reply behind an open search dialog.
  const search=client=>client.getByRole('button',{name:'Поиск',exact:true}).click()
  await search(peer)
  await msg.fill('Synthetic Horizon greeting')
  await msg.press('Enter')
  await search(page)
  for(const client of [page,peer]) await client.waitForFunction(()=>document.title.startsWith('(1) '))
  assert.deepEqual(reads,[])
  const ack=page.waitForResponse(r=>r.url().endsWith('/horizon/read'))
  await page.keyboard.press('Escape')
  assert.ok((await ack).ok())
  await page.waitForFunction(()=>document.title==='Горизонт · Кодрик')
  await peer.waitForFunction(()=>document.title==='Горизонт · Кодрик')
  assert.ok(await peer.getByRole('searchbox').isVisible())
  await peer.keyboard.press('Escape')
  await peer.locator('#msg').focus()
  assert.equal(await peer.locator('#msg').inputValue(),'Desktop draft')
  assert.equal(await peer.getByText('Новое сообщение ↓').isVisible(),false)
  assert.equal(await peer.locator('article .assistant').count(),1)
  assert.deepEqual(reads,['phone'])
  await peer.close()
  console.log('Read sync: one acknowledgement, desktop counter cleared, draft preserved')
}
async function run(){
  const page=await browser.newPage({viewport:{width:375,height:760}})
  page.setDefaultTimeout(12000)
  const errors=[]
  const checkFaces=hosted && process.argv.includes('--faces')
  if(checkFaces)await page.addInitScript(()=>{
    window.moods=[]
    const proto=CanvasRenderingContext2D.prototype
    const paths=new WeakMap()
    window.doubleEyes=0
    for(const op of ['beginPath','moveTo','stroke']){
      const original=proto[op]
      proto[op]=function(...args){
        if(op==='beginPath')paths.set(this,0)
        if(op==='moveTo')paths.set(this,(paths.get(this)||0)+1)
        if(op==='stroke' && this.canvas.matches('form>canvas') && paths.get(this)>1)window.doubleEyes++
        return original.apply(this,args)
      }
    }
    window.addEventListener('horizon-emotion',e=>window.moods.push(e.detail))
    const timer=window.setTimeout
    window.setTimeout=(fn,ms,...args)=>{
      if(ms===120000)window.sleepNow=fn
      if(fn.name==='lookAround' && ms>=30000 && ms<=100000)window.lookNow=fn
      return timer(fn,ms,...args)
    }
  })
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
  if(hosted){
    await page.locator('#msg:enabled').waitFor()
    if(process.argv.includes('--read-sync')){
      await checkReadSync(page,msg,errors)
      return assert.deepEqual(errors,[])
    }
    if(process.argv.includes('--responsive')) {
      await page.evaluate(()=>{
        const article=document.querySelector('#app article')
        window.sawExtraAck=false
        new MutationObserver(()=>{
          if(article.innerText.includes('Принято в работу')) window.sawExtraAck=true
        }).observe(article,{childList:true,subtree:true,characterData:true})
      })
      await page.route('**/horizon/feed*',async route=>{
        const response=await route.fetch(), data=await response.json()
        for(const e of data.events) if(e.body==='Проверь контейнеры') {
          const yesterday=new Date(); yesterday.setDate(yesterday.getDate()-1)
          e.created_at=yesterday.getTime()
        }
        await route.fulfill({response,json:data})
      })
      await msg.fill('Проверь контейнеры')
      await page.locator('#send').click()
      const late=process.argv.includes('--late-link')
      const loading=page.locator('#app .branch-loading')
      if(process.argv.includes('--instant')) {
        const answers=page.locator('#app article .assistant[role=group]')
        await answers.nth(1).waitFor({timeout:8000})
        assert.match(await answers.first().innerText(),/Принято: проверю контейнеры/)
        assert.match(await answers.nth(1).innerText(),/10 \+ 20 = 30/)
        assert.equal(await answers.locator('.branch').count(),2)
        assert.equal(await answers.nth(1).locator('.history-quote span').textContent(),'Проверь контейнеры')
        assert.doesNotMatch(await page.locator('#app article').innerText(),/worker-30/)
        await answers.first().locator('.branch').click()
        await page.locator('.thread-pane article').getByText('worker-30').waitFor({timeout:3000})
        console.log('Instant delegation OK')
        return
      }
      await page.getByRole('button',{name:'Открыть ветку: Mac mini',exact:true}).first().waitFor({timeout:8000})
      await page.waitForFunction(async()=> (await (await fetch('/api/chat/horizon/feed')).json()).active_runs.some(r=>r.title==='Mac mini'),null,{timeout:4000})
      assert.equal(await page.getByRole('button',{name:/Остановить:/}).count(),0)
      const branch=page.locator('#app article .branch').filter({hasText:'Mac mini'}).first()
      await branch.filter({hasText:'В работе'}).waitFor({timeout:4000})
      assert.match(await branch.locator('..').locator('..').innerText(),/Принято: проверю контейнеры/ )
      assert.equal(await page.evaluate(()=>window.sawExtraAck),false,'temporary acceptance bubble')
      assert.deepEqual(await page.locator('#app article .day').allTextContents(),['Вчера','Сегодня'])
      assert.ok(await branch.evaluate(b=>Math.abs(b.querySelector('span').getBoundingClientRect().bottom-b.closest('[role=group]').querySelector('time').getBoundingClientRect().bottom)<2))
      if(late) {
        assert.equal(await loading.count(),0)
        await branch.click()
        const pane=page.locator('.thread-pane article')
        await pane.getByText('Проверяю список',{exact:true}).first().waitFor({timeout:3500})
        assert.doesNotMatch(await pane.innerText(),/original_user_request/)
        const ids=await page.evaluate(async()=>{
          const thread=document.querySelector('#app [data-branch]').dataset.branch
          const ids=[]
          for(const text of ['И на завтра','И на праздники']) {
            const res=await fetch('/api/chat/horizon/messages',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({thread,text,request_id:crypto.randomUUID()})})
            assertOk(res.ok)
            ids.push((await res.json()).run_id)
          }
          function assertOk(ok){if(!ok)throw Error('message rejected')}
          return ids
        })
        assert.ok(ids[0] && ids[0]===ids[1],JSON.stringify(ids))
        await pane.locator('.me').filter({hasText:'И на праздники'}).waitFor({timeout:4000})
        const checkOrder=async()=>assert.match(await pane.innerText(),/Проверяю список.*И на завтра.*И на праздники/s)
        await checkOrder()
        await page.locator('#app article').getByText('Итог с поправками',{exact:true}).waitFor({timeout:16000})
        await checkOrder()
        assert.equal(await pane.getByText('Обе поправки учтены',{exact:true}).count(),1)
        assert.doesNotMatch(await pane.innerText(),/original_user_request/)
        console.log('Late branch link and clean steps OK')
        return
      }
      assert.notEqual(await page.locator('#activity').textContent(),'Кодрик отвечает…','background work locked avatar')
      const face=page.locator('#app form>canvas').first()
      const rect=await face.boundingBox()
      for(const direction of [-1,1]) {
        await page.mouse.move(Math.max(1,rect.x+rect.width/2+direction*120),rect.y+rect.height/2)
        await page.waitForFunction(dir=>{
          const c=document.querySelector('#app form>canvas')
          const pixels=c.getContext('2d').getImageData(0,0,c.width,c.height).data
          let sum=0,count=0
          for(let i=0;i<pixels.length;i+=4)if(pixels[i+3]>220 && pixels[i]<90){sum+=i/4%c.width+.5;count++}
          return dir*(sum/count/c.width-.5)*43>1
        },direction,{timeout:1000})
      }
      if(process.argv.includes('--stop-branch')) {
        await branch.click()
        const stopped=page.waitForResponse(r=>r.url().includes('/threads/') && r.url().endsWith('/stop'),{timeout:5000})
        await page.locator('.thread-pane').getByRole('button',{name:'Остановить ответ'}).click({timeout:3500})
        assert.equal((await stopped).status(),202)
        await page.goBack()
        await branch.filter({hasText:'Остановлено'}).waitFor({timeout:8000})
        console.log('Branch stop OK')
        return
      }
      await msg.fill('Погода?')
      await page.locator('#send').click()
      await page.locator('article .assistant').filter({hasText:'Солнечно'}).first().waitFor({timeout:5000})
      assert.equal(await page.locator('article .assistant').filter({hasText:'Контейнеры работают'}).count(),0)
      await branch.filter({hasText:'Готово'}).waitFor({timeout:12000})
      assert.equal(await page.locator('#app article').getByText('Контейнеры работают').count(),0)
      assert.equal(await page.evaluate(()=>window.sawExtraAck),false)
      assert.equal(await page.locator('#app .new-message').evaluate(b=>{
        const f=document.querySelector('#app main'), hidden=b.hidden
        b.hidden=true
        const h=f.clientHeight
        b.hidden=false
        const shift=h-f.clientHeight
        b.hidden=hidden
        return shift
      }),0,'unread button changed feed height')
      const completion=page.locator('#app .assistant').filter({hasText:'На Mac mini все контейнеры запущены.'})
      await completion.waitFor({timeout:6000})
      assert.equal(await page.getByText('Задача выполнена.').count(),0)
      assert.equal(await page.locator('#app article .me').count(),2)
      assert.equal(await completion.locator('.history-quote span').textContent({timeout:2000}),'Проверь контейнеры')
      const ack=page.locator('article .assistant').filter({hasText:'Принято'})
      assert.equal(await ack.count(),1)
      assert.equal(await page.getByText('Проверяю список').count(),0)
      await ack.locator('.branch').click()
      await page.getByText('Проверяю список',{exact:true}).waitFor({timeout:4000})
      await page.reload()
      await completion.locator('.branch').waitFor({timeout:5000})
      assert.equal(await completion.count(),1)
      assert.equal(await page.locator('#app article').getByText('Контейнеры работают').count(),0)
      await completion.locator('.branch').click({timeout:5000})
      await page.getByText('Проверяю список',{exact:true}).waitFor({timeout:4000})
      assert.equal(await page.locator('article details summary').filter({hasText:'list_agents'}).count(),1)
      assert.equal(await page.locator('.thread-pane article .assistant').filter({hasText:'Контейнеры работают'}).count(),1)
      const pane=page.locator('.thread-pane article')
      await pane.getByText('Кодрик',{exact:true}).first().waitFor({timeout:3000})
      await pane.getByText('Сабагент',{exact:true}).first().waitFor({timeout:3000})
      assert.doesNotMatch(await pane.innerText(),/original_user_request/)
      const sendTo=async(text,recipient)=>page.evaluate(async({text,recipient})=>{
        const thread=document.querySelector('#app [data-branch]').dataset.branch
        const events=(await (await fetch('/api/chat/horizon/feed?thread='+thread)).json()).events
        const reply_to=recipient?events.find(e=>e.author===recipient).id:null
        const response=await fetch('/api/chat/horizon/messages',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({thread,reply_to,text,request_id:crypto.randomUUID()})})
        if(!response.ok)throw Error(String(response.status))
        return (await response.json()).recipient
      },{text,recipient})
      assert.equal(await sendTo('От пользователя',null),'worker')
      await pane.getByText('Ответ исполнителя',{exact:true}).first().waitFor({timeout:7000})
      assert.equal(await page.evaluate(async()=> (await (await fetch('/api/chat/horizon/feed')).json()).unread),0,'hidden worker follow-up counted as main unread')
      assert.doesNotMatch(await pane.innerText(),/"to":"worker"/)
      assert.equal(await sendTo('Вопрос Кодрику','kodrik'),'kodrik')
      await pane.getByText('Ответ координатора',{exact:true}).first().waitFor({timeout:7000})
      assert.equal(await page.locator('#app article').getByText('Ответ координатора').count(),0)
      console.log('Foreground, attribution and routing OK')
      return
    }
    if(process.argv.includes('--branch')){
      await page.getByRole('button',{name:'Действия с перепиской'}).click()
      await page.locator('#options').waitFor()
      assert.equal(await page.locator('#options').getByText('Новая ветка',{exact:true}).count(),0)
      await page.keyboard.press('Escape')
      const request='Создай ветку про отпуск'
      await msg.fill(request)
      const sent=page.waitForRequest(r=>r.url().endsWith('/horizon/messages'))
      await page.locator('#send').click()
      const payload=(await sent).postDataJSON()
      assert.equal(payload.text,request)
      assert.ok(!('new_thread' in payload) && !('thread' in payload))
      const link=page.getByRole('button',{name:'Открыть ветку: Отпуск',exact:true}).first()
      await link.waitFor({timeout:10000})
      assert.ok(await page.getByPlaceholder('Написать Кодрику').isVisible())
      assert.ok(await page.locator('article .me').filter({hasText:request}).isVisible())
      await msg.fill('Main draft')
      await link.click()
      await page.getByRole('button',{name:'Назад к диалогу: Отпуск'}).waitFor({timeout:2000})
      const branchInput=page.getByPlaceholder('Ответить в ветке')
      await branchInput.fill('Thread draft')
      await page.setViewportSize({width:1600,height:800})
      assert.equal(await page.locator('main:visible').count(),2)
      assert.equal(await page.getByPlaceholder('Написать Кодрику').inputValue(),'Main draft')
      assert.ok((await branchInput.boundingBox()).x>800)
      await page.setViewportSize({width:375,height:760})
      await page.goBack()
      await page.getByPlaceholder('Написать Кодрику').waitFor({timeout:2000})
      assert.equal(await msg.inputValue(),'Main draft')
      await page.goForward()
      await page.getByPlaceholder('Ответить в ветке').waitFor({timeout:2000})
      assert.equal(await branchInput.inputValue(),'Thread draft')
      await page.getByRole('button',{name:/Назад к диалогу/}).click()
      await link.waitFor()
      assert.equal(await msg.inputValue(),'Main draft')
      assert.equal(posts,1)
      const mainFeed=page.locator('#app main')
      await mainFeed.evaluate(feed=>{
        const body=feed.querySelector('.assistant .markdown')
        for(let i=0;i<32;i++) {
          const p=document.createElement('p')
          p.textContent='Длинная переписка для проверки прокрутки. '.repeat(5)
          body.append(p)
        }
        feed.scrollTop=feed.scrollHeight
      })
      for(const width of [1100,375]) {
        await page.setViewportSize({width,height:760})
        await link.click()
        await branchInput.waitFor()
        const offset=await mainFeed.evaluate(feed=>{
          const p=feed.querySelectorAll('.markdown p')[12]
          feed.scrollTop+=p.getBoundingClientRect().top-feed.getBoundingClientRect().top-50
          return p.getBoundingClientRect().top
        })
        await page.locator('.thread-pane header button:last-child').click()
        await branchInput.waitFor({state:'hidden'})
        const after=await mainFeed.evaluate(feed=>feed.querySelectorAll('.markdown p')[12].getBoundingClientRect().top)
        assert.ok(Math.abs(after-offset)<2,`width ${width}: ${offset} -> ${after}`)
        await mainFeed.evaluate(feed=>feed.scrollTop=feed.scrollHeight)
        await link.click()
        await branchInput.waitFor()
        await page.goBack()
        await branchInput.waitFor({state:'hidden'})
        assert.ok(await mainFeed.evaluate(f=>f.scrollHeight-f.clientHeight-f.scrollTop<2),'stay at bottom')
      }
      console.log('Model-created branch: manual open, navigation, scroll and drafts OK')
      return assert.deepEqual(errors,[])
    }
    const buffer=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')
    await page.locator('#file').setInputFiles({name:'board.png',mimeType:'image/png',buffer})
    const remove=page.getByRole('button',{name:'Убрать: board.png'})
    await remove.locator('img').evaluate(img=>img.decode())
    if(process.argv.includes('--photo')){
      await msg.fill('Synthetic Horizon greeting')
      await page.locator('#send').click()
      const image=page.locator('article .me img')
      await image.evaluate(img=>img.decode(),null,{timeout:8000})
      await page.locator('article .assistant:not([data-streaming])').first().waitFor()
      await page.reload()
      await image.evaluate(img=>img.decode(),null,{timeout:8000})
      console.log('Photo sent and reloaded')
      return assert.deepEqual(errors,[])
    }
    await remove.click()
    assert.equal(await remove.count(),0)
  }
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
    if(checkFaces)assert.equal(await partial.evaluate(()=>window.moods[0]),'surprised')
    assert.ok(!first.includes('testing.'))
    if(process.argv.includes('--webkit')) await page.reload()
    else {
      const retry=page.waitForRequest(/sessions\/[^/]+\/events$/,{timeout:3000})
      await page.evaluate(()=>window.cutStream())
      await retry
    }
    await partial.waitFor({timeout:3000})
    assert.ok((await partial.innerText()).startsWith(first.trim()))
    if(checkFaces){
      await page.waitForFunction(()=>window.moods.includes('happy'),null,{timeout:4000})
      await page.waitForFunction(()=>window.moods.at(-1)==='neutral',null,{timeout:4000})
      console.log('Stream emotions',await page.evaluate(()=>window.moods))
    }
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
  if(checkFaces){
    assert.equal(await page.evaluate(()=>window.doubleEyes),0,'one contour per eye during transitions')
    console.log(browser.browserType().name(),browser.version())
    const strip=await page.evaluate(async()=>{
      const avatar=document.querySelector('form>canvas')
      const sheet=document.createElement('canvas')
      sheet.width=10*86;sheet.height=100
      const ctx=sheet.getContext('2d')
      let i=0
      const snap=async ms=>{
        await new Promise(resolve=>setTimeout(resolve,ms))
        if(avatar.hidden || avatar.offsetLeft!==7 || avatar.offsetTop!==-76)throw Error('avatar moved')
        ctx.drawImage(avatar,86*i++,0,86,100)
      }
      const phase=detail=>window.dispatchEvent(new CustomEvent('horizon-state',{detail}))
      phase('idle');await snap(1050)
      phase('done');await snap(90);phase('idle');await snap(450)
      if(document.querySelector('#activity').textContent!=='Ответ готов')throw Error('short smile')
      phase('error');await snap(95);await snap(570)
      phase('idle');await snap(680)
      const gaze=window.measureGaze=async()=>{
        await new Promise(resolve=>setTimeout(resolve,450))
        const pixels=avatar.getContext('2d').getImageData(0,0,avatar.width,avatar.height).data
        let sum=0,count=0
        for(let i=0;i<pixels.length;i+=4)if(pixels[i+3]>220 && pixels[i]<90){sum+=i/4%avatar.width+.5;count++}
        return (sum/count/avatar.width-.5)*43
      }
      if(!window.sleepNow || !window.lookNow)throw Error('missing two-minute sleep or idle glance')
      window.lookNow()
      const first=await gaze(),second=await gaze(),center=await gaze()
      if(!(first*second<-4 && Math.abs(center)<1))throw Error(`idle gaze: ${first},${second},${center}`)
      window.sleepNow();await snap(200);await snap(1850)
      const sleeping=()=>avatar.getAnimations().some(a=>a.animationName==='dream')
      if(!sleeping() || !avatar.getAnimations().some(a=>a.animationName==='breathe' && a.playbackRate<1))throw Error('missing sleep motion')
      document.dispatchEvent(new KeyboardEvent('keydown',{key:'Shift'}))
      await snap(55);await snap(500)
      if(sleeping())throw Error('still dreaming after wake')
      return sheet.toDataURL()
    })
    const {writeFileSync}=await import('node:fs')
    writeFileSync('target/face-strip.png',Buffer.from(strip.split(',')[1],'base64'))
    const originalSize=page.viewportSize()
    await page.setViewportSize({width:2560,height:1080})
    await page.waitForTimeout(200)
    for(const px of [1,2558])for(const py of [1,1078]){
      await page.mouse.move(px,py)
      const gaze=await page.evaluate(()=>window.measureGaze())
      assert.ok(px<1280?gaze<-1:gaze>1,`gaze at ${px},${py}: ${gaze}`)
    }
    await page.setViewportSize(originalSize)
    await page.waitForFunction(()=>document.querySelector("form>.blob-hit").getBoundingClientRect().bottom<=innerHeight)
    const blob=page.locator('form>canvas')
    const reaction=state=>page.waitForFunction(state=>document.querySelector('form>canvas').dataset.reaction===state,state,{timeout:2600})
    await page.locator('#msg').focus()
    const box=await page.locator('form>.blob-hit').boundingBox(), x=box.x+box.width/2,y=box.y+box.height/2
    const scale=()=>blob.evaluate(el=>parseFloat(getComputedStyle(el).scale)||1)
    await page.mouse.move(x+25,y)
    await page.waitForTimeout(250)
    assert.equal(await scale(),1,'no enlargement before contact')
    await page.mouse.move(x+19,y)
    await page.waitForTimeout(250)
    assert.equal(await scale(),1)
    assert.equal(await blob.evaluate(el=>getComputedStyle(el).translate),'none')
    for(let i=0;i<32;i++){
      await page.mouse.move(x+i%2,y+24)
      await page.waitForTimeout(30)
    }
    assert.equal(await blob.getAttribute('data-reaction'),'grin')
    await page.mouse.move(x+180,y)
    await page.mouse.move(x,y)
    await reaction('cross')
    const eyeSpan=()=>blob.evaluate(el=>{
      const pixels=el.getContext('2d').getImageData(0,0,el.width,el.height).data
      const xs=[]
      for(let i=0;i<pixels.length;i+=4)if(pixels[i+3]>220 && pixels[i]<90)xs.push(i/4%el.width)
      return (Math.max(...xs)-Math.min(...xs)+1)*43/el.width
    })
    await page.waitForTimeout(500)
    const crossed=await eyeSpan()
    await reaction('shake')
    assert.ok(await blob.evaluate(el=>el.getAnimations().some(a=>a.effect.getKeyframes().some(k=>k.rotate))))
    await reaction('idle')
    const normal=await eyeSpan()
    console.log('Eye span',crossed,normal)
    assert.ok(crossed>0 && crossed<normal-5 && normal>=16)
    await page.mouse.move(x+1,y)
    await page.waitForTimeout(300)
    assert.equal(await blob.getAttribute('data-reaction'),'idle')
    await page.mouse.down()
    await reaction('press')
    await page.mouse.up()
    await reaction('happy')
    await blob.evaluate(el=>el.getAnimations().find(a=>a.effect.getTiming().duration===460).finished)
    assert.equal(await scale(),1)
    await reaction('grin')
    await page.mouse.click(x,y)
    for(const state of ['happy','surprise','squint']){
      await page.mouse.click(x,y)
      await reaction(state)
    }
    await page.mouse.move(x+90,y)
    await reaction('idle')
    for(const delta of [-12,12,-12,12])await page.mouse.move(x+delta,y-7,{steps:4})
    await reaction('pet')
    for(const delta of [12,26,12,-26]){
      await page.mouse.move(x+delta,y-7,{steps:3})
      await page.waitForTimeout(145)
      assert.deepEqual(await blob.evaluate(el=>{
        const style=getComputedStyle(el)
        return [style.translate,style.scale]
      }),['none','none'],'petting must not lift or enlarge the avatar')
    }
    await page.mouse.move(x+90,y)
    await reaction('idle')
    assert.ok(await page.locator('#msg').evaluate(el=>el===document.activeElement))
    if(engine===chromium){
      const touch=await page.context().newCDPSession(page)
      await touch.send('Emulation.setTouchEmulationEnabled',{enabled:true,maxTouchPoints:1})
      const finger=(type,delta)=>touch.send('Input.dispatchTouchEvent',{type,touchPoints:delta==null?[]:[{x:x+delta,y:y-6}]})
      await finger('touchStart',0)
      await finger('touchEnd')
      await reaction('happy')
      await finger('touchStart',-12)
      for(const delta of [12,-12,12,-12])await finger('touchMove',delta)
      await finger('touchEnd')
      await reaction('pet')
      await finger('touchStart',0)
      await finger('touchCancel')
      await reaction('idle')
      await touch.detach()
      console.log('Blob touch tap, pet and cancel OK')
    }
    await page.mouse.click(x,y)
    await reaction('happy')
    await page.emulateMedia({reducedMotion:'reduce'})
    await reaction('idle')
    const still=await blob.evaluate(el=>el.toDataURL())
    await page.mouse.move(x+90,y)
    await page.mouse.move(x,y)
    await page.waitForTimeout(300)
    assert.equal(await blob.evaluate(el=>el.getAnimations().length),0)
    assert.ok(await blob.evaluate((el,image)=>el.toDataURL()===image,still),'static face under reduced motion')
    await page.emulateMedia({reducedMotion:'no-preference'})
    await page.waitForFunction(()=>document.querySelector('form>canvas').classList.contains('awake'))
    await page.mouse.move(x+90,y)
    console.log('Reduced motion and resume OK')
    console.log('Blob hover, press, burst, recovery, pet and focus OK')
  }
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
    assert.ok(Math.abs(bounds[2]-478)<1,'composer stays above keyboard')
  }
  if(hosted && engine===chromium) {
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
    const touch=engine!==chromium?null:await page.context().newCDPSession(page)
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
        assert.ok(!await icon(),'mouse drag must not start a reply')
        await page.mouse.up()
        assert.equal(await page.locator('form .quote').innerText(),'')
        await feed.locator(selector).press('Enter')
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
          assert.ok([0,0,6,6].every((gap,i)=>Math.abs(gaps[i]-gap)<0.001),`side gaps at ${width}: ${gaps}`)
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
  assert.equal(await page.locator('#options button,#options a').count(),2)
  await page.keyboard.press('Escape')
  assert.equal(await page.evaluate(async()=> (await fetch('/api/chat/horizon',{method:'DELETE'})).status),204)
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
    await partial.waitFor()
    const shown=(await partial.innerText()).trim()
    assert.ok(shown.startsWith('Synthetic'))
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
      const interrupted=feed.locator('.assistant:has(.stopped)')
      await interrupted.waitFor({timeout:3500})
      assert.ok((await interrupted.innerText()).startsWith(shown))
      assert.equal(await interrupted.locator('.stopped').innerText(),'Остановлено')
      if(checkFaces){
        const phrase=interrupted.locator('[data-emotion=surprised]')
        assert.equal(await phrase.count(),1,'stopped reply keeps its first cue')
        assert.match(await phrase.innerText(),/^Synthetic/)
        await phrase.hover()
      }
      await quote.waitFor({timeout:3000})
      assert.equal(await quote.locator('strong').innerText(),'Кодрик')
      assert.match(await quote.locator('span').innerText(),/Synthetic local response/)
      assert.equal(await quote.count(),1)
    }
    if(checkFaces){
      const replay=feed.locator('.assistant .markdown').filter({hasText:'Synthetic local response for Horizon streaming and reconnect testing.'}).first()
      assert.equal((await replay.locator('[data-emotion=surprised]').innerText()).trim(), 'Synthetic local response')
      assert.equal((await replay.locator('[data-emotion=happy]').innerText()).trim(), 'for Horizon streaming and')
      await msg.fill('Instant worried reply')
      await msg.press('Enter')
      await feed.getByText('Коротко.',{exact:true}).first().waitFor({timeout:4500})
      await page.waitForFunction(()=>window.moods.includes('worried'),null,{timeout:1500})
    }
    if(process.env.SWIPE_CAPTURE)await feed.locator('.me').last().screenshot({path:'target/history-quote.png'})
  }
  assert.deepEqual(errors,[])
  console.log('Unified Gateway: enrollment, reload, single send, single answer, isolated history, disable and re-enable OK')
}
try { await run() } finally { await browser.close() }
