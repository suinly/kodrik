import {test} from 'node:test'
import assert from 'node:assert/strict'
import {createServer} from 'node:http'
import {once} from 'node:events'
import {openPreview} from './preview.mjs'

test('unified opt-in, private Telegram questions, pagination, thread search, drafts and explicit retry', async t=>{
  const id = ()=>crypto.randomUUID(), timeline_id=id(), thread=id()
  let enrolled=false, denied=false
  let available=true, enabled=false, empty=false
  const preferences=[]
  const writes=[], errors=[], answers=[]
  const question={id:id(),thread_id:thread,thread_title:'Board',prompt:'Which plan?',options:['Alpha','Beta']}
  const another={...question,id:id(),prompt:'Any notes?',options:[]}
  let questions=[]
  const event=(seq,body,kind,thread_id=null)=>({seq,id:id(),body,kind,thread_id,thread_title:thread_id?'Board':null,created_at:seq})
  const branch=event(2,'Accepted','accepted',thread)
  const feed=[event(1,'Welcome','assistant'),branch], detail=[branch,event(3,'Secret progress','progress',thread)]
  const server=createServer(async(req,res)=>{
    const {pathname,searchParams:q}=new URL(req.url,'http://localhost')
    const json=data=>res.end(JSON.stringify(data))
    if(denied){res.statusCode=403;return res.end()}
    if(pathname.startsWith('/api/chat/horizon/questions/')) {
      let data='';for await(const chunk of req)data+=chunk
      answers.push([req.method,pathname.split('/').pop(),JSON.parse(data)])
      if(answers.length===2) res.statusCode=409
      return json({})
    }
    switch(pathname){
      case '/api/profile':return json({owner:true})
      case '/api/chat/sessions':return json([])
      case '/api/chat/horizon':
        if(req.method==='POST') enrolled=true
        return json({timeline_id:enrolled?timeline_id:null,telegram_available:enrolled&&available,telegram_questions:enabled})
      case '/api/chat/horizon/telegram':{
        let data='';for await(const chunk of req)data+=chunk
        const payload=JSON.parse(data)
        preferences.push([req.method,payload])
        if(preferences.length===2){res.statusCode=503;return res.end()}
        enabled=payload.enabled
        return json({telegram_questions:enabled})
      }
      case '/api/chat/horizon/feed':{
        const source=empty?[]:q.get('thread')===thread?detail:feed
        const i=source.findIndex(e=>e.id===q.get('after'))+1
        return json({questions:source===detail?questions:[],events:source.slice(i,i+1),cursor:source[i]?.id??q.get('after'),has_more:i+1<source.length})
      }
      case '/api/chat/horizon/messages':{
        let data='';for await(const chunk of req)data+=chunk
        const payload=JSON.parse(data)
        writes.push(payload)
        if(writes.length===1){res.statusCode=503;return res.end()}
        detail.push(event(4,'Received','assistant',thread))
        return json({session_id:id(),request_id:payload.request_id,thread_id:thread})
      }
      default:res.statusCode=404;res.end()
    }
  }).listen(0,'127.0.0.1')
  t.after(()=>server.close())
  await once(server,'listening')
  const page=await openPreview(`http://127.0.0.1:${server.address().port}`,true)
  t.after(()=>page.context().browser().close())
  page.on('pageerror',e=>{errors.push(e.message);console.error(e)})
  page.setDefaultTimeout(7000)
  await page.setViewportSize({width:375,height:760})
  const click=name=>page.getByRole('button',{name}).click()
  await click('Открыть единый диалог')
  await page.getByText('Включить Горизонт').waitFor()
  assert.equal(enrolled,false)
  await click('Включить Горизонт')
  await page.locator('article').getByText(/Accepted/).waitFor()
  const actions='Действия с перепиской'
  const toggle=page.getByRole('switch',{name:/Вопросы в Telegram/})
  await click(actions)
  assert.equal(await toggle.getAttribute('aria-checked'),'false')
  assert.deepEqual(preferences,[])
  assert.equal(await page.locator('#options').evaluate(n=>n.getBoundingClientRect().left>=0 && n.scrollWidth<=n.clientWidth),true)
  await toggle.press('Space')
  await page.getByRole('switch',{checked:true}).waitFor()
  empty=true
  await page.reload()
  await click(actions)
  assert.equal(await toggle.getAttribute('aria-checked'),'true')
  await toggle.click()
  await page.getByText(/Не удалось изменить/).waitFor()
  assert.equal(await toggle.getAttribute('aria-checked'),'true')
  await toggle.click()
  await page.getByRole('switch',{checked:false}).waitFor()
  assert.deepEqual(preferences,[['PUT',{enabled:true}],['PUT',{enabled:false}],['PUT',{enabled:false}]])
  available=empty=false
  await page.reload()
  await page.locator('article').getByText(/Accepted/).waitFor()
  await click(actions)
  assert.equal(await toggle.count(),0)
  await page.keyboard.press('Escape')
  const msg=page.locator('#msg')
  await msg.fill('draft')
  await click('Поиск')
  await page.getByRole('searchbox').fill('secret')
  await click(/Board · Secret/)
  await msg.fill('thread draft')
  await page.goBack()
  await page.getByPlaceholder('Написать Кодрику').waitFor({timeout:1500})
  assert.equal(await msg.inputValue(),'draft')
  await page.goForward()
  await page.getByPlaceholder('Ответить в ветке').waitFor({timeout:1500})
  assert.equal(await msg.inputValue(),'thread draft')
  await click('Поиск')
  await page.getByRole('searchbox').fill('Welcome')
  await click(/Welcome/)
  await page.locator('article [role=group]:focus').filter({hasText:'Welcome'}).waitFor({timeout:1500})
  assert.equal(await msg.inputValue(),'draft')
  assert.doesNotMatch(await page.locator('article').innerText(),/Secret/)
  await click(/Открыть ветку/)
  assert.equal(await msg.inputValue(),'thread draft')
  {
    const name=/Поиск/
    const action=page.getByRole('button',{name}).first()
    const style=()=>action.evaluate(el=>{
      const {backgroundColor,color}=getComputedStyle(el)
      return {backgroundColor,color}
    })
    await page.mouse.move(0,0)
    const before=await style()
    await action.hover()
    const after=await style()
    assert.equal(after.backgroundColor,before.backgroundColor)
    assert.notEqual(after.color,before.color)
  }
  const progressRow=page.locator('article [role=group]').filter({hasText:'Secret progress'})
  await progressRow.press('Enter')
  const cancelReply=page.getByRole('button',{name:'Убрать цитату'})
  await cancelReply.waitFor({timeout:2000})
  await msg.dispatchEvent('compositionstart')
  await msg.press('Escape')
  await msg.dispatchEvent('compositionend')
  assert.ok(await cancelReply.isVisible())
  await msg.press('Escape')
  assert.ok(await progressRow.isVisible(),'Escape should cancel the quote before leaving the thread')
  assert.ok(!await cancelReply.isVisible())
  assert.equal(await msg.inputValue(),'thread draft')
  assert.ok(await msg.evaluate(el=>el===document.activeElement))
  await progressRow.hover()
  assert.equal(await progressRow.getByRole('button',{name:/Ответить/}).count(),0)
  const {x,y}=await progressRow.boundingBox()
  await page.mouse.move(x+6,y+14)
  await page.mouse.down()
  await page.mouse.move(x+80,y+14,{steps:5})
  await page.mouse.up()
  assert.match(await page.evaluate(()=>getSelection().toString()),/Secret/)
  assert.ok(!await cancelReply.isVisible())
  await progressRow.press('Enter')
  assert.ok(await page.locator("form").getByText("Secret progress").isVisible())
  await msg.press('Enter')
  await click('Повторить отправку')
  await page.locator('article').getByText(/Received/).waitFor()
  assert.equal(writes.length,2)
  assert.deepEqual(writes[0],writes[1])
  assert.equal(writes[0].thread,thread)
  assert.equal(writes[0].reply_to,detail[1].id)
  await msg.fill('keep this')
  questions=[question,another]
  const input=page.getByRole('textbox',{name:'Which plan?'})
  await input.fill('custom')
  await page.waitForResponse(r=>r.url().includes('/horizon/feed?'))
  assert.equal(await input.evaluate(n=>document.activeElement===n),true)
  await click(/Назад/)
  await input.waitFor({state:'hidden'})
  await click(/Открыть ветку/)
  assert.equal(await input.inputValue(),'custom')
  await page.getByRole('button',{name:'Beta'}).evaluate(b=>{b.click();b.click()})
  await input.waitFor({state:'hidden'})
  const notes=page.getByRole('textbox',{name:'Any notes?'})
  await notes.fill('some notes')
  await notes.press('Enter')
  await notes.waitFor({state:'hidden'})
  questions.push({...question,id:id(),prompt:'Still open?'})
  await page.getByText('Still open?').waitFor()
  assert.equal(await input.count()+await notes.count(),0)
  assert.equal(await msg.inputValue(),'keep this')
  assert.deepEqual(answers,[['POST',question.id,{kind:'choice',index:1}],['POST',another.id,{kind:'text',text:'some notes'}]])
  denied=true
  await page.getByText(/Доступ закрыт/).waitFor()
  assert.equal(await page.locator('article').innerText(),'')
  assert.equal(await page.getByText('Still open?').count(),0)
  assert.deepEqual(errors,[])
})

