import {test} from 'node:test'
import assert from 'node:assert/strict'
import {createServer} from 'node:http'
import {once} from 'node:events'
import {openPreview} from './preview.mjs'

test('automatic enrollment, web questions, pagination, thread search, drafts and explicit retry', async t=>{
  const id = ()=>crypto.randomUUID(), timeline_id=id(), thread=id()
  let enrolled=false, denied=false
  let empty=false
  const writes=[], errors=[], answers=[]
  const question={id:id(),thread_id:thread,thread_title:'Board',prompt:'Which plan?',options:['Alpha','Beta']}
  const another={...question,id:id(),prompt:'Any notes?',options:[]}
  let questions=[]
  const event=(seq,body,kind,thread_id=null)=>({seq,id:id(),body,kind,thread_id,thread_title:thread_id?'Board':null,created_at:seq})
  const welcome=event(1,'Welcome','assistant')
  const branch={...event(2,'Accepted','accepted',thread),parent_answer:welcome.id}
  const feed=[welcome,branch], detail=[branch,event(3,'Secret progress','progress',thread),
    event(4,'Long answer. '.repeat(400),'assistant',thread)]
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
        return json({timeline_id:enrolled?timeline_id:null})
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
  await page.locator('#msg:enabled').waitFor()
  assert.equal(enrolled,true)
  assert.equal(await page.getByText('Включить Горизонт').count(),0)
  await page.locator('article').getByRole('button',{name:'Открыть ветку: Board'}).waitFor()
  assert.ok(await page.locator('article .branch').first().evaluate(link=>{
    const title=link.querySelector('.branch-title')
    if(!title) return false
    const old=title.textContent
    title.textContent='Тест создания и удаления файла на Mac mini'
    const fits=title.scrollWidth>title.clientWidth && title.offsetHeight<=17 && link.scrollWidth<=link.clientWidth && getComputedStyle(title).textOverflow==='ellipsis'
    title.textContent=old
    return fits
  }))
  const actions='Действия с перепиской'
  await click(actions)
  assert.equal(await page.locator('#options').getByText('Новая ветка',{exact:true}).count(),0)
  assert.equal(await page.locator('#options').evaluate(n=>n.getBoundingClientRect().left>=0 && n.scrollWidth<=n.clientWidth),true)
  const language=page.locator('#language')
  const theme=page.locator('#theme')
  const scheme=async expected=>{
    await page.waitForFunction(value=>getComputedStyle(document.body).colorScheme===value,expected)
    const color=expected==='light'?'#eff1f5':'#161616'
    assert.deepEqual(await page.evaluate(()=>[
      getComputedStyle(document.documentElement).colorScheme,
      document.querySelector('meta[name=theme-color]')?.content,
      getComputedStyle(document.documentElement).backgroundColor===getComputedStyle(document.body).backgroundColor
    ]),[expected,color,true])
  }
  assert.equal(await theme.count(),1)
  assert.equal(await theme.inputValue(),'system')
  assert.equal(await language.count(),1)
  assert.equal(await language.inputValue(),'ru')
  await page.keyboard.press('Escape')
  await page.locator('#msg').fill('Сегодня')
  await click(actions)
  await page.emulateMedia({colorScheme:'dark'})
  await theme.selectOption('light')
  await scheme('light')
  assert.equal(await page.locator('#msg').inputValue(),'Сегодня')
  await click(actions)
  await language.selectOption('en')
  assert.equal(await page.locator('html').getAttribute('lang'),'en')
  assert.equal(await page.locator('#msg').inputValue(),'Сегодня')
  assert.equal(await page.locator('#msg').getAttribute('placeholder'),'Message Kodrik')
  await page.getByRole('button',{name:'Open thread: Board'}).waitFor()
  await page.reload()
  await click('Chat actions')
  assert.equal(await language.inputValue(),'en')
  await scheme('light')
  assert.equal(await theme.inputValue(),'light')
  assert.equal(await theme.locator('option:checked').innerText(),'Light')
  await page.emulateMedia({colorScheme:'light'})
  await theme.selectOption('dark')
  await scheme('dark')
  await click('Chat actions')
  await theme.selectOption('system')
  await scheme('light')
  await page.emulateMedia({colorScheme:'dark'})
  await scheme('dark')
  await click('Chat actions')
  await page.getByRole('button',{name:'Save conversation'}).waitFor()
  await language.selectOption('ru')
  await page.getByRole('button',{name:actions}).waitFor()
  empty=true
  await page.reload()
  await click(actions)
  await page.locator('#options:popover-open').waitFor()
    assert.equal(await page.locator('#options button,#options a').count(),2)
  empty=false
  await page.reload()
  await page.locator('article').getByRole('button',{name:'Открыть ветку: Board'}).waitFor()
  await click(actions)
  await page.keyboard.press('Escape')
  const msg=page.locator('#msg')
  const assertThreadEnd=async()=>{
    const [height,viewport,gap]=await page.locator('.thread-pane main').evaluate(el=>
      [el.scrollHeight,el.clientHeight,el.scrollHeight-el.scrollTop-el.clientHeight])
    assert.ok(height>viewport*3 && Math.abs(gap)<2,JSON.stringify({height,viewport,gap}))
  }
  await click(/Открыть ветку/)
  await page.locator('.thread-pane').getByText(/Long answer/).waitFor()
  await assertThreadEnd()
  assert.ok(await page.locator('.thread-pane header').evaluate(header=>{
    const [back,close]=header.querySelectorAll('button')
    const icon=back.querySelector('svg'), title=back.querySelector('span')
    if(!icon || !title) return false
    const original=title.textContent
    title.textContent=original.repeat(40)
    const arrow=icon.getBoundingClientRect()
    const fits=arrow.height>=20 && title.getBoundingClientRect().left-arrow.right>=8 &&
      title.scrollWidth>title.clientWidth && getComputedStyle(title).textOverflow==='ellipsis' &&
      back.getBoundingClientRect().right<=close.getBoundingClientRect().left && header.scrollWidth<=header.clientWidth
    title.textContent=original
    return fits
  }))
  await click(/Назад/)
  await click('Поиск')
  await page.getByRole('searchbox').fill('secret')
  await click(/Board · Secret/)
  await page.locator('.thread-pane [role=group]:focus').filter({hasText:'Secret progress'}).waitFor()
  await click(/Назад/)
  await click(/Открыть ветку/)
  await assertThreadEnd()
  await click(/Назад/)
  detail.pop()
  await page.reload()
  await page.locator('#msg:enabled').waitFor()
  await msg.fill('draft')
  await click('Поиск')
  await page.getByRole('searchbox').fill('secret')
  await click(/Board · Secret/)
  const threadMsg=page.locator('.thread-pane textarea')
  await page.locator('.thread-pane [role=group]:focus').filter({hasText:'Secret progress'}).waitFor()
  await threadMsg.fill('thread draft')
  await page.goBack()
  await page.getByPlaceholder('Написать Кодрику').waitFor({timeout:1500})
  assert.equal(await msg.inputValue(),'draft')
  await page.goForward()
  await page.getByPlaceholder('Ответить в ветке').waitFor({timeout:1500})
  assert.equal(await threadMsg.inputValue(),'thread draft')
  await click(/Назад/)
  await click('Поиск')
  await page.getByRole('searchbox').fill('Welcome')
  await click(/Welcome/)
  await page.locator('article [role=group]:focus').filter({hasText:'Welcome'}).waitFor({timeout:1500})
  assert.equal(await msg.inputValue(),'draft')
  assert.doesNotMatch(await page.locator('#app article').innerText(),/Secret/)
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
    await action.evaluate(el=>Promise.all(el.getAnimations().map(a=>a.finished)))
    assert.notEqual((await style()).backgroundColor,before.backgroundColor)
    await action.click()
    const search=page.getByRole('dialog',{name:'Поиск сообщений'})
    await page.getByRole('searchbox').click()
    assert.equal(await search.getByRole('button',{name:'Закрыть'}).count(),0)
    await page.mouse.click(2,2)
    await search.waitFor({state:'hidden'})
    assert.ok(await action.evaluate(el=>el===document.activeElement))
  }
  await click(/Открыть ветку/)
  assert.equal(await threadMsg.inputValue(),'thread draft')
  const progressRow=page.locator('article [role=group]').filter({hasText:'Secret progress'})
  await progressRow.press('Enter')
  const cancelReply=page.getByRole('button',{name:'Убрать цитату'})
  await cancelReply.waitFor({timeout:2000})
  await threadMsg.dispatchEvent('compositionstart')
  await threadMsg.press('Escape')
  await threadMsg.dispatchEvent('compositionend')
  assert.ok(await cancelReply.isVisible())
  await threadMsg.press('Escape')
  assert.ok(await progressRow.isVisible(),'Escape should cancel the quote before leaving the thread')
  assert.ok(!await cancelReply.isVisible())
  assert.equal(await threadMsg.inputValue(),'thread draft')
  assert.ok(await threadMsg.evaluate(el=>el===document.activeElement))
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
  await threadMsg.press('Enter')
  await click('Повторить отправку')
  await page.locator('article').getByText(/Received/).waitFor()
  assert.equal(writes.length,2)
  assert.deepEqual(writes[0],writes[1])
  assert.equal(writes[0].thread,thread)
  assert.equal(writes[0].reply_to,detail[1].id)
  await threadMsg.fill('keep this')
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
  assert.equal(await threadMsg.inputValue(),'keep this')
  assert.deepEqual(answers,[['POST',question.id,{kind:'choice',index:1}],['POST',another.id,{kind:'text',text:'some notes'}]])
  denied=true
  await page.getByText(/Доступ закрыт/).waitFor()
  assert.equal(await page.locator('#app article').innerText(),'')
  assert.equal(await page.getByText('Still open?').count(),0)
  assert.deepEqual(errors,[])
})

