import {lexer} from './marked.js'

// Only build known DOM elements. Raw HTML and remote images stay inert.
const tags = new Map(Object.entries({paragraph:'p',strong:'strong',em:'em',del:'del',
  blockquote:'blockquote',list_item:'li',codespan:'code',br:'br',hr:'hr'}))
function attachmentImage(href) {
  const base = new URL(chatRoot+'/sessions/',location.href)
  if(!URL.canParse(href,location.href)) return
  const url = new URL(href,location.href)
  if(!url.href.startsWith(base.href)) return
  const path = url.href.slice(base.href.length)
  const match = /^([^/]+)\/attachments\/\d+\/(?:tool_)?images\/\d+$/.exec(path)
  if(match && uuid.test(match[1])) return url.href
}
function codeBlock(text) {
  const block = element('div'), pre = element('pre')
  block.className = 'code-block'
  pre.append(element('code',text))
  let timer
  const copy = button('Копировать код',async()=>{
    try {
      await navigator.clipboard.writeText(text)
      copy.textContent = 'Скопировано'
    } catch { copy.textContent = 'Не удалось скопировать' }
    clearTimeout(timer)
    timer = setTimeout(()=>copy.textContent='Копировать код',2000)
  })
  copy.setAttribute('aria-live','polite')
  block.append(copy,pre)
  return block
}
function markdown(root, source, cues) {
  // Walk the original Markdown in token order, skipping delimiters and link URLs.
  let cursor=0, index=0, mood='neutral'
  function appendText(node,text,start) {
    if(start<0 || !cues?.length) return node.append(text)
    const end=start+text.length
    while(start<end) {
      while(index<cues.length && cues[index][0]<=start) mood=cues[index++][1]
      const stop=Math.min(end,cues[index]?.[0]??end)
      const part=source.slice(start,stop)
      if(['happy','worried','surprised'].includes(mood)) {
        const span=element('span',part)
        span.dataset.emotion=mood
        node.append(span)
      } else node.append(part)
      start=stop
    }
  }
  root.className = 'markdown'
  function render(tokens, parent) {
    for(const t of tokens) {
      const start=cues?.length && t.raw ? source.indexOf(t.raw,cursor) : -1
      if(start>=0) cursor=start
      if(t.type==='space') continue
      if(t.type==='table') {
        const table = element('table')
        for(const cells of [t.header,...t.rows]) {
          const row = table.insertRow()
          for(const cell of cells) {
            const td = element(cell.header?'th':'td')
            render(cell.tokens,td)
            row.append(td)
          }
        }
        if(start>=0) cursor=start+t.raw.length
        parent.append(table)
        continue
      }
      if(t.type==='code') {
        parent.append(codeBlock(t.text))
        if(start>=0) cursor=start+t.raw.length
        continue
      }
      if(t.type==='image') {
        const src = attachmentImage(t.href)
        const alt = t.text || 'Изображение'
        if(src) {
          const image = element('img')
          image.alt = alt
          image.loading = 'lazy'
          image.onerror = ()=>image.replaceWith(alt)
          image.src = src
          parent.append(image)
        } else parent.append(alt)
        if(start>=0) cursor=start+t.raw.length
        continue
      }
      let tag = tags.get(t.type)
      if(t.type==='heading') tag = 'h'+t.depth
      if(t.type==='list') tag = t.ordered?'ol':'ul'
      if(t.type==='link' && /^https?:\/\//i.test(t.href) && URL.canParse(t.href)) tag = 'a'
      const node = tag ? element(tag) : parent
      if(tag==='a') {
        node.href = t.href
        node.target = '_blank'
        node.rel = 'noopener noreferrer'
      }
      if(tag==='ol') node.start = t.start
      if(t.items || t.tokens) render(t.items || t.tokens,node)
      else if(t.text) appendText(node,t.text,start<0 || !t.raw.includes(t.text) ? -1 : start+t.raw.indexOf(t.text))
      if(start>=0) cursor=start+t.raw.length
      if(tag) parent.append(node)
    }
  }
  const body = document.createDocumentFragment()
  try {
    render(lexer(source,{gfm:true,breaks:true}),body)
    root.replaceChildren(body)
  } catch { root.textContent = source }
}

const hosted=document.documentElement.hasAttribute('data-horizon')
const {Journal}=await import(hosted?'./portable.js':'./app.js')
import {request, uuid, watch} from './transport.js'

const chatRoot = hosted ? '../api/chat' : '/api/chat'
const base = chatRoot+'/horizon'
const branches = new Set(['accepted','needs_user','material_change','outcome'])
function element(tag, text = '') {
  const node = document.createElement(tag)
  node.textContent = text
  return node
}
function button(label, action) {
  const node = element('button', label)
  node.type = 'button'
  node.onclick = action
  return node
}
function view(id, title) {
  return {id, title, journal:new Journal(), cursor:null, nodes:new Map(), files:[], limit:80, loaded:false}
}

export function mount({msg,form,home,feed,rows,status,more,fit,atBottom,position,project}) {
  document.body.classList.add('unified')
  document.title = 'Горизонт · Кодрик'
  const main = view(null,'Кодрик'), views = new Map([[null,main]])
  let current = main, timeline, closed = false, timer, generation = 0
  const lifetime = new AbortController()
  const search = button('Поиск',openSearch)
  more.before(search)
  search.hidden = home.disabled = true
  const dialog = element('dialog'), query = element('input'), results = element('div'), count = element('div')
  query.type = 'search'
  query.placeholder = 'Поиск по диалогу и веткам'
  query.setAttribute('aria-label',query.placeholder)
  dialog.setAttribute('aria-label','Поиск сообщений')
  count.setAttribute('role','status')
  dialog.append(query,button('Закрыть',()=>dialog.close()),count,results)
  document.body.append(dialog)
  const menu = more.popoverTargetElement
  const legacy = element('a','Открыть обычный чат')
  legacy.href = '../app/chat'
  legacy.style.cssText = 'display:block;padding:10px 12px;color:var(--link)'
  menu.append(legacy)
  more.disabled = false
  menu.querySelector('#save').disabled = true
  const settings = element('div'), confirmDisable = element('dialog')
  const disable = button('Отключить Горизонт',()=>{
    menu.hidePopover()
    disableError.textContent = ''
    confirmDisable.showModal()
  })
  const disableError = element('div'), cancel = button('Отмена',()=>confirmDisable.close())
  const accept = button('Отключить и вернуться в чат',async()=>{
    if(closed || accept.disabled) return
    accept.disabled = cancel.disabled = true
    disableError.textContent = 'Отключение…'
    try {
      await api('',{method:'DELETE'},{expected:204,discard:true})
    } catch {
      if(!closed) {
        accept.disabled = cancel.disabled = false
        disableError.textContent = 'Не удалось отключить Горизонт. Попробуйте снова.'
        accept.focus()
      }
      return
    }
    close()
    status.hidden = false
    status.textContent = 'Горизонт отключён. Возврат в обычный чат…'
    location.replace(legacy.href)
  })
  disableError.setAttribute('role','status')
  confirmDisable.setAttribute('aria-label','Отключить Горизонт?')
  confirmDisable.oncancel = e=>{if(accept.disabled) e.preventDefault()}
  confirmDisable.append(element('strong','Отключить Горизонт?'),
    element('p','Вопросы в Telegram и копирование сообщений из Telegram отключатся. История сохранится. Неотправленные черновики будут потеряны.'),
    disableError,cancel,accept)
  document.body.append(confirmDisable)
  menu.style.maxWidth = 'calc(100vw - 36px)'
  menu.style.maxHeight = 'calc(100dvh - 80px)'
  menu.append(settings)
  const first = element('textarea')
  first.placeholder = 'Первое сообщение в ветке'
  first.setAttribute('aria-label',first.placeholder)
  first.rows = 3
  const create = button('Создать и отправить',()=>{
    const text = first.value.trim()
    if(!text || closed) return
    choice.close()
    first.value = ''
    enqueue({request_id:crypto.randomUUID(),new_thread:true,text},[])
  })
  first.oninput = ()=>{create.disabled = !first.value.trim()}
  const newThread = button('Новая ветка',()=>{
    menu.hidePopover()
    choice.replaceChildren(element('strong','Новая ветка'),first,create,button('Отмена',()=>choice.close()))
    first.oninput()
    choice.showModal()
    first.focus()
  })
  function telegramSetting(enabled,field,path,label,description) {
    if(typeof enabled!=='boolean') return
    const toggle = button(label,change), state = element('span')
    const help = element('div',description), error = element('div')
    help.id = field+'-help'
    help.style.cssText = 'max-width:260px;padding:0 12px 6px;color:var(--soft);font-size:14px'
    error.setAttribute('role','status')
    help.append(error)
    toggle.setAttribute('role','switch')
    toggle.setAttribute('aria-describedby',help.id)
    state.setAttribute('aria-hidden','true')
    state.style.marginLeft = 'auto'
    toggle.append(state)
    settings.append(toggle,help)
    function update(value) {
      enabled = value
      toggle.setAttribute('aria-checked',String(enabled))
      state.textContent = enabled?'Вкл.':'Выкл.'
    }
    update(enabled)
    async function change() {
      if(closed || toggle.hasAttribute('aria-disabled')) return
      toggle.setAttribute('aria-disabled','true')
      disable.disabled = true
      error.textContent = ''
      try {
        const result = await api(path,{method:'PUT',headers:{'Content-Type':'application/json'},body:JSON.stringify({enabled:!enabled})})
        if(typeof result[field]!=='boolean') throw Error()
        update(result[field])
      } catch {
        if(!closed) error.textContent = 'Не удалось изменить настройку. Попробуйте снова.'
      } finally {
        toggle.removeAttribute('aria-disabled')
        disable.disabled = !!settings.querySelector('[aria-disabled]')
      }
    }
  }
  function hint() {
    const node = element('div')
    node.className = 'hint'
    node.setAttribute('role','status')
    form.before(node)
    return node
  }
  const connection = hint(), deliveries = hint(), quote = hint()
  const activity = hint(), attachments = hint(), readError = hint()
  const announcement = hint()
  announcement.classList.add('sr-only')
  rows.setAttribute('aria-live','off') // Announce new events only, not history or search jumps.
  attachments.classList.add('previews')
  const unread = button('Новое сообщение ↓',()=>{
    if(current.id) return backToMain(true)
    feed.scrollTop=feed.scrollHeight
    feed.focus({preventScroll:true})
    markRead()
  })
  unread.hidden = true
  unread.className='new-message'
  form.before(unread)
  let runs = [], state, offline = false, reading = false, lastRead, doneTimer, alertedThrough = 0
  let emotion = 'neutral'
  function cue(value) {
    const next = ['happy','surprised','worried'].includes(value) ? value : 'neutral'
    if(next===emotion) return
    emotion = next
    window.dispatchEvent(new CustomEvent('horizon-emotion',{detail:next}))
  }
  function signal(done=false) {
    const next = closed || offline || activity.querySelector('[data-failed]') || deliveries.querySelector('[data-failed]') ? 'error'
      : questions.childElementCount || approvals.childElementCount ? 'question'
      : stream || activity.childElementCount || deliveries.childElementCount ? 'working' : done ? 'done' : 'idle'
    if(next==='idle' && state==='done' && doneTimer) return
    if((next!=='working' && next!=='done') || stopping.has(stream?.id) || (state==='done' && next==='working')) cue('neutral')
    if(next===state) return
    state = next
    window.dispatchEvent(new CustomEvent('horizon-state',{detail:next}))
    clearTimeout(doneTimer)
    if(next==='done') doneTimer = setTimeout(()=>{doneTimer=null;signal()},2000)
  }
  // Only preview the current route. The journal owns the final answer.
  // Keep the scroll position pinned; ease only the visible rows into their new positions.
  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)')
  function trackReply(follow) {
    if(!follow || !stream || reducedMotion.matches) return
    const anchor = stream.node.previousElementSibling
    if(!anchor) return
    const before = anchor.getBoundingClientRect().top
    return ()=>{
      if(!anchor.isConnected) return
      const shift = before-anchor.getBoundingClientRect().top
      if(Math.abs(shift)<1) return
      const top = feed.getBoundingClientRect().top
      for(let row=rows.lastElementChild;row;row=row.previousElementSibling) {
        if(row.getBoundingClientRect().bottom+shift<top) break
        row.animate([{translate:`0 ${shift}px`},{translate:'0 0'}],{duration:190,easing:'ease-out'})
      }
    }
  }
  let stream
  function observe(run) {
    if(stream && run && stream.session===run.session_id && !stream.controller.signal.aborted) {
      if(stream.pending) {
        stream.pending = false
        stream.id = run.run_id
        if(stream.latest?.run_id===stream.id) stream.apply(stream.latest)
        stream.latest = null
        return
      }
      if(stream.id===run.run_id) return
    }
    if(stream) {
      stream.controller.abort()
      stream.node.remove()
      stream = null
      current.nodes.get(current.speaker)?.classList.add('speaker')
    }
    if(!run) return
    cue('neutral')
    const {session_id:session,run_id:id} = run
    const controller = new AbortController(), node = element('div')
    stream = {session,id,controller,node,pending:!id,apply}
    node.className = 'assistant speaker'
    node.dataset.thinking = ''
    const text = element('div'), actions = element('div')
    actions.className = 'actions'
    text.className = 'thought'
    text.setAttribute('aria-hidden','true')
    for(let i=0;i<3;i++) text.append(element('i'))
    node.append(text,actions)
    const follow = atBottom()
    rows.querySelector('.speaker')?.classList.remove('speaker')
    rows.append(node)
    position()
    if(follow) feed.scrollTop = feed.scrollHeight
    let revision = -1
    const path = (hosted?'../':'/')+`api/chat/sessions/${session}/events`
    function finish() {
      if(controller.signal.aborted) return
      controller.abort()
      // A fresh feed decides whether to reconnect or replace the preview.
      setTimeout(()=>{if(stream?.controller===controller && !closed) poll()},400)
    }
    watch(path,controller.signal,apply,{'X-Horizon-Stream':'1'}).catch(finish)
    function apply(snapshot) {
      if(controller.signal.aborted) return
      const fast = snapshot.type==='preview'
      if((!fast && snapshot.type!=='snapshot') || snapshot.session_id!==session) return finish()
      // Admission can precede run allocation. Never render an unconfirmed run.
      if(stream.pending) {
        const previous = stream.latest
        stream.latest = snapshot
        if(snapshot.busy && snapshot.run_id && (!previous?.busy || previous.run_id!==snapshot.run_id)) poll()
        return
      }
      if(snapshot.run_id!==stream.id || !snapshot.busy || snapshot.cancel_requested) return finish()
      if(!fast) {
        if(!Number.isSafeInteger(snapshot.revision) || snapshot.revision<=revision) return
        revision = snapshot.revision
      }
      if(stopping.has(stream.id)) return
      // Emotion can change on a revision with no visible text delta.
      const live = snapshot.live?.current
      if(live && stream.attempt!=null && (live.attempt<stream.attempt ||
         (live.attempt===stream.attempt && live.text?.length<stream.body?.length))) return
      if(live) stream.attempt = live.attempt
      const failed = snapshot.blocked_reason || snapshot.phase?.Failed
      cue(state==='working' && !failed && !stopping.has(stream.id) ? live?.emotion : 'neutral')
      const body = live?.text
      if(typeof body!=='string' || !body || body===stream.body) return
      const follow = atBottom()
      const settle = trackReply(follow)
      if(!stream.body) {
        delete node.dataset.thinking
        node.dataset.streaming = ''
        text.removeAttribute('aria-hidden')
      }
      stream.body = body
      markdown(text,body)
      if(!node.isConnected) {
        rows.querySelector('.speaker')?.classList.remove('speaker')
        rows.append(node)
      }
      signal()
      window.dispatchEvent(new CustomEvent('horizon-state',{detail:state}))
      if(follow) feed.scrollTop = feed.scrollHeight
      settle?.()
      position()
    }
  }
  function showRuns(snapshot) {
    const active = (snapshot??[]).filter(r=>uuid.test(r.thread_id) && uuid.test(r.run_id) && (!current.id || current.id===r.thread_id))
    if(JSON.stringify(runs)===JSON.stringify(active)) return
    runs = active
    const focused = activity.contains(document.activeElement)
    activity.replaceChildren()
    for(const {thread_id,run_id,title} of runs) {
      const stop = button('Остановить: '+title,async()=>{
        if(closed || stop.disabled || !stop.isConnected) return
        delete stop.dataset.failed
        if(stream?.id===run_id && stream.body) stream.hold=performance.now()+3000
        stopping.add(run_id)
        syncSend()
        stop.disabled = true
        signal()
        stop.textContent = 'Останавливается: '+title
        try {
          await api(`/threads/${thread_id}/runs/${run_id}/stop`,{method:'POST'},{expected:202,discard:true})
          await poll()
        } catch {
          if(stream?.id===run_id) stream.hold=false
          stop.dataset.failed = 'true'
          stop.disabled = false
          signal()
          stop.textContent = 'Не удалось остановить. Повторить: '+title
        } finally {
          stopping.delete(run_id)
          syncSend()
        }
      })
      activity.append(stop)
    }
    if(focused) msg.focus({preventScroll:true})
  }
  function updateUnread(n) {
    document.title = (n ? `(${n}) ` : '')+'Горизонт · Кодрик'
    if(!n) readError.replaceChildren()
    unread.hidden = !n
  }
  async function markRead() {
    if(closed || reading || current!==main || document.hidden || !atBottom() || dialog.open || choice.open || confirmDisable.open || unread.hidden) return
    const id = main.lastID, node = main.nodes.get(id)
    if(!node?.isConnected || id===lastRead || node.getBoundingClientRect().top>=feed.getBoundingClientRect().bottom) return
    reading = true
    try {
      await api('/read',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({event_id:id})},{discard:true})
      lastRead = id
      if(main.lastID===id) updateUnread(0)
      readError.replaceChildren()
    } catch {
      if(!closed) readError.replaceChildren('Не удалось отметить прочитанным.',button('Повторить',markRead))
    } finally {
      reading = false
      if(main.lastID!==id) markRead()
    }
  }
  document.addEventListener('visibilitychange',markRead)
  feed.addEventListener('scroll',markRead)
  dialog.addEventListener('close',markRead)
  const choice = element('dialog')
  choice.setAttribute('aria-label','Выберите задачу')
  choice.onclose = markRead
  document.body.append(choice)
  const picker = document.querySelector('#file'), send = form.querySelector('#send')
  const attach = button('＋',()=>picker.click())
  attach.setAttribute('aria-label','Прикрепить файлы')
  quote.className='quote'
  form.prepend(quote,attach)
  picker.multiple = true
  picker.onchange = ()=>{addFiles(picker.files);picker.value=''}
  function addFiles(files) {
    if(closed || msg.disabled || !files.length) return
    current.files.push(...files)
    preview()
    msg.focus()
  }
  form.onpaste = e=>{
    if(e.clipboardData.files.length) {e.preventDefault();addFiles(e.clipboardData.files)}
  }
  document.addEventListener('dragover',e=>{if(e.dataTransfer.types.includes('Files')) e.preventDefault()})
  document.addEventListener('drop',e=>{
    if(e.dataTransfer.files.length) {e.preventDefault();addFiles(e.dataTransfer.files)}
  })
  const arrow = send.querySelector('path'), original = arrow.getAttribute('d')
  const stopping = new Set()
  function stopTarget() {
    if(msg.value.trim() || current.files.length || closed) return
    return current.runs?.find(r=>r.thread_id===current.id && uuid.test(r.run_id) && (current.id || uuid.test(r.session_id)))
  }
  send.addEventListener('click',async e=>{
    if(send.type!=='button') return
    e.preventDefault()
    const run = stopTarget()
    if(!run || send.disabled) return
    if(run.thread_id) return activity.children[runs.findIndex(r=>r.run_id===run.run_id)]?.click()
    const {session_id,run_id} = run
    if(stream?.id===run_id && stream.body) stream.hold=performance.now()+3000
    stopping.add(run_id)
    signal()
    syncSend()
    try {
      await api(`/sessions/${session_id}/runs/${run_id}/stop`,{method:'POST'},{expected:202,discard:true,root:chatRoot})
    } catch(error) {
      if(stream?.id===run_id) stream.hold=false
      if(!closed && error.status!==409) announcement.textContent = 'Не удалось остановить ответ. Попробуйте снова.'
    } finally {
      if(!closed) await poll()
      stopping.delete(run_id)
      syncSend()
    }
  })
  function syncSend() {
    attach.disabled = msg.disabled
    const run = stopTarget()
    send.type = run?'button':'submit'
    send.title = run?'Остановить ответ':'Отправить'
    send.setAttribute('aria-label',send.title)
    arrow.setAttribute('d',run?'M6 6H18V18H6Z':original)
    arrow.style.fill = run?'currentColor':'none'
    send.style.visibility = !run && !msg.value.trim() && !current.files.length ? 'hidden' : ''
    send.disabled = msg.disabled || (run?stopping.has(run.run_id):!msg.value.trim() && !current.files.length)
  }
  const layout = fit
  fit = ()=>{layout();syncSend()}
  msg.addEventListener('input',syncSend)
  window.addEventListener('resize',syncSend)
  window.visualViewport?.addEventListener('resize',syncSend)
  syncSend()
  const sentPhotos = new Map()
  const isPhoto = file=>/^image\/(jpeg|png|gif|webp)$/.test(file.type)
  function preview() {
    attachments.replaceChildren()
    current.files.forEach((file,i)=>{
      const remove = button('Убрать: '+file.name,()=>{
        current.files.splice(i,1)
        preview()
        attach.focus()
      })
      if(isPhoto(file)) {
        const image = element('img')
        image.alt = ''
        remove.className = 'thumbnail'
        remove.setAttribute('aria-label',remove.textContent)
        remove.textContent = ''
        image.width = image.height = 64
        const url = URL.createObjectURL(file)
        image.onload = image.onerror = ()=>URL.revokeObjectURL(url)
        image.src = url
        remove.prepend(image)
      }
      attachments.append(remove)
    })
    fit()
  }
  const approvals = hint()
  function showApprovals(snapshot) {
    const pending = snapshot.filter(r=>r.approval_required && uuid.test(r.session_id))
    const key = JSON.stringify(pending)
    if(approvals.dataset.key===key) return
    approvals.dataset.key = key
    approvals.replaceChildren()
    for(const run of pending) {
      const link = element('a','Требуется подтверждение: '+(run.title||'Кодрик'))
      link.href = legacy.href+'/'+run.session_id
      link.target = '_blank'
      link.rel = 'noopener'
      link.style.color = 'var(--link)'
      approvals.append(link)
    }
  }
  const questions = hint(), cards = new Map(), resolved = new Set()
  questions.style.maxHeight = '30dvh'
  function removeCard(card) {
    const focused = card.contains(document.activeElement)
    card.remove()
    if(focused) msg.focus({preventScroll:true})
  }
  function questionCard({id,thread_title,prompt,options}) {
    const card = element('section'), input = element('input'), error = element('div')
    card.style.width = '100%'
    if(thread_title) card.append(element('strong',thread_title))
    card.append(element('div',prompt))
    input.placeholder = 'Свой ответ'
    input.setAttribute('aria-label',prompt)
    input.style.cssText = 'font:inherit;padding:8px;max-width:100%'
    const controls = element('div')
    controls.className = 'actions'
    options.forEach((label,index)=>controls.append(button(label,()=>answer({kind:'choice',index}))))
    function submit() {
      const text = input.value.trim()
      if(text) answer({kind:'text',text})
    }
    input.onkeydown = e=>{
      if(e.key==='Enter' && !e.isComposing) { e.preventDefault(); submit() }
    }
    controls.append(input,button('Отправить ответ',submit))
    card.append(controls,error)
    async function answer(payload) {
      if(closed || !card.isConnected || input.readOnly || resolved.has(id)) return
      input.readOnly = true
      for(const b of controls.querySelectorAll('button')) b.disabled = true
      error.textContent = ''
      try {
        await api('/questions/'+encodeURIComponent(id),{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(payload)})
      } catch(e) {
        if(closed) return
        if(e.status!==409) {
          input.readOnly = false
          for(const b of controls.querySelectorAll('button')) b.disabled = false
          error.textContent = 'Не удалось отправить ответ. Попробуйте снова.'
          return
        }
      }
      // A concurrent feed (including another view) can still contain this ID.
      resolved.add(id)
      cards.delete(id)
      removeCard(card)
      poll()
    }
    return card
  }
  function showQuestions(snapshot) {
    const visible = new Set()
    for(const q of snapshot) {
      if(resolved.has(q.id) || (current.id && q.thread_id!==current.id)) continue
      if(!cards.has(q.id)) cards.set(q.id,questionCard(q))
      const card = cards.get(q.id)
      visible.add(card)
      if(!card.isConnected) questions.append(card)
    }
    for(const card of [...questions.children]) if(!visible.has(card)) removeCard(card)
  }

  function close() {
    if(closed) return
    closed = true
    clearTimeout(timer)
    observe(null)
    lifetime.abort()
    signal()
    choice.close()
    choice.replaceChildren()
    sentPhotos.clear()
    updateUnread(0)
    older.hidden = true
    for(const v of views.values()) v.files = []
    dialog.close()
    confirmDisable.close()
    menu.hidePopover()
    first.value = ''
    query.value = ''
    results.replaceChildren()
    cards.clear()
    for (const node of [approvals,questions,rows,connection,deliveries,quote,activity,attachments,announcement,readError]) node.replaceChildren()
    msg.value = ''
    search.hidden = msg.disabled = home.disabled = true
    home.textContent = 'Кодрик'
    project([],false)
    more.disabled = false
    menu.querySelector('#save').disabled = true
    home.setAttribute('aria-label','Кодрик')
    feed.setAttribute('aria-label','Диалог')
    settings.replaceChildren()
    fit()
  }
  window.addEventListener('pagehide',close)
  window.addEventListener('pageshow',e=>{if(e.persisted) location.reload()})
  async function api(path='', options={}, {expected,discard,root=base}={}) {
    try {
      const response = await request(root+path,{...options,signal:AbortSignal.any([lifetime.signal,AbortSignal.timeout(15000)])})
      if(expected && response.status!==expected) throw Error()
      const value = discard ? null : await response.json()
      if(closed) throw Error()
      return value
    } catch(error) {
      if(!closed && [401,403].includes(error.status)) {
        close()
        status.hidden = false
        status.textContent = 'Доступ закрыт. Войдите снова.'
      }
      throw error
    }
  }
  async function start(enroll=false) {
    status.textContent = 'Подключение…'
    try {
      const {timeline_id:id,telegram_available,telegram_questions,telegram_messages} = await api('',{method:enroll?'POST':'GET'})
      if(id===null && !enroll) {
        status.replaceChildren('Новая лента без переноса старых диалогов.',button('Включить Горизонт',()=>start(true)))
        return
      }
      if(!uuid.test(id)) throw Error()
      timeline = id
      if(telegram_available===true) {
        telegramSetting(telegram_questions,'telegram_questions','/telegram','Вопросы в Telegram',
          'Текст новых вопросов и варианты ответа — в личный чат владельца в Telegram.')
        telegramSetting(telegram_messages,'telegram_messages','/telegram/messages','Копировать сообщения из Telegram',
          'В веб-чат будут копироваться только новые личные сообщения владельца в Telegram и ответы Кодрика. Старые копии останутся после отключения. Ответы из веб-чата не отправляются в Telegram.')
      }
      settings.prepend(newThread)
      settings.append(disable)
      status.hidden = true
      search.hidden = false
      navigate(main)
    } catch {
      if(!closed) {offline=true;signal();status.replaceChildren('Не удалось подключиться.',button('Повторить',()=>start()))}
    }
  }
  // Coalesce polling, search indexing and navigation for each projection.
  function refresh(v) {
    return v.loading ??= load(v).finally(()=>{v.loading=null})
  }
  async function load(v) {
    let cursor = v.cursor, reset = false, snapshot
    const pending = [], cursors = new Set()
    for (;;) {
      const params = new URLSearchParams()
      if(v.id) params.set('thread',v.id)
      if(cursor) params.set('after',cursor)
      let page
      try { page = await api('/feed'+(params.size?'?'+params:'')) }
      catch(error) {
        if(error.status!==409 || !cursor || reset) throw error
        // Never merge a fresh projection from a different account.
        if((await api()).timeline_id!==timeline) {
          close()
          status.hidden = false
          status.textContent = 'Диалог изменился. Обновите страницу.'
          throw Error()
        }
        reset = true
        cursor = null
        pending.length = 0
        cursors.clear()
        continue
      }
      for(const event of page.events) {
        const {id,thread_id:t,seq,body,kind} = event
        if(!uuid.test(id) || !Number.isSafeInteger(seq) || typeof body!=='string' || (t!=null&&!uuid.test(t)) || (v.id && t!==v.id)) throw Error()
        if(v.id || (t ? branches.has(kind) : ['user','assistant'].includes(kind))) pending.push(event)
      }
      const next = page.cursor ?? page.events.at(-1)?.id ?? cursor
      if(next && !uuid.test(next)) throw Error()
      if(page.has_more && (!next || next===cursor || cursors.has(next))) throw Error()
      cursor = next
      cursors.add(cursor)
      if(!page.has_more) {
        snapshot = page
        break
      }
    }
    if(reset) {
      const old = v.journal
      v.journal = new Journal()
      v.journal.compose(old.draft(),old.reply())
      old.free()
      v.nodes.clear()
    }
    for(const e of pending) {
      const title = e.thread_title || ''
      v.journal.insert(BigInt(e.seq),e.id,e.body,title,JSON.stringify(e))
      if(!v.id && e.thread_id && !views.has(e.thread_id)) views.set(e.thread_id,view(e.thread_id,title||'Ветка'))
    }
    // A snapshot/rebase is history. The sequence watermark also covers echoed pages.
    const fresh = v.loaded && !reset ? pending.filter(e=>e.seq>v.high) : []
    for(const e of pending) v.high = Math.max(v.high??0,e.seq)
    v.high ??= 0
    v.cursor = cursor
    v.loaded = true
    v.runs = snapshot.active_runs??[]
    if(current!==v || closed) return
    const follow = atBottom() && !v.target
    const settle = trackReply(follow)
    showQuestions(snapshot.questions??[])
    const active = v.runs.find(r=>r.thread_id===v.id && uuid.test(r.session_id) && uuid.test(r.run_id))
    const answered = (reset ? pending : fresh).some(e=>e.kind==='assistant' && (e.thread_id??null)===v.id)
    // Stop can retire the run before the saved answer reaches the feed.
    if(stream?.hold>performance.now() && !answered && (!active || active.run_id===stream.id)) {
      stream.controller.abort()
    } else if(active || !stream?.pending || stream.controller.signal.aborted || performance.now()>=stream.until || answered) observe(active)
    showApprovals(v.runs)
    showRuns(v.runs)
    if(Number.isInteger(snapshot.unread)) updateUnread(snapshot.unread)

    const alert = fresh.findLast(e=>e.source!=='telegram' && ['assistant','needs_user','material_change','outcome'].includes(e.kind))
    if(alert && alert.seq>alertedThrough && snapshot.unread!==0) {
      announcement.textContent = follow ? alert.body : 'Новое сообщение'
    }
    alertedThrough = Math.max(alertedThrough,v.high)
    if(pending.length || reset) render(v,false,follow)
    else if(follow) feed.scrollTop = feed.scrollHeight
    offline = false
    signal(!alert?.stopped && (alert?.kind==='assistant' || alert?.kind==='outcome'))
    if(state==='done' && alert) cue(alert.emotion)
    settle?.()
    requestAnimationFrame(markRead)
  }
  async function poll() {
    clearTimeout(timer)
    const v = current, ticket = ++generation
    try {
      await refresh(v)
      if(closed || ticket!==generation) return
      connection.replaceChildren()
      msg.disabled = false
      fit()
    } catch(error) {
      if(closed || ticket!==generation) return
      if(error.status===404) {
        close()
        status.hidden = false
        status.replaceChildren('Диалог недоступен.',button('Повторить',()=>location.reload()))
        return
      }
      offline = true
      signal()
      msg.disabled = false
      connection.replaceChildren('Нет связи. Не удалось обновить ленту.',button('Повторить',poll))
      fit()
    }
    timer = setTimeout(poll,stream?.hold>performance.now() && !offline ? 400 : 2500)
  }
  window.addEventListener('online',()=>{if(!closed && timeline) poll()})
  function setReply(event) {
    current.journal.compose(msg.value,event?.id)
    current.replyEvent = event
    showQuote()
    msg.focus()
    fit()
  }
  function showQuote() {
    quote.replaceChildren()
    const event = current.replyEvent
    if(!event) return
    const author=event.kind==='user'?'Вы':'Кодрик'
    const title=event.source==='telegram'?author+' · Только в веб-чате, не в Telegram':'В ответ · '+author
    const preview=element('div')
    preview.append(element('strong',title),element('span',event.body))
    const cancel=button('×',()=>setReply(null))
    cancel.setAttribute('aria-label','Убрать цитату')
    quote.append(preview,cancel)
  }
  const clock=new Intl.DateTimeFormat('ru-RU',{hour:'2-digit',minute:'2-digit'})
  let wheelLockedUntil=0
  function enableReply(node,event){
    const direction=event.kind==='user'?-1:1
    const threshold=44
    let start, distance=0, timer
    function drag(px){
      if(px<=4){
        node.classList.remove('dragging')
        node.style.removeProperty('translate')
        return
      }
      node.classList.add('dragging')
      node.style.translate=`${direction*Math.min(48,px)}px 0`
    }
    function reset(){
      start=null
      distance=0
      clearTimeout(timer)
      drag(0)
    }
    node.tabIndex=0
    node.setAttribute('aria-keyshortcuts','Enter')
    node.setAttribute('aria-description','Enter — ответить на сообщение')
    node.onkeydown=ev=>{
      if(ev.target===node && ev.key==='Enter'){ev.preventDefault();setReply(event)}
    }
    node.onpointerdown=ev=>{
      if(ev.pointerType!=='touch' || !ev.isPrimary || ev.button!==0 || ev.target.closest('button,a,pre,input,table'))return
      reset()
      start=ev
      if(node.hasPointerCapture(ev.pointerId)===false && ev.isTrusted)node.setPointerCapture(ev.pointerId)
    }
    node.onpointermove=ev=>{
      if(start?.pointerId!==ev.pointerId)return
      const dx=ev.clientX-start.clientX,dy=Math.abs(ev.clientY-start.clientY)
      if(dy>12 && dy>Math.abs(dx))return reset()
      drag(direction*dx)
    }
    node.onwheel=ev=>{
      if(start || ev.ctrlKey || ev.shiftKey || ev.deltaMode!==0 || ev.target.closest('pre,table,input') || Math.abs(ev.deltaX)<=2*Math.abs(ev.deltaY))return
      const now=performance.now()
      // Ignore momentum from the same swipe, even over another bubble.
      if(now<wheelLockedUntil){
        wheelLockedUntil=now+180
        ev.preventDefault()
        return
      }
      const step=-direction*ev.deltaX
      if(step<=0 && !distance)return
      ev.preventDefault()
      distance=Math.max(0,distance+step)
      drag(distance)
      clearTimeout(timer)
      timer=setTimeout(reset,150)
      if(distance>=threshold){
        wheelLockedUntil=now+180
        setReply(event)
      }
    }
    node.onpointercancel=node.onlostpointercapture=ev=>{if(start?.pointerId===ev.pointerId)reset()}
    node.onpointerup=ev=>{
      if(start?.pointerId!==ev.pointerId)return
      const dx=ev.clientX-start.clientX,dy=Math.abs(ev.clientY-start.clientY)
      reset()
      if(direction*dx>=threshold && Math.abs(dx)>2*dy)setReply(event)
    }
  }
  function row(e) {
    const user = e.kind==='user'
    const node = element('div',e.body)
    if(user) {
      const urls = Array.isArray(e.images) ? e.images.map(attachmentImage).filter(Boolean) : []
      const local = !urls.length && sentPhotos.get(e.id)
      if(local) for(const file of local) urls.push(URL.createObjectURL(file))
      sentPhotos.delete(e.id)
      if(urls.length) {
        const gallery = element('div')
        gallery.className = 'sent-photos'
        for(const url of urls) {
          const photo = element('img')
          photo.alt = 'Изображение'
          if(local) photo.onload = photo.onerror = ()=>URL.revokeObjectURL(url)
          photo.src = url
          gallery.append(photo)
        }
        const suffix = '\n📷 Изображение'.repeat(urls.length)
        node.replaceChildren(gallery,e.body.endsWith(suffix)?e.body.slice(0,-suffix.length):e.body)
      }
    }
    if(e.kind==='assistant' || e.kind==='outcome') {
      const body = element('div')
      markdown(body,e.body,e.emotions)
      node.replaceChildren(body)
      if(e.stopped) {
        const label = element('small','Остановлено')
        label.className = 'stopped'
        if(e.body==='Остановлено') node.replaceChildren(label)
        else node.append(label)
      }
    }
    node.className = user?'me':'assistant'
    node.tabIndex = -1
    node.setAttribute('role','group')
    node.setAttribute('aria-label',user?'Вы':'Кодрик')
    const actions = element('div')
    actions.className = 'actions'
    if(!current.id && e.thread_id) {
      const target = views.get(e.thread_id)
      const link = button('⑂ '+target.title,()=>navigate(target,e.id))
      link.className = 'branch'
      link.setAttribute('aria-label','Открыть ветку: '+target.title)
      actions.append(link)
    }
    const copied = e.source==='telegram'
    if(copied) node.title = 'Из Telegram'
    if(e.reply){
      const quote=element('div')
      quote.className='history-quote'
      quote.append(element('strong',e.reply.kind==='user'?'Вы':'Кодрик'),element('span',e.reply.body))
      node.prepend(quote)
    }
    enableReply(node,e)
    if(actions.childElementCount)node.append(actions)
    if(Number.isFinite(e.created_at)){
      const date=new Date(e.created_at)
      const time=element('time',clock.format(date))
      time.dateTime=date.toISOString()
      time.title=date.toLocaleString('ru-RU')
      node.append(time)
    }
    return node
  }
  const older = button('Загрузить более ранние сообщения',()=>{
    const first = rows.firstElementChild, top = first.getBoundingClientRect().top
    current.limit += 80
    render(current,false,false)
    feed.scrollTop += first.getBoundingClientRect().top-top
    first.previousElementSibling?.focus({preventScroll:true})
  })
  older.hidden = true
  older.style.margin = 'auto'
  rows.before(older)
  function render(v, restore=false, follow=atBottom()) {
    const all = v.journal.matches('').map(JSON.parse)
    v.lastID = all.at(-1)?.id
    const index = v.target ? all.findIndex(e=>e.id===v.target) : -1
    if(index>=0) v.limit = Math.max(v.limit,all.length-index)
    // Retain the reading anchor when a live page arrives above the fold.
    if(!follow && v.nodes.size) {
      const first = all.findIndex(e=>v.nodes.has(e.id))
      if(first>=0) v.limit = Math.max(v.limit,all.length-first)
    }
    const events = all.slice(-v.limit)
    older.hidden = events.length===all.length
    const visible = new Set(events.map(e=>e.id))
    for(const [id,node] of v.nodes) if(!visible.has(id)) {node.remove();v.nodes.delete(id)}
    const speaker = events.findLast(e=>e.kind!=='user')
    v.speaker = speaker?.id
    if(restore || !v.nodes.size) rows.replaceChildren()
    events.forEach((e,i)=>{
      if(!v.nodes.has(e.id)) v.nodes.set(e.id,row(e))
      const node = v.nodes.get(e.id)
      node.classList.toggle('speaker',speaker===e && !stream)
      if(rows.children[i]!==node) rows.insertBefore(node,rows.children[i]||null)
    })
    if(stream && rows.lastElementChild!==stream.node) rows.append(stream.node)
    project(all.map(e=>({user:e.kind==='user',text:e.body})),!!v.id)
    more.disabled = false
    menu.querySelector('#save').disabled = !events.length
    const target = v.nodes.get(v.target)
    if(target) {
      target.focus({preventScroll:true})
      target.scrollIntoView({block:'center'})
      v.target = null
    } else if(restore) {
      feed.scrollTop = v.offset ?? feed.scrollHeight
      if(v.anchor?.isConnected) v.anchor.focus({preventScroll:true})
    } else if(follow) feed.scrollTop = feed.scrollHeight
    position()
  }
  // Keep drafts, thread IDs and message text out of browser history.
  let returning = false, jumpOnReturn = false
  function backToMain(jump=false,target) {
    if(returning || !current.id) return
    returning = true
    main.target = target
    jumpOnReturn = jump
    history.back()
  }
  window.addEventListener('popstate',event=>{
    returning = false
    const key = event.state?.horizonView
    const v = key && [...views.values()].find(view=>view.historyKey===key)
    navigate(v||main,v?undefined:main.target,true)
    if(jumpOnReturn && current===main) unread.click()
    jumpOnReturn = false
  },{signal:lifetime.signal})
  function navigate(v,target,restoring=false) {
    if(closed || !v) return
    current.journal.compose(msg.value,current.journal.reply())
    if(current!==v) {
      if(!restoring) {
        if(!v.id) return backToMain(false,target)
        v.historyKey ??= crypto.randomUUID()
        const state = {...history.state,horizonView:v.historyKey}
        if(current.id) history.replaceState(state,'')
        else history.pushState(state,'')
      }
      current.offset = feed.scrollTop
      current.anchor = rows.contains(document.activeElement)?document.activeElement:null
    }
    questions.replaceChildren()
    cue('neutral')
    observe(null)
    current = v
    showRuns(v.runs)
    v.target = target
    home.disabled = !v.id
    home.textContent = v.id?'‹ '+v.title:'Кодрик'
    home.setAttribute('aria-label',v.id?'Назад к диалогу: '+v.title:'Кодрик')
    feed.setAttribute('aria-label',v.id?v.title:'Диалог')
    msg.placeholder = v.id?'Ответить в ветке':'Написать Кодрику'
    msg.value = v.journal.draft()
    msg.disabled = !v.loaded
    preview()
    showQuote()
    connection.textContent = v.loaded?'':'Загрузка…'
    fit()
    if(v.id) home.focus({preventScroll:true})
    else feed.focus({preventScroll:true})
    render(v,true)
    poll()
  }
  home.onclick = ()=>backToMain()
  document.onkeydown = e=>{
    if(e.isComposing || confirmDisable.open || choice.open || dialog.open || document.querySelector(':popover-open')) return
    if(e.key!=='Escape' || e.repeat || e.defaultPrevented) return
    if(current.replyEvent) setReply(null)
    else if(current.id) backToMain()
  }
  async function deliver(payload,files,node) {
    const origin = current
    delete node.dataset.failed
    node.replaceChildren('Отправка…')
    signal()
    try {
      const options = {method:'POST'}
      if(files.length) {
        options.body = new FormData()
        options.body.append('payload',JSON.stringify(payload))
        for(const file of files) options.body.append('file',file)
      } else {
        options.headers = {'Content-Type':'application/json'}
        options.body = JSON.stringify(payload)
      }
      const ack = await api('/messages',options)
      if(ack.request_id!==payload.request_id || !uuid.test(ack.session_id) || (payload.thread && ack.thread_id!==payload.thread)) throw Error()
      if(payload.new_thread && !uuid.test(ack.thread_id)) throw Error()
      // The first feed page can precede persistence of the session's images.
      const photos = files.filter(isPhoto)
      if(!closed && photos.length && uuid.test(ack.message_id)) {
        const v = views.get(ack.thread_id??null)
        if(v) {
          sentPhotos.set(ack.message_id,photos)
          setTimeout(()=>sentPhotos.delete(ack.message_id),60000)
          if(v.nodes.delete(ack.message_id) && v===current) render(v,true)
        }
      }
      node.remove()
      if(payload.new_thread && current===origin && !closed) {
        if(!views.has(ack.thread_id)) views.set(ack.thread_id,view(ack.thread_id,Array.from(payload.text).slice(0,72).join('')))
        navigate(views.get(ack.thread_id))
        return
      }
      if(!stream && (ack.thread_id??null)===current.id && 'run_id' in ack) {
        observe({session_id:ack.session_id,run_id:null})
        stream.until = performance.now()+2000
        signal()
      }
      poll()
    } catch(error) {
      if(closed) return
      node.dataset.failed = 'true'
      const reason = error.status===409 ? 'Конфликт. Уточните задачу в ветке: '
        : error.status===413 ? 'Файл слишком большой: ' : 'Доставка не подтверждена: '
      node.replaceChildren(reason+[payload.text.slice(0,48),...files.map(f=>f.name)].join(' '),
        button('Повторить отправку',()=>deliver(payload,files,node)),button('Снять',()=>{node.remove();signal()}))
      signal()
    }
  }
  function submit(thread, independent) {
    const files = current.files
    // The web gateway quotes Telegram copies by event ID, even after unlinking.
    const payload = {request_id:crypto.randomUUID(),text:msg.value,thread,independent,reply_to:current.journal.reply()}
    msg.value = ''
    current.files = []
    preview()
    setReply(null)
    enqueue(payload,files)
  }
  function enqueue(payload,files) {
    const node = element('div')
    node.className = 'hint'
    deliveries.append(node)
    deliver(payload,files,node)
  }
  form.onsubmit = e=>{
    e.preventDefault()
    if(closed || !timeline || msg.disabled || choice.open || (!msg.value.trim() && !current.files.length)) return
    const targets = new Map(runs.map(r=>[r.thread_id,r.title]))
    if(current.id || current.journal.reply() || targets.size<2) return submit(current.id||undefined)
    choice.replaceChildren(element('strong','К какой задаче относится сообщение?'))
    for(const [id,title] of targets) choice.append(button('Продолжить: '+title,()=>{
      choice.close()
      submit(id)
    }))
    choice.append(button('Независимое сообщение',()=>{choice.close();submit(undefined,true)}),button('Отмена',()=>choice.close()))
    choice.showModal()
  }
  function find() {
    const hits = new Map()
    if(query.value.trim()) for(const v of views.values()) {
      for(const raw of v.journal.matches(query.value)) {
        const event = JSON.parse(raw)
        hits.set(event.id,event)
      }
    }
    results.replaceChildren()
    const matches = [...hits.values()]
    let offset = 0
    function batch() {
      const start = results.childElementCount
      for(const e of matches.slice(offset,offset+80)) {
        results.append(button((e.source==='telegram'?'Telegram · ':'')+(e.thread_title?e.thread_title+' · ':'')+e.body,()=>{
          dialog.close()
          navigate(views.get(e.thread_id??null),e.id)
        }))
      }
      offset += 80
      if(offset<matches.length) results.append(button('Ещё результаты',e=>{
        e.currentTarget.remove()
        batch()
      }))
      if(start) results.children[start].focus()
    }
    batch()
    count.textContent = `Найдено: ${hits.size}`
  }
  query.oninput = find
  async function openSearch() {
    dialog.showModal()
    query.focus()
    find()
    const progress = element('div','Загрузка веток…')
    progress.setAttribute('role','status')
    count.after(progress)
    dialog.addEventListener('close',()=>progress.remove(),{once:true})
    try {
      await refresh(main)
      for(const v of views.values()) {
        if(!dialog.open) break
        if(v.id) await refresh(v)
      }
      if(dialog.open) find()
      progress.remove()
    } catch {
      progress.textContent = 'Поиск неполный. Откройте поиск снова.'
    }
  }
  start()
}