test('daily use: history, targeted stop, clarification, uploads, reconnect, read and alerts', async t=>{
  const id = ()=>crypto.randomUUID(), timeline_id=id()
  const tasks=['Board','Weather'].map(title=>({thread_id:id(),run_id:id(),title}))
  const events=Array.from({length:220},(_,i)=>({id:id(),seq:i+1,kind:'assistant',body:`History ${i}`}))
  const branch={id:id(),seq:221,thread_id:tasks[0].thread_id,thread_title:'Board',kind:'accepted',body:'Started'}
  const png=Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=','base64')
  const photo=`/api/chat/sessions/${id()}/attachments/3/tool_images/0`
  Object.assign(events[211],{kind:'user',body:'Sunset\n📷 Изображение',images:['..'+photo,'https://example.org'+photo],caption:'Sunset'})
  events[209].body=`![Board](..${photo}) ![External](https://example.org${photo}) ![Other](/api/profile)`
  events[208].body='```js\nif (a < b)\n  log(a)\n```\n\n```\nsecond\n```'
  events[210].body='## Header\n\n- **Bold** `code`\n\n[Good](https://example.com) [Bad](javascript:alert) <img src=x>'
  events[210].emotions=[[3,'worried'],[events[210].body.indexOf('Bold'),'happy'],[events[210].body.indexOf('`'),'neutral']]
  events.push(branch)
  const writes=[], stops=[], reads=[], errors=[]
  const live={session_id:id(),run_id:id(),thread_id:null}
  let runs=tasks, unread=3, questions=[], echo=false
  const base='/api/chat/horizon'
  const server=createServer(async(req,res)=>{
    const {pathname,searchParams:q}=new URL(req.url,'http://localhost')
    const json=data=>res.end(JSON.stringify(data))
    if(pathname==='/api/profile') return json({owner:true})
    if(pathname==='/api/chat/sessions') return json([])
    if(pathname===photo) return res.writeHead(200,{'Content-Type':'image/png'}).end(png)
    if(pathname===base) return json({timeline_id})
    if(pathname===base+'/feed') {
      const source=q.has('thread')?[branch]:events
      const start=source.findIndex(e=>e.id===q.get('after'))+1
      const page=source.slice(start,start+100)
      return json({events:echo&&!page.length?[source.at(-1)]:page,has_more:start+100<source.length,
        cursor:page.at(-1)?.id??q.get('after'),active_runs:runs,questions,unread})
    }
    if(pathname===`/api/chat/sessions/${live.session_id}/events`) {
      res.writeHead(200,{'Content-Type':'text/event-stream'})
      return res.write(`data: ${JSON.stringify({...live,type:'snapshot',busy:true,revision:1,live:{current:{text:'Partial reply'}}})}\n\n`)
    }
    if(req.method==='POST' && pathname.endsWith('/stop')) {
      stops.push(pathname)
      runs=[]
      res.writeHead(202).end()
      return
    }
    if(req.method==='POST' && pathname===base+'/read') {
      let text='';for await(const chunk of req) text+=chunk
      reads.push(JSON.parse(text))
      unread=0
      return res.writeHead(204).end()
    }
    if(req.method==='POST' && pathname===base+'/messages') {
      const body=new Response(req,{headers:req.headers})
      let payload, files=[]
      if(req.headers['content-type'].startsWith('multipart/form-data')) {
        const form=await body.formData()
        payload=JSON.parse(form.get('payload'))
        for(const f of form.getAll('file')) files.push([f.name,await f.text()])
      } else payload=await body.json()
      writes.push({payload,files})
      if(writes.length===1) return res.writeHead(503).end()
      return json({request_id:payload.request_id,session_id:id(),thread_id:payload.thread})
    }
    res.writeHead(404).end()
  }).listen(0,'127.0.0.1')
  t.after(()=>server.close())
  await once(server,'listening')
  const page=await openPreview(`http://127.0.0.1:${server.address().port}`,true)
  t.after(()=>page.context().browser().close())
  page.on('pageerror',e=>errors.push(e.message))
  page.setDefaultTimeout(7000)
  await page.setViewportSize({width:375,height:760})
  await page.addInitScript(()=>{
    Object.defineProperty(navigator,'clipboard',{value:{writeText:async text=>{window.copied=text}}})
    window.states=[]
    window.addEventListener('horizon-state',e=>states.push(e.detail))
  })
  const click=name=>page.getByRole('button',{name,exact:typeof name==='string'}).click()
  const msg=page.locator('#msg'), rows=page.locator('article > div')
  const poll=async()=>{
    const next=page.waitForResponse(r=>r.url().includes('/horizon/feed'))
    await page.evaluate(()=>window.dispatchEvent(new Event('online')))
    await next
  }
  const initialRead=page.waitForResponse(r=>r.url().endsWith('/horizon/read'))
  await click('Открыть единый диалог')
  await initialRead
  assert.equal(await page.locator('article h2').count(),1)
  assert.equal(await page.locator('article h2 [data-emotion=worried]').count(),1)
  assert.equal(await page.locator('article strong [data-emotion=happy]').count(),1)
  assert.equal(await page.locator('article code [data-emotion]').count(),0)
  assert.equal(await page.locator('article li strong').count(),1)
  assert.equal(await page.locator('article a[href^="https://example.com"]').count(),1)
  assert.equal(await page.locator('article a[href^="javascript:"]').count(),0)
  const copy=page.getByRole('button',{name:'Копировать код',exact:true})
  assert.equal(await copy.count(),2)
  await copy.last().click()
  await page.waitForFunction(()=>window.copied==='second')
  await copy.first().press('Enter')
  await page.waitForFunction(()=>window.copied==='if (a < b)\n  log(a)')
  assert.equal(await page.locator('article .me img').count(),1)
  assert.doesNotMatch(await page.locator('article .me').first().innerText(),/📷/)
  await page.getByAltText('Board').scrollIntoViewIfNeeded()
  await page.waitForFunction(()=>document.querySelector('article img')?.naturalWidth===1)
  const shift=await page.getByText('History 213',{exact:true}).evaluate(async row=>{
    row.scrollIntoView({block:'start'})
    const frame=()=>new Promise(resolve=>requestAnimationFrame(resolve))
    await frame()
    const before=row.getBoundingClientRect().top
    document.querySelector('article img').style.height='120px'
    await frame()
    await frame()
    return row.getBoundingClientRect().top-before
  })
  assert.ok(Math.abs(shift)<2,`reading position shifted by ${shift}px`)
  await page.locator('main').evaluate(el=>el.scrollTop=el.scrollHeight)
  assert.deepEqual(reads,[{event_id:branch.id}])
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  assert.ok(await rows.count()<=100)
  await click('Загрузить более ранние сообщения')
  assert.ok(await rows.count()>100)
  await click('Поиск')
  await page.getByRole('searchbox').fill('History 0')
  await click('History 0')
  await page.waitForFunction(()=>document.activeElement?.textContent.startsWith('History 0'))
  await click('Действия с перепиской')
  assert.equal(await page.getByRole('link',{name:'Открыть обычный чат'}).evaluate(a=>a.pathname),'/app/chat')
  await page.keyboard.press('Escape')
  const files=['one.txt','two.txt','remove.txt'].map(name=>({name,mimeType:'text/plain',buffer:Buffer.from(name+'!')}))
  await page.locator('#file').setInputFiles({name:'board.png',mimeType:'image/png',buffer:png})
  await page.waitForFunction(()=>document.querySelector('button img')?.naturalWidth===1)
  const thumb=page.getByRole('button',{name:'Убрать: board.png'})
  assert.equal(await thumb.innerText(),'')
  assert.ok((await thumb.locator('img').boundingBox()).width>=56)
  await page.locator('#msg').fill('one\ntwo\nthree')
  assert.ok(await page.evaluate(()=>['#send','[aria-label="Прикрепить файлы"]'].every(sel=>document.querySelector('form').getBoundingClientRect().bottom-document.querySelector(sel).getBoundingClientRect().bottom<8)))
  await page.locator('#msg').fill('')
  await click('Убрать: board.png')
  assert.equal(await page.locator('button img').count(),0)
  await page.locator('#file').setInputFiles(files)
  await click('Убрать: remove.txt')
  await msg.fill('continue')
  await click('Открыть ветку: Board')
  assert.equal(await page.getByText('Убрать: one.txt').count(),0)
  await msg.fill('local draft')
  await click(/Назад/)
  assert.equal(await msg.inputValue(),'continue')
  await page.getByText('Убрать: one.txt').waitFor()
  await page.getByText('Остановить: Weather').waitFor()
  await msg.press('Enter')
  await click('Отмена')
  assert.equal(writes.length,0)
  await msg.press('Enter')
  await click('Продолжить: Weather')
  await msg.fill('another draft')
  await click('Повторить отправку')
  await page.getByText('Отправка…').waitFor({state:'hidden'})
  assert.equal(await msg.inputValue(),'another draft')
  assert.deepEqual(writes[0],writes[1])
  assert.equal(writes[0].payload.thread,tasks[1].thread_id)
  assert.ok(writes[0].payload.request_id)
  assert.deepEqual(writes[0].files,[['one.txt','one.txt!'],['two.txt','two.txt!']])
  await msg.fill('')
  await page.locator('#file').setInputFiles(files[0])
  await click('Отправить')
  await click('Независимое сообщение')
  await page.getByText('Отправка…').waitFor({state:'hidden'})
  assert.equal(writes[2].payload.independent,true)
  assert.equal(writes[2].payload.thread,undefined)
  assert.equal(writes[2].payload.text,'')
  await click('Остановить: Board')
  await page.getByText('Остановить: Weather').waitFor({state:'hidden'})
  assert.deepEqual(stops,[`${base}/threads/${tasks[0].thread_id}/runs/${tasks[0].run_id}/stop`])
  await msg.fill('not lost')
  await page.context().setOffline(true)
  await page.getByText(/Нет связи/).waitFor()
  await page.context().setOffline(false)
  await page.getByText(/Нет связи/).waitFor({state:'hidden'})
  assert.equal(await msg.inputValue(),'not lost')
  await page.locator('main').evaluate(n=>n.scrollTop=0)
  await page.waitForFunction(()=>{
    const canvas=document.querySelector('body>canvas')
    const main=document.querySelector('main')
    return main.scrollHeight>main.clientHeight && main.scrollTop===0 && canvas.style.clipPath.startsWith('inset') && parseFloat(canvas.style.getPropertyValue('--origin').split(' ')[1])<main.getBoundingClientRect().bottom
  },null,{timeout:1500})
  const event={...branch,id:id(),seq:222,kind:'outcome',body:'Finished one.txt'}
  events.push(event)
  unread=1
  await poll()
  await page.getByText('Новое сообщение ↓').waitFor()
  assert.equal(await page.getByText(/^(Новое:|Непрочитано:|К новым сообщениям)/).count(),0)
  assert.equal(reads.length,1)
  unread=0 // The other device read through the outcome.
  await poll()
  await page.getByText('Новое сообщение ↓').waitFor({state:'hidden',timeout:1200})
  assert.equal(await page.title(),'Горизонт · Кодрик')
  events.push({...event,id:id(),seq:223,source:'telegram',kind:'assistant',thread_id:null,body:'Already delivered'})
  unread=1
  await poll()
  await page.getByText('Новое сообщение ↓').waitFor()
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  const approval={...tasks[0],session_id:id(),approval_required:true}
  runs=[approval]
  await poll()
  const review=page.getByRole('link',{name:'Требуется подтверждение: Board'})
  assert.equal(await review.evaluate(a=>a.pathname),'/app/chat/'+approval.session_id)
  runs=[]
  echo=true
  questions=[{id:id(),prompt:'Next?',options:[]}]
  await poll()
  await page.getByText('Next?').waitFor()
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  const read=page.waitForResponse(r=>r.url().endsWith('/horizon/read'))
  await click('Новое сообщение ↓')
  await read
  assert.deepEqual(reads.at(-1),{event_id:events.at(-1).id})
  echo=false
  events.push({id:id(),seq:224,kind:'assistant',body:'Already visible'})
  unread=1
  await poll()
  await page.locator('article').getByText(/^Already visible/).waitFor()
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  questions=[]
  runs=[live]
  await msg.fill('')
  await poll()
  await page.locator('[data-streaming]').waitFor()
  await click('Остановить ответ')
  await page.getByRole('button',{name:'Остановить ответ'}).waitFor({state:'hidden'})
  assert.ok(await page.locator('article').getByText('Partial reply').isVisible(),'keep preview until history catches up')
  events.push({id:id(),seq:225,kind:'assistant',body:'Partial reply',stopped:true})
  await poll()
  await page.locator('.stopped').waitFor()
  assert.equal(await page.locator('article').getByText('Partial reply').count(),1)
  const states=await page.evaluate(()=>window.states)
  for(const name of ['working','error','idle','question','done']) assert.ok(states.includes(name),states.join(','))
  assert.deepEqual(errors,[])
})