test('daily use: history, targeted stop, direct main send, uploads, reconnect, read and alerts', async t=>{
  const id = ()=>crypto.randomUUID(), timeline_id=id()
  const tasks=['Board','Weather'].map(title=>({thread_id:id(),run_id:id(),title}))
  const events=Array.from({length:220},(_,i)=>({id:id(),seq:i+1,kind:'assistant',body:`History ${i}`}))
  const branch={id:id(),seq:221,parent_answer:events.at(-1).id,thread_id:tasks[0].thread_id,thread_title:'Board',kind:'accepted',body:'Started'}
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
  const approval={...tasks[0],session_id:id(),approval_required:true}
  const decisions=[], actions=[], threadEvents=[branch], historyCards=[]
  const steps=['first','second','third'].map(toolCallId=>({toolCallId,run_id:approval.run_id,type:'dynamic-tool',toolName:'exec_command',state:'output-available'}))
  let liveSteps=[]
  let release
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
      const source=q.has('thread')?threadEvents:events
      const start=source.findIndex(e=>e.id===q.get('after'))+1
      const page=source.slice(start,start+100)
      return json({events:echo&&!page.length?[source.at(-1)]:page,has_more:start+100<source.length,
        approval_history:historyCards.filter(c=>page.some(e=>e.seq===c.seq)&&(!q.has('thread')||c.thread_id===q.get('thread'))),
        cursor:page.at(-1)?.id??q.get('after'),live_steps:liveSteps,active_runs:runs,approval_decisions:decisions,questions,unread})
    }
    if(req.method==='POST' && pathname.includes('/command-approvals/')) {
      actions.push([pathname,await new Response(req).json()])
      if(actions.length===1) await new Promise(resolve=>{release=resolve})
      return res.writeHead(actions.length===2?409:204).end()
    }
    const streaming=[live,approval].find(run=>pathname===`/api/chat/sessions/${run.session_id}/events`)
    if(streaming) {
      res.writeHead(200,{'Content-Type':'text/event-stream'})
      return res.write(`data: ${JSON.stringify({...streaming,type:'snapshot',busy:true,revision:1,live:{current:{text:streaming===live?'Partial reply\n\n```python\nprint("Привет")' :actions.length?'Partial branch reply':''}}})}\n\n`)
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
      if(payload.text==='Measure streaming') {
        runs=[live]
        return json({request_id:payload.request_id,session_id:live.session_id,run_id:null})
      }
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
  await page.getByRole('button',{name:'Открыть ветку: Board'}).waitFor()
  await page.locator('#app main').evaluate(n=>n.scrollTop=n.scrollHeight)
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
  const blocks=page.locator('article .code-block')
  assert.equal(await blocks.first().locator('.code-language').allTextContents().then(a=>a.join()),'JavaScript')
  assert.equal(await blocks.last().locator('.code-language,code span').count(),0)
  const keyword=blocks.first().locator('code span').first()
  await keyword.waitFor()
  assert.equal(await keyword.textContent(),'if')
  for(const colorScheme of ['dark','light']) {
    await page.emulateMedia({colorScheme})
    assert.ok(await keyword.evaluate(el=>getComputedStyle(el).color!==getComputedStyle(el.parentNode).color))
  }
  await page.emulateMedia({colorScheme:null})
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
  await page.locator('#app main').evaluate(el=>el.scrollTop=el.scrollHeight)
  assert.deepEqual(reads,[{event_id:branch.parent_answer}])
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  assert.ok(await rows.count()<=100)
  await click('Загрузить более ранние сообщения')
  assert.ok(await rows.count()>100)
  await click('Поиск')
  await page.getByRole('searchbox').fill('History 0')
  await click('History 0')
  await page.waitForFunction(()=>document.activeElement?.textContent.startsWith('History 0'))
  await click('Действия с перепиской')
  assert.doesNotMatch(await page.locator('#options').innerText(),/Открыть обычный чат|Отключить Горизонт/)
  await page.keyboard.press('Escape')
  const files=['one.txt','two.txt','remove.txt'].map(name=>({name,mimeType:'text/plain',buffer:Buffer.from(name+'!')}))
  await page.locator('#file').setInputFiles({name:'board.png',mimeType:'image/png',buffer:png})
  await page.waitForFunction(()=>document.querySelector('button:not(#home) img')?.naturalWidth===1)
  const thumb=page.getByRole('button',{name:'Убрать: board.png'})
  assert.equal(await thumb.innerText(),'')
  assert.ok((await thumb.locator('img').boundingBox()).width>=56)
  await page.locator('#msg').fill('one\ntwo\nthree')
  assert.ok(await page.evaluate(()=>['#send','[aria-label="Прикрепить файлы"]'].every(sel=>document.querySelector('form').getBoundingClientRect().bottom-document.querySelector(sel).getBoundingClientRect().bottom<8)))
  await page.locator('#msg').fill('')
  await click('Убрать: board.png')
  assert.equal(await page.locator('button:not(#home) img').count(),0)
  await page.locator('#file').setInputFiles(files)
  await click('Убрать: remove.txt')
  await msg.fill('continue')
  const focusStyle = el=>[getComputedStyle(el).outlineStyle,getComputedStyle(el.closest('form')).borderColor]
  const mainFocus = await msg.evaluate(focusStyle)
  await click('Открыть ветку: Board')
  assert.equal(await page.locator('.thread-pane').getByText('Убрать: one.txt').count(),0)
  await page.locator('.thread-pane textarea').fill('local draft')
  assert.deepEqual(await page.locator('.thread-pane textarea').evaluate(focusStyle),mainFocus)
  await click(/Назад/)
  assert.equal(await msg.inputValue(),'continue')
  await page.getByText('Убрать: one.txt').waitFor()
  assert.equal(await page.getByRole('button',{name:'Открыть ветку: Board'}).getAttribute('aria-description'),'В работе')
  await msg.press('Enter')
  assert.equal(await page.getByRole('dialog',{name:'Выберите задачу'}).count(),0)
  await msg.fill('another draft')
  await click('Повторить отправку')
  await page.getByText('Отправка…').waitFor({state:'hidden'})
  assert.equal(await msg.inputValue(),'another draft')
  assert.equal(await page.evaluate(()=>performance.getEntriesByName('horizon.send-ack').length),1)
  assert.deepEqual(writes[0],writes[1])
  assert.equal(writes[0].payload.thread,undefined)
  assert.ok(writes[0].payload.request_id)
  assert.deepEqual(writes[0].files,[['one.txt','one.txt!'],['two.txt','two.txt!']])
  await msg.fill('')
  await page.locator('#file').setInputFiles(files[0])
  await click('Отправить')
  await page.getByText('Отправка…').waitFor({state:'hidden'})
  assert.equal(writes[2].payload.thread,undefined)
  assert.equal(writes[2].payload.text,'')
  await click('Открыть ветку: Board')
  const threadMsg=page.locator('.thread-pane textarea')
  assert.equal(await threadMsg.inputValue(),'local draft')
  await threadMsg.fill('')
  await click('Остановить ответ')
  await page.getByRole('button',{name:'Остановить ответ'}).waitFor({state:'hidden'})
  await click(/Назад/)
  assert.deepEqual(stops,[`${base}/threads/${tasks[0].thread_id}/runs/${tasks[0].run_id}/stop`])
  await msg.fill('not lost')
  const chatLayout=()=>page.locator('#app main').evaluate(n=>[n.clientHeight,n.querySelector('article').getBoundingClientRect().bottom,document.querySelector('#msg').getBoundingClientRect().top])
  const connectedLayout=await chatLayout()
  await page.context().setOffline(true)
  await page.getByText(/Нет связи/).waitFor()
  assert.ok(await page.getByText(/Нет связи/).evaluate(el=>{
    const style=getComputedStyle(el), form=el.closest('form')
    const gap=form.getBoundingClientRect().top-el.getBoundingClientRect().bottom
    return style.borderWidth==='0px' && style.backgroundColor==='rgba(0, 0, 0, 0)' && gap>=0 && gap<=4 && el.scrollWidth<=el.clientWidth
  }))
  await page.getByRole('button',{name:'Повторить',exact:true}).click({trial:true})
  assert.deepEqual(await chatLayout(),connectedLayout)
  await page.context().setOffline(false)
  await page.getByText(/Нет связи/).waitFor({state:'hidden'})
  assert.deepEqual(await chatLayout(),connectedLayout)
  assert.equal(await msg.inputValue(),'not lost')
  await page.locator('#app main').evaluate(n=>n.scrollTop=0)
  await page.waitForFunction(()=>{
    const canvas=document.querySelector('body>canvas')
    const main=document.querySelector('main')
    return main.scrollHeight>main.clientHeight && main.scrollTop===0 && canvas.style.clipPath.startsWith('inset') && parseFloat(canvas.style.getPropertyValue('--origin').split(' ')[1])<main.getBoundingClientRect().bottom
  },null,{timeout:1500})
  const event={...branch,id:id(),seq:222,kind:'outcome',body:'Finished one.txt'}
  events.push(event)
  unread=1
  await poll()
  await page.getByRole('button',{name:'Новое сообщение ↓'}).waitFor()
  assert.equal(await page.getByText(/^(Новое:|Непрочитано:|К новым сообщениям)/).count(),0)
  assert.equal(reads.length,1)
  unread=0 // The other device read through the outcome.
  await poll()
  await page.getByRole('button',{name:'Новое сообщение ↓'}).waitFor({state:'hidden',timeout:1200})
  assert.equal(await page.title(),'Горизонт · Кодрик')
  events.push({...event,id:id(),seq:223,source:'telegram',kind:'assistant',thread_id:null,body:'Already delivered'})
  unread=1
  await poll()
  await page.getByRole('button',{name:'Новое сообщение ↓'}).waitFor()
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  runs=[approval]
  await poll()
  const review=page.getByRole('link',{name:'Требуется подтверждение: Board'})
  assert.equal(await review.evaluate(a=>a.pathname),'/app/chat/'+approval.session_id)
  runs=[]
  echo=true
  questions=[{id:id(),prompt:'Next?',options:[]}]
  await poll()
  await page.locator('#app').getByText('Next?').waitFor()
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  const read=page.waitForResponse(r=>r.url().endsWith('/horizon/read'))
  await click('Новое сообщение ↓')
  await read
  assert.deepEqual(reads.at(-1),{event_id:events.at(-1).id})
  echo=false
  questions=[]
  events.push({id:id(),seq:224,kind:'assistant',body:'Already visible'})
  unread=1
  await poll()
  await page.locator('#app article').getByText(/^Already visible/).waitFor()
  assert.equal(await page.getByText(/^Новое:/).count(),0)
  await msg.fill('Measure streaming')
  await msg.press('Enter')
  await page.locator('#app [data-streaming]').waitFor()
  assert.ok(await page.evaluate(()=>performance.getEntriesByName('horizon.send-first-stream-dom')[0].duration >= performance.getEntriesByName('horizon.send-ack')[0].duration))
  const liveCode=page.locator('#app [data-streaming] .code-block')
  await liveCode.getByText('Python',{exact:true}).waitFor()
  await liveCode.locator('code span').first().waitFor()
  assert.equal(await liveCode.locator('code').textContent(),'print("Привет")')
  assert.equal(await page.locator('#app [data-streaming] .branch-author').count(),0)
  await click('Остановить ответ')
  await page.getByRole('button',{name:'Остановить ответ'}).waitFor({state:'hidden'})
  assert.ok(await page.locator('#app article').getByText('Partial reply').isVisible(),'keep preview until history catches up')
  events.push({id:id(),seq:225,kind:'assistant',body:'Partial reply',stopped:true})
  await poll()
  await page.locator('#app .stopped').waitFor()
  assert.equal(await page.locator('#app article').getByText('Partial reply').count(),1)
  const args='{"id":9007199254740993123,"value":"<img src=x>'+ 'x'.repeat(500)+'"}'
  liveSteps=[steps[0],{...steps[1],state:'input-available'}]
  const command={id:id(),call_id:'second',created_at:1700000000000,run_id:approval.run_id,tool_name:'device_exec',cmd:`device_exec\n${args}\nDevice Laptop`,
    arguments_json:args,workdir:'/tmp/example',description_ru:'Я проверю историю ветки.',reason:'May delete data, overwrite work or change a live service',
    target:{label:'Laptop',tool_kind:'exec',project_root:'/project',environment:{connection_id:id(),generation:id()}}}
  const other={...tasks[1],session_id:id(),approvals:[{id:id(),cmd:'weather'}]}
  const remote={id:id(),cmd:'remote command',reason:'Command effects could not be established safely'}
  runs=[{...approval,approvals:[command]},other,{...live,approvals:[remote]}]
  await poll()
  const cards=page.locator('#app article .approval'), board=cards.filter({hasText:'Board'})
  await board.waitFor()
  assert.equal(await cards.count(),3)
  const plain=cards.filter({hasText:remote.cmd})
  assert.equal(await plain.locator('summary svg.question-icon circle').count(),1)
  for(const card of [plain,board]) {
    const title=card.locator('summary strong')
    assert.deepEqual(await card.evaluate(node=>{
      const css=getComputedStyle(node)
      return [css.borderWidth,css.borderRadius,css.padding,css.maxWidth]
    }),['0px','23px','11px 16px','86%'])
    await title.hover()
    assert.deepEqual(await title.evaluate(el=>[getComputedStyle(el).fontWeight,getComputedStyle(el).textDecorationLine]),['400','underline'])
  }
  const heading='Board · Можно продолжить?'
  assert.ok(await board.locator('summary strong > svg.branch-icon:first-child').isVisible())
  assert.ok(await page.locator('#app .branch svg.branch-icon').first().isVisible())
  assert.equal(await cards.filter({hasText:remote.cmd}).locator('.branch-icon').count(),0)
  assert.equal(await board.locator('summary strong').textContent(),heading)
  assert.equal(await cards.filter({hasText:remote.cmd}).locator('summary strong').textContent(),'Можно продолжить?')
  const stamp=board.locator('summary time')
  assert.equal(await stamp.count(),1)
  assert.equal(await stamp.getAttribute('datetime'),new Date(command.created_at).toISOString())
  assert.equal(await review.count(),0)
  assert.ok(!(await plain.textContent()).includes(remote.reason))
  assert.ok(await plain.locator('pre').isVisible())
  assert.ok(!(await board.textContent()).includes(command.reason))
  assert.ok(await board.getByText(command.description_ru,{exact:true}).isVisible())
  assert.ok(await board.locator('pre').isHidden())
  assert.ok(await board.locator('.decision').isVisible())
  await board.getByText('Подробнее',{exact:true}).click()
  assert.ok(await board.locator('pre').isVisible())
  assert.equal(await board.locator('pre').textContent(),args)
  assert.equal((await board.textContent()).split(args).length,2)
  for(const text of [command.workdir,command.tool_name,command.description_ru,'Laptop','/project',command.target.environment.generation]) {
    assert.ok((await board.textContent()).includes(text),text)
  }
  assert.equal(await board.locator('img,script').count(),0)
  assert.ok(await board.evaluate(el=>el.scrollWidth<=el.clientWidth))
  await page.getByRole('button',{name:'Открыть ветку: Board'}).last().click()
  const local=page.locator('.thread-pane article .approval')
  await local.waitFor()
  assert.equal(await local.locator('summary strong').textContent(),heading)
  const partial=page.locator('.thread-pane [data-streaming]')
  const thinking=page.locator('.thread-pane [data-thinking]')
  await thinking.waitFor({state:'attached'})
  assert.ok(await thinking.isHidden())
  assert.equal(await local.locator(':scope > summary').evaluate(el=>getComputedStyle(el).listStyleType),'none')
  assert.equal(await local.count(),1)
  const order=()=>page.locator('.thread-pane article > :is(.assistant,.approval)').evaluateAll(nodes=>nodes.map(n=>n.matches('.approval')?'approval':[...n.querySelectorAll('details')].map(d=>d.dataset.call).join(',')).filter(Boolean))
  assert.deepEqual(await order(),['first','approval'])
  await local.getByText('Разрешить').click()
  await page.waitForFunction(()=>document.querySelectorAll('#app .approval button:disabled').length===2)
  await click(/Назад/)
  await board.getByText('Отклонить').evaluate(b=>b.click())
  await msg.fill('still composing')
  assert.ok(release)
  release()
  await board.getByText('Разрешено').waitFor()
  assert.equal(await board.locator('button').count(),0)
  assert.ok(await board.locator('pre').isHidden())
  assert.ok(await stamp.isVisible())
  const inset=()=>board.evaluate(el=>el.querySelector('summary').getBoundingClientRect().top-el.getBoundingClientRect().top)
  const collapsedInset=await inset()
  await board.locator(':scope > summary').click()
  await board.locator('pre').waitFor()
  assert.equal(await inset(),collapsedInset)
  liveSteps=steps
  await page.getByRole('button',{name:'Открыть ветку: Board'}).last().click()
  await partial.getByText('Partial branch reply').waitFor()
  const label=partial.locator(':scope > .branch-author')
  assert.equal(await label.textContent(),'Сабагент')
  assert.ok(await label.isVisible())
  await partial.locator('[data-call=third]').waitFor()
  assert.deepEqual(await order(),['first','approval','second,third'])
  assert.ok(await local.locator('pre').isHidden())
  await click(/Назад/)
  const weather=cards.filter({hasText:'Weather'})
  await weather.getByText('Отклонить').click()
  await weather.getByText('Запрос больше не активен').waitFor()
  assert.deepEqual(actions,[[`/api/chat/sessions/${approval.session_id}/command-approvals/${command.id}`,{approve:true}],
    [`/api/chat/sessions/${other.session_id}/command-approvals/${other.approvals[0].id}`,{approve:false}]])
  runs=[]
  liveSteps=[]
  threadEvents.push({...branch,seq:226,id:id(),kind:'outcome',author:'worker',body:'Branch finished',steps})
  decisions.push({id:other.approvals[0].id,approve:true},{id:remote.id,approve:false})
  await poll()
  await weather.getByText('Разрешено').waitFor()
  await cards.filter({hasText:remote.cmd}).getByText('Отклонено').waitFor()
  assert.equal(await cards.locator('button').count(),0)
  assert.ok(await cards.filter({hasText:remote.cmd}).locator('pre').isHidden())
  assert.ok(await board.locator('pre').isVisible())
  assert.equal(await msg.inputValue(),'still composing')
  await page.getByRole('button',{name:'Открыть ветку: Board'}).last().click()
  await local.getByText('Разрешено').waitFor()
  await page.locator('.thread-pane').getByText('Branch finished').waitFor()
  assert.deepEqual(await order(),['first','approval','second,third'])
  assert.equal(await local.locator('button').count(),0)
  await click(/Назад/)
  await page.setViewportSize({width:1280,height:800})
  await page.locator('.thread-pane').waitFor({state:'hidden'})
  const chatSize=()=>page.locator('#app :is(article,form,textarea)').evaluateAll(nodes=>nodes.map(el=>[el.offsetWidth,getComputedStyle(el).fontSize]))
  const hoverStyle=async button=>{
    await button.hover()
    await button.evaluate(el=>Promise.all(el.getAnimations().map(a=>a.finished)))
    return button.evaluate(el=>[getComputedStyle(el).backgroundColor,el.offsetWidth,el.offsetHeight,getComputedStyle(el).borderRadius])
  }
  const checkHeader=async()=>{
    const [header,chat]=await Promise.all(['#app header','#app article'].map(sel=>page.locator(sel).boundingBox()))
    assert.deepEqual([header.x,header.width],[chat.x,chat.width])
    const more=page.locator('#more')
    await more.click()
    await page.locator('#options').evaluate(el=>Promise.all(el.getAnimations().map(a=>a.finished)))
    const menu=await page.locator('#options').boundingBox(), dots=await more.boundingBox()
    assert.ok(Math.abs(menu.x+menu.width-dots.x-dots.width)<1,JSON.stringify({menu,dots}))
    assert.ok(menu.y>=dots.y+dots.height && menu.y<=dots.y+dots.height+10)
    await page.keyboard.press('Escape')
    const style=await hoverStyle(more)
    assert.equal(style[1],style[2])
    assert.deepEqual(await hoverStyle(page.getByRole('button',{name:'Поиск',exact:true})),style)
    for(const plus of await page.getByRole('button',{name:'Прикрепить файлы'}).all()) assert.deepEqual(await hoverStyle(plus),style)
  }
  await checkHeader()
  assert.equal(await page.getByRole('button',{name:'Поиск',exact:true}).locator('svg').count(),1)
  for(const colorScheme of ['dark','light']) {
    await page.emulateMedia({colorScheme})
    const logo=page.locator('#home')
    assert.equal(await logo.textContent(),'kodrik')
    const style=await logo.evaluate(el=>{
      const css=getComputedStyle(el)
      return [css.fontFamily,css.fontWeight,css.backgroundClip,css.backgroundImage,css.borderRadius]
    })
    assert.match(style[0],/Medeo Sans/)
    assert.equal(style[1],'600')
    assert.equal(style[2],'text')
    assert.match(style[3],/linear-gradient/)
    assert.equal(style[4],'0px')
  }
  assert.ok(await page.evaluate(async()=>{
    await document.fonts.ready
    return ['#msg','#app article'].every(s=>getComputedStyle(document.querySelector(s)).fontFamily.includes('Medeo Sans')) &&
      (await document.fonts.load('17px "Medeo Sans"','Привет')).length>0 && (await document.fonts.load('13px "Medeo Mono"')).length>0
  }))
  const cdp=await page.context().newCDPSession(page)
  const layout=()=>page.locator('#app main').evaluate(el=>[el.clientHeight,el.scrollTop,el.getBoundingClientRect().top])
  const normal=await layout()
  for(const pageScaleFactor of [1.5,1]) {
    await cdp.send('Emulation.setPageScaleFactor',{pageScaleFactor})
    await page.waitForFunction(scale=>visualViewport.scale===scale,pageScaleFactor)
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))))
    assert.deepEqual(await layout(),normal)
  }
  await cdp.detach()
  const beforeSplit=await chatSize()
  const openBoard=()=>page.getByRole('button',{name:'Открыть ветку: Board'}).last().click()
  const motion=()=>page.evaluate(()=>['#app','.thread-pane'].map(selector=>{
    const el=document.querySelector(selector)
    return getComputedStyle(el).animationName
  }))
  await openBoard()
  assert.deepEqual(await motion(),['chat-left','branch-in'])
  await page.evaluate(()=>Promise.all([...document.querySelectorAll('#app,.thread-pane')]
    .flatMap(el=>el.getAnimations().map(a=>a.finished))))
  assert.equal((await page.locator('#app').boundingBox()).x,0)
  assert.deepEqual(await chatSize(),beforeSplit)
  await checkHeader()
  const pane=await page.locator('.thread-pane').boundingBox()
  assert.equal(pane.x,(await page.locator('#app').boundingBox()).width)
  assert.equal(pane.x+pane.width,1280)
  const centers=await page.locator('#home,#more,.thread-pane header button').evaluateAll(buttons=>buttons.map(button=>{
    const {y,height}=button.getBoundingClientRect()
    return y+height/2
  }))
  assert.equal(centers.length,4)
  const strokes=await page.locator('#app header [aria-label="Поиск"] svg,.thread-pane header svg').evaluateAll(icons=>icons.map(icon=>{
    const style=getComputedStyle(icon)
    return [style.stroke,Number((parseFloat(style.strokeWidth)*icon.getScreenCTM().a).toFixed(2))]
  }))
  assert.deepEqual(strokes,[strokes[0],strokes[0],strokes[0]])
  assert.ok(Math.max(...centers)-Math.min(...centers)<1,JSON.stringify(centers))
  await page.evaluate(()=>{
    window.exits=[]
    document.addEventListener('animationstart',e=>window.exits.push(e.animationName))
  })
  const cross=page.getByRole('button',{name:'Закрыть ветку'})
  assert.equal(await cross.locator('svg').count(),1)
  await cross.click()
  await page.locator('.thread-pane').waitFor({state:'hidden'})
  assert.deepEqual(await chatSize(),beforeSplit)
  const exits=await page.evaluate(()=>window.exits)
  assert.ok(exits.includes('branch-out') && exits.includes('chat-center'))
  await page.emulateMedia({reducedMotion:'reduce'})
  await openBoard()
  assert.deepEqual(await motion(),['none','none'])
  const states=await page.evaluate(()=>window.states)
  for(const name of ['working','error','idle','question','done']) assert.ok(states.includes(name),states.join(','))
  await click(/Назад/)
  await page.locator('.thread-pane').waitFor({state:'hidden'})
  historyCards.push({...approval,approval:command,approve:true,seq:branch.seq},
    {...live,approval:remote,approve:false,seq:190})
  decisions.length=0
  await page.reload()
  await page.locator('#app .branch').last().waitFor()
  assert.equal(await cards.count(),2)
  assert.ok(await board.getByText('Разрешено').isVisible())
  assert.ok(await cards.getByText('Отклонено').isVisible())
  assert.equal(await cards.locator('button').count(),0)
  await openBoard()
  await page.locator('.thread-pane').getByText('Branch finished').waitFor()
  assert.deepEqual(await order(),['first','approval','second,third'])
  assert.ok(await local.locator('pre').isHidden())
  await local.locator(':scope > summary').click()
  assert.ok(await local.locator('pre').isHidden())
  await local.getByText('Подробнее',{exact:true}).click()
  assert.equal(await local.locator('pre').innerText(),args)
  assert.equal(actions.length,2)
  assert.deepEqual(errors,[])
})