test('Telegram copy consent is separate, replies stay on web, disabling returns to chat', async t=>{
  const id=()=>crypto.randomUUID(), timeline_id=id(), thread=id()
  const events=[
    {seq:1,id:id(),source:'telegram',kind:'user',body:'Private message'},
    {seq:2,id:id(),source:'telegram',kind:'assistant',body:'Private answer'},
    {seq:3,id:id(),thread_id:thread,thread_title:'Work',kind:'accepted',body:'Task'}
  ]
  const base='/api/chat/horizon', changes=[], writes=[], errors=[]
  let enrolled=false, available=true, messages=false, questions=true, deletes=0
  const server=createServer(async(req,res)=>{
    const {pathname,searchParams:q}=new URL(req.url,'http://localhost')
    const json=data=>res.end(JSON.stringify(data))
    if(pathname==='/api/profile') return json({owner:true})
    if(pathname==='/api/chat/sessions') return json([])
    if(pathname==='/app/chat') return res.end('Normal chat')
    if(pathname===base) {
      if(req.method==='DELETE') {
        if(++deletes===1) return res.writeHead(503).end()
        enrolled=messages=questions=false
        return res.writeHead(204).end()
      }
      if(req.method==='POST') enrolled=true
      return json({timeline_id:enrolled?timeline_id:null,telegram_available:available,
        telegram_questions:questions,telegram_messages:messages})
    }
    if(pathname===base+'/feed') {
      const source=q.has('thread')?events.slice(-1):events
      return json({events:q.has('after')?[]:source,cursor:source.at(-1).id,questions:[]})
    }
    let body=''; for await(const chunk of req) body+=chunk
    if(pathname===base+'/telegram/messages') {
      changes.push([req.method,JSON.parse(body)])
      if(changes.length===2) return res.writeHead(503).end()
      messages=JSON.parse(body).enabled
      return json({telegram_messages:messages})
    }
    if(pathname===base+'/messages') {
      const payload=JSON.parse(body)
      writes.push(payload)
      return json({request_id:payload.request_id,session_id:id()})
    }
    res.writeHead(404).end()
  }).listen(0,'127.0.0.1')
  t.after(()=>server.close())
  await once(server,'listening')
  const page=await openPreview(`http://127.0.0.1:${server.address().port}`,true)
  t.after(()=>page.context().browser().close())
  page.on('pageerror',e=>errors.push(e.message))
  page.setDefaultTimeout(5000)
  await page.setViewportSize({width:375,height:760})
  const click=name=>page.getByRole('button',{name,exact:typeof name==='string'}).click()
  const menu=()=>click('Действия с перепиской')
  const copy=page.getByRole('switch',{name:'Копировать сообщения из Telegram'})
  const ask=page.getByRole('switch',{name:'Вопросы в Telegram'})
  await click('Открыть единый диалог')
  await click('Включить Горизонт')
  await page.getByText(/^Private answer/).waitFor()
  await menu()
  assert.equal(await ask.getAttribute('aria-checked'),'true')
  assert.equal(await copy.getAttribute('aria-checked'),'false')
  assert.deepEqual(changes,[])
  await copy.press('Space')
  await page.getByRole('switch',{name:'Копировать сообщения из Telegram',checked:true}).waitFor()
  await page.reload()
  await page.getByText(/^Private answer/).waitFor()
  await menu()
  assert.equal(await copy.getAttribute('aria-checked'),'true')
  await copy.click()
  await page.getByText(/Не удалось изменить/).waitFor()
  assert.equal(await copy.getAttribute('aria-checked'),'true')
  await copy.click()
  await page.getByRole('switch',{name:'Копировать сообщения из Telegram',checked:false}).waitFor()
  assert.equal(await ask.getAttribute('aria-checked'),'true')
  assert.deepEqual(changes,[['PUT',{enabled:true}],['PUT',{enabled:false}],['PUT',{enabled:false}]])
  available=false
  await page.reload()
  await page.getByText(/^Private answer/).waitFor()
  await menu()
  assert.equal(await page.getByRole('switch').count(),0)
  await page.keyboard.press('Escape')
  assert.equal(await page.getByText('Копия из Telegram',{exact:true}).count(),0)
  const bubble=page.locator('article [role=group]').filter({hasText:'Private answer'})
  await page.setViewportSize({width:320,height:568})
  await page.emulateMedia({reducedMotion:'reduce'})
  await bubble.press('Enter')
  const cancelQuote=page.getByRole('button',{name:'Убрать цитату'})
  await cancelQuote.waitFor()
  assert.ok(await cancelQuote.evaluate(el=>el.getBoundingClientRect().right<=innerWidth))
  assert.ok(await page.locator('#msg').evaluate(el=>el===document.activeElement))
  assert.equal(await page.evaluate(()=>document.getAnimations().length),0)
  await cancelQuote.press('Enter')
  await cancelQuote.waitFor({state:'hidden'})
  const {x,y,width}=await bubble.boundingBox()
  async function swipe(left,dx,dy){
    for(const [type,clientX,clientY] of [['pointerdown',left,y+10],['pointerup',left+dx,y+10+dy]])
      await bubble.dispatchEvent(type,{pointerType:'touch',pointerId:7,clientX,clientY,isPrimary:true})
  }
  await swipe(x+width/2,15,0)
  await swipe(x+width/2,-75,0)
  await swipe(x+4,65,90)
  assert.equal(await page.locator("form").getByText(/Только в веб-чате, не в Telegram/).count(),0)
  await swipe(x+width/2,60,0)
  assert.ok(await page.locator("form").getByText(/Только в веб-чате, не в Telegram/).isVisible())
  const msg=page.locator('#msg')
  await msg.fill('My reply')
  await click('Открыть ветку: Work')
  await click(/Назад/)
  await page.locator("form").getByText(/Только в веб-чате, не в Telegram/).waitFor()
  const sent=page.waitForResponse(r=>r.url().endsWith(base+'/messages'))
  await msg.press('Enter')
  await sent
  assert.equal(writes.length,1)
  // The gateway uses the copied event ID to quote the canonical text in web context.
  assert.equal(writes[0].reply_to,events[1].id)
  assert.equal(writes[0].independent,undefined)
  assert.equal(writes[0].thread,undefined)
  assert.equal(writes[0].text,'My reply')
  await msg.fill('private draft')
  await menu()
  await click('Отключить Горизонт')
  await click('Отмена')
  assert.equal(deletes,0)
  await menu()
  await click('Отключить Горизонт')
  await click('Отключить и вернуться в чат')
  await page.getByText(/Не удалось отключить/).waitFor()
  assert.equal(await msg.inputValue(),'private draft')
  await page.evaluate(()=>window.addEventListener('beforeunload',()=>{
    sessionStorage.setItem('cleanup',JSON.stringify({
      draft:document.querySelector('#msg').value,
      rows:document.querySelector('article').textContent,
      switches:document.querySelectorAll('[role=switch]').length
    }))
  }))
  await click('Отключить и вернуться в чат')
  await page.getByText('Normal chat').waitFor()
  assert.deepEqual(await page.evaluate(()=>JSON.parse(sessionStorage.getItem('cleanup'))),{draft:'',rows:'',switches:0})
  assert.equal(deletes,2)
  assert.deepEqual(errors,[])
})