test('private Telegram shares context without toggles, replies stay on web, menu only offers chat actions', async t=>{
  const id=()=>crypto.randomUUID(), timeline_id=id(), thread=id()
  const answer=id()
  const events=[
    {seq:0,id:id(),created_at:Date.now(),source:'lxmf',kind:'user',body:'Web message'},
    {seq:1,id:id(),created_at:Date.now(),source:'telegram',kind:'user',body:'Private message'},
    {seq:2,id:answer,created_at:Date.now(),source:'telegram',kind:'assistant',body:'Private answer'},
    {seq:3,id:id(),parent_answer:answer,thread_id:thread,thread_title:'Work',kind:'accepted',body:'Task'}
  ]
  const base='/api/chat/horizon', telegramRequests=[], writes=[], errors=[]
  let enrolled=false, deletes=0, mode='review'
  const settings=[]
  const server=createServer(async(req,res)=>{
    const {pathname,searchParams:q}=new URL(req.url,'http://localhost')
    const json=data=>res.end(JSON.stringify(data))
    if(pathname==='/api/profile') return json({owner:true})
    if(pathname==='/api/chat/sessions') return json([])
    if(pathname==='/app/chat') return res.end('Normal chat')
    if(pathname===base) {
      if(req.method==='DELETE') {
        if(++deletes===1) return res.writeHead(503).end()
        enrolled=false
        return res.writeHead(204).end()
      }
      if(req.method==='POST') enrolled=true
      // Even if an older gateway advertises both settings, neither switch should return.
      return json({timeline_id:enrolled?timeline_id:null,telegram_available:true,
        telegram_questions:false,telegram_messages:false})
    }
    if(pathname.startsWith(base+'/telegram')) telegramRequests.push([req.method,pathname])
    if(pathname===base+'/feed') {
      const source=q.has('thread')?events.slice(-1):events
      return json({events:q.has('after')?[]:source,cursor:source.at(-1).id,questions:[]})
    }
    let body=''; for await(const chunk of req) body+=chunk
    if(pathname===base+'/command-audit') {
      if(req.method==='GET' && q.get('timeline_id')===timeline_id) return json({mode})
      if(req.method!=='PUT') return res.writeHead(400).end()
      const payload=JSON.parse(body)
      settings.push(payload)
      mode=payload.mode
      return res.writeHead(204).end()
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
  const checkMenu=async()=>{
    await menu()
    await page.locator('#options:popover-open').waitFor()
    await page.locator('#audit:enabled').waitFor()
    assert.equal(await audit.inputValue(),'ask')
    assert.ok(await page.locator('#options').evaluate(el=>el.scrollWidth<=el.clientWidth))
    const sizes=await page.locator("#options span, #options select").evaluateAll(items=>items.map(el=>getComputedStyle(el).fontSize))
    assert.deepEqual([...new Set(sizes)],["14px"])
    assert.equal(await page.locator('#options button,#options a').count(),2)
    assert.equal(await page.locator('#options').getByRole('switch',{includeHidden:true}).count(),0)
    assert.equal(await page.locator('#options').getByText(/Вопросы в Telegram|Копировать сообщения из Telegram/).count(),0)
    await page.keyboard.press('Escape')
  }
  await click('Открыть единый диалог')
  await page.getByText(/^Private answer/).waitFor()
  await menu()
  const audit=page.getByRole('combobox',{name:'Подтверждение действий'})
  await page.locator('#audit:enabled').waitFor()
  assert.equal(await audit.inputValue(),'review')
  page.once('dialog',d=>d.dismiss())
  await audit.selectOption('trusted')
  assert.equal(await audit.inputValue(),'review')
  assert.deepEqual(settings,[])
  await audit.selectOption('ask')
  await page.locator('#audit:enabled').waitFor()
  assert.deepEqual(settings,[{timeline_id,mode:'ask'}])
  await page.reload()
  await page.getByText(/^Private answer/).waitFor()
  await page.emulateMedia({reducedMotion:'reduce'})
  await checkMenu()
  assert.equal(await page.getByText('Копия из Telegram',{exact:true}).count(),0)
  const bubble=page.locator('article [role=group]').filter({hasText:'Private answer'})
  await page.setViewportSize({width:320,height:568})
  assert.match(await page.locator('article time').allTextContents().then(x=>x.join(' ')),/Reticulum/)
  const labels=page.locator('article time').filter({hasText:/^Telegram · /})
  assert.equal(await labels.count(),2)
  assert.ok(await labels.first().isVisible())
  assert.equal(await labels.locator('svg').count(),0)
  assert.equal(await page.locator('article [title*="Telegram"]').count(),0)
  assert.equal(await page.locator('article [role=group]').filter({hasText:'Web message'}).locator('time svg').count(),0)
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
  // The gateway uses the Telegram event ID to quote the canonical text in web context.
  assert.equal(writes[0].reply_to,answer)
  assert.equal(writes[0].independent,undefined)
  assert.equal(writes[0].thread,undefined)
  assert.equal(writes[0].text,'My reply')
  await msg.fill('private draft')
  await checkMenu()
  assert.equal(deletes,0)
  assert.equal(await msg.inputValue(),'private draft')
  assert.deepEqual(telegramRequests,[])
  assert.deepEqual(errors,[])
})

test('completed thread reopens for a follow-up; closing leaves it running and main links the result', async t=>{
  const id=()=>crypto.randomUUID(), timeline_id=id(), thread=id(), base='/api/chat/horizon'
  const answer={id:id(),seq:1,kind:'assistant',body:'Started'}
  const branch={id:id(),seq:2,kind:'accepted',body:'Task',thread_id:thread,thread_title:'Board',parent_answer:answer.id}
  const first={...branch,id:id(),seq:3,kind:'outcome',body:'Delegated result'}
  const feed=[answer,branch,first], detail=[branch,first], writes=[], stops=[]
  let runs=[]
  const server=createServer(async(req,res)=>{
    const {pathname,searchParams:q}=new URL(req.url,'http://localhost')
    const json=data=>res.end(JSON.stringify(data))
    if(pathname==='/api/profile') return json({owner:true})
    if(pathname==='/api/chat/sessions') return json([])
    if(pathname===base) return json({timeline_id})
    if(pathname===base+'/feed') {
      const source=q.get('thread')===thread?detail:feed
      const events=source.slice(source.findIndex(e=>e.id===q.get('after'))+1)
      return json({events,cursor:source.at(-1).id,has_more:false,active_runs:runs,questions:[],unread:0})
    }
    if(pathname===base+'/messages') {
      const payload=await new Response(req).json()
      writes.push(payload)
      detail.push({id:id(),seq:4,thread_id:thread,kind:'user',body:payload.text})
      runs=[{thread_id:thread,run_id:id(),title:'Board'}]
      return json({...runs[0],session_id:id(),request_id:payload.request_id})
    }
    if(pathname.endsWith('/stop')) stops.push(pathname)
    res.writeHead(404).end()
  }).listen(0,'127.0.0.1')
  t.after(()=>server.close())
  await once(server,'listening')
  const page=await openPreview(`http://127.0.0.1:${server.address().port}`,true)
  t.after(()=>page.context().browser().close())
  page.setDefaultTimeout(7000)
  const main=page.locator('#app article'), pane=page.locator('.thread-pane')
  const links=main.locator(`[data-branch="${thread}"]`)
  const poll=()=>page.evaluate(()=>window.dispatchEvent(new Event('online')))
  await page.getByRole('button',{name:'Открыть единый диалог'}).click()
  await main.locator('.branch[aria-description="Готово"]').click()
  await pane.getByText(first.body).waitFor()
  assert.equal(await main.getByText(first.body).count(),0)
  await pane.locator('textarea').fill('Follow up')
  await pane.locator('textarea').press('Enter')
  await pane.getByRole('button',{name:'Остановить ответ'}).waitFor()
  assert.deepEqual(writes.map(p=>[p.thread,p.text]),[[thread,'Follow up']])
  await pane.getByRole('button',{name:'Закрыть ветку'}).click()
  await pane.waitFor({state:'hidden'})
  await poll()
  await main.locator('.branch[aria-description="В работе"]').waitFor()
  assert.deepEqual(stops,[])
  const result={id:id(),seq:5,thread_id:thread,kind:'outcome',body:'Direct answer',reply:detail.at(-1)}
  runs=[]
  feed.push(result)
  detail.push(result)
  await poll()
  const row=main.locator('[role=group]').filter({hasText:result.body})
  await row.getByText('Follow up').waitFor()
  assert.deepEqual(await links.evaluateAll(nodes=>nodes.map(n=>n.getAttribute('aria-description'))),['Готово','Готово'])
  await row.locator('.branch').click()
  await pane.getByText(result.body).waitFor()
  await pane.getByText(first.body).waitFor()
})
