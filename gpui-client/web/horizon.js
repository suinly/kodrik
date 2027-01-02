import {language,t as tr} from './i18n.js'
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
const languages = new Map()
for(const entry of [
  'Python py python3', 'JavaScript js jsx mjs', 'TypeScript ts tsx', 'Rust rs',
  'Bash bash sh shell zsh', 'HTML html', 'CSS css', 'XML xml svg', 'JSON json',
  'SQL sql', 'YAML yaml yml', 'TOML toml', 'Markdown md', 'Dockerfile docker',
  'C c', 'Java java', 'Go go golang', 'Lua lua', 'Perl pl', 'Diff diff patch',
  'Makefile make', 'Assembly asm', 'CSV csv', 'HTTP http', 'INI ini', 'Regex regex'
]) {
  const [name,grammar,...aliases]=entry.split(' ')
  for(const key of [name.toLowerCase(),grammar,...aliases]) languages.set(key,{name,grammar})
}
async function highlight(code,text,grammar) {
  const {tokenize}=await import('./syntax.js')
  if(!code.isConnected) return
  const fragment=document.createDocumentFragment()
  await tokenize(text,grammar,(part,type)=>{
    if(!type) return fragment.append(part)
    const token=element('span',part)
    token.className='syntax-'+type
    fragment.append(token)
  })
  if(fragment.textContent===text) code.replaceChildren(fragment)
}
function codeBlock(text,info='') {
  const block = element('div'), pre = element('pre')
  block.className = 'code-block'
  const header=element('div'), code=element('code',text)
  header.className='code-header'
  pre.append(code)
  const key=info.trim().split(/\s+/,1)[0]
  if(/^[\w#+.-]{1,32}$/.test(key)) {
    const syntax=languages.get(key.toLowerCase())
    const label=element('span',syntax?.name??key)
    label.className='code-language'
    header.append(label)
    // Keep plain text available while loading, on failure and for large pastes.
    if(syntax && text.length<=32768) highlight(code,text,syntax.grammar).catch(()=>{})
  }
  let timer
  const copy = button(tr('Копировать код'),async()=>{
    try {
      await navigator.clipboard.writeText(text)
      copy.textContent = tr('Скопировано')
    } catch { copy.textContent = tr('Не удалось скопировать') }
    clearTimeout(timer)
    timer = setTimeout(()=>copy.textContent=tr('Копировать код'),2000)
  })
  copy.setAttribute('aria-live','polite')
  header.append(copy)
  block.append(header,pre)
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
        parent.append(codeBlock(t.text,t.lang))
        if(start>=0) cursor=start+t.raw.length
        continue
      }
      if(t.type==='image') {
        const src = attachmentImage(t.href)
        const alt = t.text || tr('Изображение')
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
  return {id, title, journal:new Journal(), cursor:null, nodes:new Map(), approvals:new Map(), files:[], limit:80, loaded:false}
}

export function mount({msg,form,home,feed,rows,status,more,fit,atBottom,position,project,panel}) {
  document.body.classList.add('unified')
  document.title = tr('Горизонт · Кодрик')
  const root=form.closest('#app,.thread-pane')
  let side
  const main = view(null,tr('Кодрик')), views = new Map([[null,main]])
  let current = main, timeline, closed = false, timer, generation = 0
  const lifetime = new AbortController()
  if(!panel) home.textContent = 'kodrik'
  const search = button('',openSearch)
  search.className='round-action'
  search.setAttribute('aria-label',tr('Поиск'))
  search.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10.5" cy="10.5" r="7.5"/><path d="m16 16 5 5"/></svg>'
  more?.before(search)
  search.hidden = home.disabled = true
  const dialog = element('dialog'), query = element('input'), results = element('div'), count = element('div')
  query.type = 'search'
  query.placeholder = tr('Поиск по диалогу и веткам')
  query.setAttribute('aria-label',query.placeholder)
  dialog.setAttribute('aria-label',tr('Поиск сообщений'))
  count.setAttribute('role','status')
  dialog.append(query,count,results)
  dialog.setAttribute('closedby','any')
  if(!('closedBy' in dialog)) dialog.onclick=e=>{
    const r=dialog.getBoundingClientRect()
    if(e.target===dialog && (e.clientX<r.left || e.clientX>r.right || e.clientY<r.top || e.clientY>r.bottom)) dialog.close()
  }
  document.body.append(dialog)
  const menu = more?.popoverTargetElement
  const legacy = new URL('../app/chat',location.href)
  if(more) more.disabled = false
  if(menu) menu.querySelector('#save').disabled = true
  if(menu) {
    const audit=menu.querySelector('#audit'), error=menu.querySelector('#audit-error')
    const modes={read_only:'Только просмотр',ask:'Всегда спрашивать',review:'Автоматически',trusted:'Полное доверие'}
    let saved='', busy=false
    function labels(){
      menu.querySelector('label[for=audit] span').textContent=tr('Подтверждение действий')
      audit.replaceChildren(...Object.entries(modes).map(([id,name])=>new Option(tr(name),id)))
      audit.value=saved
      error.textContent=tr('Не удалось проверить режим. Откройте меню снова.')
    }
    labels()
    window.addEventListener('horizon-language',labels,{signal:lifetime.signal})
    async function syncMode(next){
      if(!timeline || closed || busy) return
      busy=true
      audit.disabled=true
      error.hidden=true
      const path=base+'/command-audit'
      const signal=AbortSignal.any([lifetime.signal,AbortSignal.timeout(15000)])
      try {
        if(next){
          await request(path,{method:'PUT',signal,headers:{'Content-Type':'application/json'},body:JSON.stringify({timeline_id:timeline,mode:next})})
          saved=next
        } else {
          const response=await request(path+'?timeline_id='+timeline,{signal})
          const {mode}=await response.json()
          if(!Object.hasOwn(modes,mode)) throw Error()
          saved=mode
        }
      } catch {
        saved=''
        error.hidden=false
      } finally {
        audit.value=saved
        audit.disabled=!saved
        busy=false
      }
    }
    audit.onchange=()=>{
      const next=audit.value
      if(next==='trusted' && !window.confirm(tr('Кодрик сможет выполнять действия без подтверждения в основном чате и всех его ветках. Включить полное доверие?'))){
        audit.value=saved
        return
      }
      syncMode(next)
    }
    menu.addEventListener('beforetoggle',e=>{if(e.newState==='open') syncMode()},{signal:lifetime.signal})
    const align=()=>{
      const rect=more.getBoundingClientRect()
      menu.style.right=`${innerWidth-rect.right}px`
      menu.style.top=`${rect.bottom+6}px`
    }
    menu.addEventListener('beforetoggle',e=>{if(e.newState==='open') align()})
    window.addEventListener('resize',()=>{if(menu.matches(':popover-open')) align()},{signal:lifetime.signal})
  }
  if(menu) menu.style.maxWidth = 'calc(100vw - 36px)'
  if(menu) menu.style.maxHeight = 'calc(100dvh - 80px)'
  function hint() {
    const node = element('div')
    node.className = 'hint'
    node.setAttribute('role','status')
    form.before(node)
    return node
  }
  const connection = hint(), deliveries = hint(), quote = hint()
  const attachments = hint(), readError = hint()
  const announcement = hint()
  announcement.classList.add('sr-only')
  rows.setAttribute('aria-live','off') // Announce new events only, not history or search jumps.
  attachments.classList.add('previews')
  const unread = button(tr('Новое сообщение ↓'),()=>{
    if(current.id) return backToMain(true)
    feed.scrollTop=feed.scrollHeight
    feed.focus({preventScroll:true})
    markRead()
  })
  unread.hidden = true
  unread.className='new-message'
  const notices = element('div')
  notices.className = 'composer-notices'
  notices.append(unread,connection,deliveries,readError)
  form.append(notices)
  let runs = [], state, offline = false, reading = false, lastRead, doneTimer, alertedThrough = 0
  let emotion = 'neutral'
  function cue(value) {
    const next = ['happy','surprised','worried'].includes(value) ? value : 'neutral'
    if(next===emotion) return
    emotion = next
    if(!panel) window.dispatchEvent(new CustomEvent('horizon-emotion',{detail:next}))
  }
  function signal(done=false) {
    const next = closed || offline || deliveries.querySelector('[data-failed]') ? 'error'
      : questions.childElementCount || fallback.childElementCount || [...current.approvals.values()].some(c=>c.pending) ? 'question'
      : stream || runs.some(run=>run.thread_id===current.id) || deliveries.childElementCount ? 'working' : done ? 'done' : 'idle'
    if(next==='idle' && state==='done' && doneTimer) return
    if((next!=='working' && next!=='done') || stopping.has(stream?.id) || (state==='done' && next==='working')) cue('neutral')
    if(next===state) return
    state = next
    if(!panel) window.dispatchEvent(new CustomEvent('horizon-state',{detail:next}))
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
  let stream, lastFinishedRun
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
    if(current.id) addBranchAuthor(node,{author:'worker'})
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
    function finish(terminal=false) {
      if(controller.signal.aborted) return
      controller.abort()
      // A fresh feed decides whether to reconnect or replace the preview.
      const refreshFeed = ()=>{if(stream?.controller===controller && !closed) poll()}
      // A stale active_runs entry can reopen the same finished stream.
      if(terminal && stream.id && lastFinishedRun!==stream.id) {
        lastFinishedRun = stream.id
        refreshFeed()
      } else setTimeout(refreshFeed,400)
    }
    watch(path,controller.signal,apply,{'X-Horizon-Stream':'1'}).catch(()=>finish())
    function apply(snapshot) {
      if(controller.signal.aborted) return
      const fast = snapshot.type==='preview'
      if((!fast && snapshot.type!=='snapshot') || snapshot.session_id!==session) return finish()
      // Admission can precede run allocation. Never render an unconfirmed run.
      if(stream.pending) {
        const previous = stream.latest
        stream.latest = snapshot
        if(previous?.busy && !snapshot.busy) poll()
        if(snapshot.busy && snapshot.run_id && (!previous?.busy || previous.run_id!==snapshot.run_id)) poll()
        return
      }
      if(snapshot.run_id!==stream.id || !snapshot.busy || snapshot.cancel_requested) return finish(true)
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
      if(stream.sentAt!=null) {
        measure('horizon.send-first-stream-dom',stream.sentAt)
        delete stream.sentAt
      }
      if(!node.isConnected) {
        rows.querySelector('.speaker')?.classList.remove('speaker')
        rows.append(node)
      }
      signal()
      if(!panel) window.dispatchEvent(new CustomEvent('horizon-state',{detail:state}))
      if(follow) feed.scrollTop = feed.scrollHeight
      settle?.()
      position()
    }
  }
  function showRuns(snapshot) {
    const active = (snapshot??[]).filter(r=>uuid.test(r.thread_id) && uuid.test(r.run_id) && (!current.id || current.id===r.thread_id))
    runs = active
  }
  function updateBranchLinks(v) {
    if(v.id) return
    for(const link of rows.querySelectorAll('[data-branch]')) {
      const id=link.dataset.branch
      const run=runs.find(r=>r.thread_id===id)
      const status=(run?.approval_required || run?.approvals?.length) ? tr('Нужно подтверждение')
        : v.questions?.some(q=>q.thread_id===id) ? tr('Ждёт ответа')
        : run ? tr('В работе') : tr(views.get(id)?.outcome)
      const text=status?' · '+status:''
      if(link.lastElementChild.textContent!==text) link.lastElementChild.textContent=text
      link.setAttribute('aria-description',status??'')
    }
  }
  let unreadCount=0
  function updateUnread(n) {
    unreadCount=n
    if(panel) return
    document.title = (n ? `(${n}) ` : '')+tr('Горизонт · Кодрик')
    if(!n) readError.replaceChildren()
    unread.hidden = !n
  }
  async function markRead() {
    if(panel || root.inert || closed || reading || current!==main || document.hidden || !atBottom() || dialog.open || unread.hidden) return
    const id = main.lastID, node = main.nodes.get(id)
    if(!node?.isConnected || id===lastRead || node.getBoundingClientRect().top>=feed.getBoundingClientRect().bottom) return
    reading = true
    try {
      await api('/read',{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({event_id:id})},{discard:true})
      lastRead = id
      if(main.lastID===id) updateUnread(0)
      readError.replaceChildren()
    } catch {
      if(!closed) readError.replaceChildren(tr('Не удалось отметить прочитанным.'),button(tr('Повторить'),markRead))
    } finally {
      reading = false
      if(main.lastID!==id) markRead()
    }
  }
  const listen = {signal:lifetime.signal}
  document.addEventListener('visibilitychange',markRead,listen)
  feed.addEventListener('scroll',markRead)
  dialog.addEventListener('close',markRead)
  const picker = root.querySelector('input[type=file]'), send = form.querySelector('#send,.thread-send')
  const attach = button('＋',()=>picker.click())
  attach.className='round-action'
  attach.setAttribute('aria-label',tr('Прикрепить файлы'))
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
  document.addEventListener('dragover',e=>{if(e.dataTransfer.types.includes('Files')) e.preventDefault()},listen)
  root.addEventListener('drop',e=>{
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
    const {session_id,run_id} = run
    if(stream?.id===run_id && stream.body) stream.hold=performance.now()+3000
    stopping.add(run_id)
    signal()
    syncSend()
    try {
      const path=run.thread_id?`/threads/${run.thread_id}`:`/sessions/${session_id}`
      await api(`${path}/runs/${run_id}/stop`,{method:'POST'},{expected:202,discard:true,root:run.thread_id?base:chatRoot})
    } catch(error) {
      if(stream?.id===run_id) stream.hold=false
      if(!closed && error.status!==409) announcement.textContent = tr('Не удалось остановить ответ. Попробуйте снова.')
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
    send.title = run?tr('Остановить ответ'):tr('Отправить')
    send.setAttribute('aria-label',send.title)
    arrow.setAttribute('d',run?'M6 6H18V18H6Z':original)
    arrow.style.fill = run?'currentColor':'none'
    send.style.visibility = !run && !msg.value.trim() && !current.files.length ? 'hidden' : ''
    send.disabled = msg.disabled || (run?stopping.has(run.run_id):!msg.value.trim() && !current.files.length)
  }
  const layout = fit
  fit = ()=>{layout();syncSend()}
  msg.addEventListener('input',syncSend)
  window.addEventListener('resize',syncSend,listen)
  window.visualViewport?.addEventListener('resize',syncSend,listen)
  syncSend()
  const sentPhotos = new Map()
  const isPhoto = file=>/^image\/(jpeg|png|gif|webp)$/.test(file.type)
  function preview() {
    attachments.replaceChildren()
    current.files.forEach((file,i)=>{
      const remove = button(tr('Убрать: ')+file.name,()=>{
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
  // Main and the independently polling branch pane share one lock and verdict per ID.
  const decisions = panel?.decisions ?? new Map(), fallback = hint()
  notices.append(fallback)
  function updateDecision(entry, changes) {
    Object.assign(entry,changes)
    for(const refresh of entry.listeners) refresh()
  }
  function messageTime(timestamp) {
    const date=new Date(timestamp)
    const time=element('time',clock.format(date))
    time.dateTime=date.toISOString()
    time.title=date.toLocaleString(language)
    return time
  }
  function branchIcon() {
    const svg=document.createElementNS('http://www.w3.org/2000/svg','svg')
    svg.setAttribute('class','branch-icon')
    svg.setAttribute('viewBox','0 0 24 24')
    svg.setAttribute('aria-hidden','true')
    svg.innerHTML='<path d="M6 8v8m0 0c0-6 12-2 12-8"/><circle cx="6" cy="5" r="3"/><circle cx="18" cy="5" r="3"/><circle cx="6" cy="19" r="3"/>'
    return svg
  }
  function approvalCard(v,run,a,entry) {
    const node = element('details'), controls = element('div'), note = element('span')
    const summary = element('summary')
    node.open = true
    const card = {node,seq:v.high,pending:true,run:run.run_id,call:a.call_id}
    node.className = 'approval'
    const heading=element('strong',tr('Можно продолжить?'))
    if(run.thread_id) {
      const title=run.title||views.get(run.thread_id)?.title||tr('Ветка')
      heading.prepend(branchIcon(),title+' · ')
    } else {
      const icon=document.createElementNS('http://www.w3.org/2000/svg','svg')
      icon.setAttribute('class','question-icon')
      icon.setAttribute('viewBox','0 0 24 24')
      icon.setAttribute('aria-hidden','true')
      icon.innerHTML='<circle cx="12" cy="12" r="9.5"/><path d="M9 9a3 3 0 1 1 4.6 2.5Q12 12.5 12 14m0 3h.01"/>'
      heading.prepend(icon)
    }
    summary.append(heading,note)
    if(Number.isFinite(a.created_at)) summary.append(messageTime(a.created_at))
    node.append(summary)
    const description=element('div'), device=element('div'), folder=element('div')
    const ru=a.description_ru?.trim(), en=a.description?.trim()
    if(ru || en) node.append(description)
    const {label,tool_kind,project_root,environment}=a.target || {}
    const more=element('summary'), details=element('details')
    details.className='approval-info'
    details.open=!(ru || en)
    details.append(more)
    if(label) details.append(device)
    const target=[tool_kind,project_root,environment?.connection_id,environment?.generation].filter(Boolean)
    if(target.length) details.append(element('div',target.join(' · ')))
    if(a.workdir) details.append(folder)
    details.append(element('div',a.tool_name || 'exec_command'))
    // Non-shell cmd is a legacy copy of the arguments and target. Never parse large IDs.
    details.append(element('pre',typeof a.arguments_json==='string' && a.arguments_json.trim()?a.arguments_json:a.cmd))
    node.append(details)
    const yes = button(tr('Разрешить'),()=>decide(true)), no = button(tr('Отклонить'),()=>decide(false))
    controls.className = 'decision'
    controls.append(yes,no)
    note.setAttribute('role','status')
    node.append(controls)
    function refresh() {
      heading.lastChild.textContent=tr('Можно продолжить?')
      description.textContent=language==='en'?en||ru:ru||en
      more.textContent=tr('Подробнее')
      if(label) device.textContent=tr('Устройство: ')+label
      if(a.workdir) folder.textContent=tr('Рабочая папка: ')+a.workdir
      yes.textContent=tr('Разрешить')
      no.textContent=tr('Отклонить')
      if(entry.approve!==undefined && !card.resolved) {
        card.resolved = true
        node.open = false
      }
      card.pending = entry.approve===undefined && !entry.expired
      yes.disabled = no.disabled = entry.busy || !card.pending
      if(!card.pending) controls.remove()
      note.textContent = entry.approve!==undefined ? (entry.approve?tr('Разрешено'):tr('Отклонено'))
        : entry.expired ? tr('Запрос больше не активен') : entry.busy ? tr('Отправка…') : entry.error || ''
      if(!closed && current===v) signal()
    }
    card.connect = ()=>{entry.listeners.add(refresh);refresh()}
    card.disconnect = ()=>entry.listeners.delete(refresh)
    card.connect()
    async function decide(approve) {
      if(closed || current!==v || !card.pending || entry.busy) return
      updateDecision(entry,{busy:true,error:''})
      try {
        await api(`/sessions/${run.session_id}/command-approvals/${a.id}`,{
          method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify({approve})
        },{root:chatRoot,expected:204,discard:true})
        updateDecision(entry,{approve,busy:false})
      } catch(error) {
        if(error.status===409) updateDecision(entry,{expired:true,busy:false})
        else updateDecision(entry,{busy:false,error:tr('Не удалось отправить решение. Попробуйте снова.')})
      }
      if(!closed && current===v) poll()
    }
    return card
  }
  function showApprovals(v,latest=[],historyCards=[]) {
    let added = false
    for(const run of historyCards) {
      const {approval:a,approve,seq}=run
      if(!uuid.test(a?.id) || typeof approve!=='boolean' || !Number.isSafeInteger(seq) ||
        (v.id && run.thread_id!==v.id) || (a.run_id && a.run_id!==run.run_id)) continue
      const entry=decisions.get(a.id)??{listeners:new Set()}
      decisions.set(a.id,entry)
      if(entry.approve!==approve) updateDecision(entry,{approve})
      if(v.approvals.has(a.id)) continue
      const card=approvalCard(v,run,a,entry)
      card.seq=seq
      v.approvals.set(a.id,card)
      added=true
    }
    for(const {id,approve} of latest) {
      if(!uuid.test(id) || typeof approve!=='boolean') continue
      const entry = decisions.get(id)
      if(!entry) decisions.set(id,{approve,listeners:new Set()})
      else if(entry.approve!==approve) updateDecision(entry,{approve})
    }
    const active = new Set(), missing = []
    for(const run of v.runs) {
      if(v.id && run.thread_id!==v.id) continue
      const items = Array.isArray(run.approvals)?run.approvals:[]
      let incomplete = run.approval_required && !items.length
      for(const a of items) {
        if(!uuid.test(run.session_id) || !uuid.test(a?.id) || (a.run_id && a.run_id!==run.run_id) ||
          !(typeof a.arguments_json==='string' && a.arguments_json.trim() || typeof a.cmd==='string' && a.cmd.trim())) {
          incomplete = true
          continue
        }
        active.add(a.id)
        if(v.approvals.has(a.id)) continue
        const entry = decisions.get(a.id) ?? {listeners:new Set()}
        decisions.set(a.id,entry)
        v.approvals.set(a.id,approvalCard(v,run,a,entry))
        added = true
      }
      if(incomplete) missing.push([run.session_id,run.title])
    }
    for(const [id,card] of v.approvals) {
      if(card.pending && !active.has(id)) updateDecision(decisions.get(id),{expired:true})
    }
    const key = JSON.stringify(missing)
    if(fallback.dataset.key!==key) {
      fallback.dataset.key = key
      fallback.replaceChildren()
      for(const [session,title] of missing) {
        const link = element('a',tr('Требуется подтверждение: ')+(title||tr('Кодрик')))
        link.href = uuid.test(session)?legacy.href+'/'+session:new URL('../app/legacy',location.href).href
        link.target = '_blank'
        link.rel = 'noopener'
        link.style.color = 'var(--link)'
        fallback.append(link)
      }
    }
    return added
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
    input.placeholder = tr('Свой ответ')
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
    controls.append(input,button(tr('Отправить ответ'),submit))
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
          error.textContent = tr('Не удалось отправить ответ. Попробуйте снова.')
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
    side?.close()
    for(const card of current.approvals.values()) card.disconnect()
    if(!panel) decisions.clear()
    clearTimeout(timer)
    observe(null)
    lifetime.abort()
    signal()
    sentPhotos.clear()
    updateUnread(0)
    older.hidden = true
    for(const v of views.values()) v.files = []
    dialog.close()
    if(panel) dialog.remove()
    if(menu) menu.hidePopover()
    query.value = ''
    results.replaceChildren()
    cards.clear()
    for (const node of [fallback,questions,rows,connection,deliveries,quote,attachments,announcement,readError]) node.replaceChildren()
    msg.value = ''
    search.hidden = msg.disabled = home.disabled = true
    home.textContent = 'kodrik'
    project([],false)
    if(more) more.disabled = false
    if(menu) menu.querySelector('#save').disabled = true
    home.setAttribute('aria-label',tr('Кодрик'))
    feed.setAttribute('aria-label',tr('Диалог'))
    fit()
  }
  window.addEventListener('pagehide',close,listen)
  if(!panel) window.addEventListener('pageshow',e=>{if(e.persisted) location.reload()})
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
        status.textContent = tr('Доступ закрыт. Войдите снова.')
      }
      throw error
    }
  }
  async function start() {
    status.textContent = tr('Подключение…')
    try {
      let {timeline_id:id} = await api()
      if(id===null) id=(await api('',{method:'POST'})).timeline_id
      if(!uuid.test(id)) throw Error()
      timeline = id
      status.hidden = true
      search.hidden = false
      navigate(main)
    } catch {
      if(!closed) {offline=true;signal();status.replaceChildren(tr('Не удалось подключиться.'),button(tr('Повторить'),()=>start()))}
    }
  }
  // Coalesce polling, search indexing and navigation for each projection.
  function refresh(v) {
    return v.loading ??= load(v).finally(()=>{v.loading=null})
  }
  async function load(v) {
    let cursor = v.cursor, reset = false, snapshot
    const pending = [], historyCards = [], cursors = new Set()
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
          status.textContent = tr('Диалог изменился. Обновите страницу.')
          throw Error()
        }
        reset = true
        cursor = null
        pending.length = historyCards.length = 0
        cursors.clear()
        continue
      }
      for(const item of page.approval_history??[]) historyCards.push(item)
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
      if(!v.id && e.kind==='outcome' && e.reply && (e.stopped || e.failed)) {
        e.body=e.stopped?tr('Остановлено'):tr('Не удалось выполнить задачу.')
        delete e.emotions
      }
      for(const link of e.links??[]) if(!views.has(link.thread_id)) views.set(link.thread_id,view(link.thread_id,link.thread_title))
      const title = e.thread_title || ''
      v.journal.insert(BigInt(e.seq),e.id,e.body,title,JSON.stringify(e))
      if(!v.id && e.thread_id) {
        if(!views.has(e.thread_id)) views.set(e.thread_id,view(e.thread_id,title||tr('Ветка')))
        if(e.kind==='outcome') views.get(e.thread_id).outcome=e.stopped?'Остановлено':e.failed?'Ошибка':'Готово'
      }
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
    v.questions=snapshot.questions??[]
    showQuestions(v.questions)
    const active = v.runs.find(r=>r.thread_id===v.id && uuid.test(r.session_id) && uuid.test(r.run_id))
    const answered = (reset ? pending : fresh).some(e=>e.kind==='assistant' && (e.thread_id??null)===v.id)
    // Stop can retire the run before the saved answer reaches the feed.
    if(stream?.hold>performance.now() && !answered && (!active || active.run_id===stream.id)) {
      stream.controller.abort()
    } else if(active || !stream?.pending || stream.controller.signal.aborted || performance.now()>=stream.until || answered) observe(active)
    const approvalsAdded = showApprovals(v,snapshot.approval_decisions,historyCards)
    showRuns(v.runs)
    const stepsChanged = v.id && JSON.stringify(v.liveSteps)!==JSON.stringify(snapshot.live_steps)
    v.liveSteps=snapshot.live_steps??[]
    if(Number.isInteger(snapshot.unread)) updateUnread(snapshot.unread)

    const alert = fresh.findLast(e=>(v.id || !e.thread_id || (e.kind==='outcome' && e.reply)) && e.source!=='telegram' && ['assistant','needs_user','material_change','outcome'].includes(e.kind))
    if(alert && alert.seq>alertedThrough && snapshot.unread!==0) {
      announcement.textContent = follow ? alert.body : tr('Новое сообщение')
    }
    alertedThrough = Math.max(alertedThrough,v.high)
    if(approvalsAdded || stepsChanged || pending.length || reset || v.today!==new Date().toDateString()) render(v,false,follow)
    else if(follow) feed.scrollTop = feed.scrollHeight
    if(!pending.length && !reset) updateBranchLinks(v)
    offline = false
    signal(!alert?.stopped && (alert?.kind==='assistant' || alert?.kind==='outcome'))
    if(state==='done' && alert) cue(alert.emotion)
    settle?.()
    requestAnimationFrame(markRead)
  }
  async function poll() {
    if(closed || (panel && current===main)) return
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
        status.replaceChildren(tr('Диалог недоступен.'),button(tr('Повторить'),()=>location.reload()))
        return
      }
      offline = true
      signal()
      msg.disabled = false
      connection.replaceChildren(tr('Нет связи. Не удалось обновить ленту.'),button(tr('Повторить'),poll))
      fit()
    }
    timer = setTimeout(poll,stream?.hold>performance.now() && !offline ? 400 : 2500)
  }
  window.addEventListener('online',()=>{if(timeline) poll()},listen)
  function authorRole(e) {
    if(['kodrik','worker','user'].includes(e.author)) return e.author
    return e.kind==='user'?'user':'kodrik'
  }
  function authorName(e) {
    return {kodrik:tr('Кодрик'),worker:tr('Сабагент'),user:tr('Вы')}[authorRole(e)]
  }
  function addBranchAuthor(node,event) {
    const label = element('strong',authorName(event))
    label.className = 'branch-author'
    node.prepend(label)
  }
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
    const author=authorName(event)
    const title=event.source==='telegram'?author+tr(' · Только в веб-чате, не в Telegram'):tr('В ответ · ')+author
    const preview=element('div')
    preview.append(element('strong',title),element('span',event.body))
    const cancel=button('×',()=>setReply(null))
    cancel.setAttribute('aria-label',tr('Убрать цитату'))
    quote.append(preview,cancel)
  }
  let clock=new Intl.DateTimeFormat(language,{hour:'2-digit',minute:'2-digit'})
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
    node.setAttribute('aria-description',tr('Enter — ответить на сообщение'))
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
  function showSteps(node,steps,live=false) {
    let box=node.querySelector(':scope > .steps')
    const key=JSON.stringify(steps)
    if(box?.key===key || (!box && !steps.length)) return
    const opened=new Set(Array.from(box?.querySelectorAll('details[open]')??[],d=>d.dataset.call))
    box?.remove()
    box=element('div')
    box.className='steps'
    box.key=key
    for(const step of steps) {
      if(step.type==='text') {
        if(step.text?.trim()) {
          const comment=element('div')
          markdown(comment,step.text)
          box.append(comment)
        }
        continue
      }
      const details=element('details')
      details.dataset.call=step.toolCallId
      details.open=opened.has(step.toolCallId)
      const status=step.state==='output-error'?tr('Ошибка'):step.state==='output-available'?tr('Выполнено'):live?tr('Выполняется'):tr('Без результата')
      details.append(element('summary',step.toolName+' · '+status))
      for(const value of [step.input,step.output??step.errorText]) {
        if(value!==undefined) details.append(element('pre',typeof value==='string'?value:JSON.stringify(value,null,2)))
      }
      box.append(details)
    }
    const label=node.querySelector(':scope > .branch-author')
    if(label) label.after(box)
    else node.prepend(box)
  }
  // The link and its parent can arrive on separate feed pages.
  function syncLinks(node,e) {
    // Deduplicate within this message, not across follow-ups in the same thread.
    const ids=new Set((e.links??[]).map(link=>link.thread_id))
    if(e.thread_id) ids.add(e.thread_id)
    const key=[...ids].join()
    if((node.linkKey??'')===key) return
    node.linkKey=key
    const time=node.querySelector(':scope > time,:scope > .actions > time')
    node.querySelector(':scope > .actions')?.remove()
    const actions = element('div')
    actions.className = 'actions'
    for(const id of ids) {
      const target = views.get(id)
      const link = button('',()=>navigate(target))
      const title=element('span',target.title)
      title.className='branch-title'
      link.append(branchIcon(),title)
      link.className = 'branch'
      link.dataset.branch=id
      link.append(element('span'))
      link.setAttribute('aria-label',tr('Открыть ветку: ')+target.title)
      actions.append(link)
    }
    if(actions.childElementCount) node.append(actions)
    if(time) (actions.childElementCount?actions:node).append(time)
  }
  function row(e) {
    const user = authorRole(e)==='user'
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
          photo.alt = tr('Изображение')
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
        const label = element('small',tr('Остановлено'))
        label.className = 'stopped'
        if(e.body===tr('Остановлено')) node.replaceChildren(label)
        else node.append(label)
      }
    }
    node.className = user?'me':'assistant'
    node.tabIndex = -1
    node.setAttribute('role','group')
    node.setAttribute('aria-label',authorName(e))
    if(current.id && e.steps) showSteps(node,e.steps)
    if(e.reply){
      const quote=element('div')
      quote.className='history-quote'
      quote.append(element('strong',authorName(e.reply)),element('span',e.reply.body))
      node.prepend(quote)
    }
    if(current.id && e.author) addBranchAuthor(node,e)
    if(!e.before) enableReply(node,e)
    if(Number.isFinite(e.created_at)){
      const time=messageTime(e.created_at)
      if(e.source==='lxmf') time.prepend('Reticulum · ')
      if(e.source==='telegram') {
        const ns='http://www.w3.org/2000/svg'
        const plane=document.createElementNS(ns,'svg')
        plane.setAttribute('viewBox','0 0 16 16')
        plane.setAttribute('role','img')
        plane.setAttribute('aria-label','Telegram')
        const path=document.createElementNS(ns,'path')
        path.setAttribute('d','M1 7.3 14.1 2c.7-.3 1 .1.9.8l-2.2 10.5c-.1.7-.6.9-1.2.5L7 10.4l5-5.2-6.7 4.2L1 8.1q-.9-.4 0-.8')
        plane.append(path)
        time.prepend(plane)
      }
      node.append(time)
    }
    return node
  }
  const older = button(tr('Загрузить более ранние сообщения'),()=>{
    const first = rows.querySelector('[role=group]'), top = first.getBoundingClientRect().top
    current.limit += 80
    render(current,false,false)
    feed.scrollTop += first.getBoundingClientRect().top-top
    first.previousElementSibling?.focus({preventScroll:true})
  })
  older.hidden = true
  older.style.margin = 'auto'
  rows.before(older)
  // Journal outcomes arrive last. Keep earlier work above intervening messages.
  function withApprovals(all) {
    // Approval cards are boundaries within a run, not just between journal events.
    const boundaries=[...current.approvals].map(([id,card])=>({id:'approval:'+id,card}))
    return [...all,...boundaries].sort((a,b)=>(a.card?.seq??a.seq)-(b.card?.seq??b.seq))
  }
  function splitWork(all,liveSteps) {
    const result=[]
    const timeline=withApprovals(all)
    function split(steps,owner) {
      let start=0
      for(const event of timeline) {
        if(event===owner || start===steps.length) break
        let end=start
        const card=event.card
        if(card) {
          if(steps[start].run_id!==card.run) continue
          end=steps.findIndex(s=>s.toolCallId===card.call)
          // Pending calls may not have been appended to history yet.
          if(end<0) end=steps.length
        } else while(end<steps.length && steps[end].at<event.created_at) end++
        if(end>start) {
          result.push({id:`work:${owner?.id??'live'}:${event.id}`,kind:'progress',author:'worker',
            created_at:steps[start].at,body:'',steps:steps.slice(start,end),before:event.id})
          start=end
        }
        if(card?.pending && !owner) return []
      }
      return steps.slice(start)
    }
    for(const e of all) if(e.steps) e.steps=split(e.steps,e)
    if(stream) showSteps(stream.node,split(liveSteps,null),true)
    return timeline.flatMap(e=>[...result.filter(part=>part.before===e.id),e])
  }
  function render(v, restore=false, follow=atBottom()) {
    let all = v.journal.matches('').map(JSON.parse)
    if(v.id) {
      if(all.some(e=>e.id===v.target && e.kind==='accepted')) v.target=null
      all=splitWork(all.filter(e=>e.kind!=='accepted'),v.liveSteps??[])
    } else {
      // Match by the originating submission, never by position or message text.
      const answers=new Map(all.filter(e=>e.kind==='assistant').map(e=>[e.id,e]))
      all=all.filter(e=>{
        const answer=answers.get(e.parent_answer)
        if(!e.thread_id || (e.kind==='outcome' && e.reply)) return true
        if(!answer) return false
        ;(answer.links??=[]).push(e)
        if(v.target===e.id) v.target=answer.id
        return false
      })
      all=withApprovals(all)
    }
    v.lastID = all.findLast(e=>!e.card)?.id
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
    const speaker = events.findLast(e=>!e.card && authorRole(e)!=='user')
    v.speaker = speaker?.id
    if(restore || !v.nodes.size) rows.replaceChildren()
    const today=new Date(), yesterday=new Date(today)
    yesterday.setDate(today.getDate()-1)
    v.today=today.toDateString()
    const dividers=new Map([...rows.querySelectorAll(':scope > .day')].map(d=>[d.dataset.first,d]))
    let previous, i=0
    for(const e of events) {
      if(e.card) {
        if(rows.children[i]!==e.card.node) rows.insertBefore(e.card.node,rows.children[i]||null)
        i++
        continue
      }
      if(Number.isFinite(e.created_at)) {
        const date=new Date(e.created_at), day=date.toDateString()
        if(day!==previous) {
          const divider=dividers.get(e.id)??element('div')
          dividers.delete(e.id)
          divider.className='day'
          divider.dataset.first=e.id
          const label=day===v.today?tr('Сегодня'):day===yesterday.toDateString()?tr('Вчера'):
            date.toLocaleDateString(language,{day:'numeric',month:'long',year:date.getFullYear()===today.getFullYear()?undefined:'numeric'})
          if(divider.textContent!==label) divider.textContent=label
          if(rows.children[i]!==divider) rows.insertBefore(divider,rows.children[i]??null)
          i++
          previous=day
        }
      }
      if(!v.nodes.has(e.id)) v.nodes.set(e.id,row(e))
      const node = v.nodes.get(e.id)
      if(e.before) showSteps(node,e.steps,e.id.startsWith('work:live:'))
      if(!v.id) syncLinks(node,e)
      node.classList.toggle('speaker',speaker===e && !stream)
      if(rows.children[i]!==node) rows.insertBefore(node,rows.children[i]||null)
      i++
    }
    for(const [id,card] of v.approvals) if(!visible.has('approval:'+id)) card.node.remove()
    for(const divider of dividers.values()) divider.remove()
    if(stream && rows.lastElementChild!==stream.node) rows.append(stream.node)
    updateBranchLinks(v)
    project(all.filter(e=>!e.card).map(e=>({user:authorRole(e)==='user',text:e.body})),!!v.id)
    if(more) more.disabled = false
    if(menu) menu.querySelector('#save').disabled = !events.length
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
  // Reflow changes the height of every wrapped message above the reader.
  function togglePane(change) {
    const bottom=atBottom()
    const top=feed.getBoundingClientRect().top
    const blocks=rows.querySelectorAll('.markdown > *, .me, .actions, .day')
    const anchor=!bottom && Array.from(blocks).find(el=>{
      const rect=el.getBoundingClientRect()
      return rect.top>=top && rect.top<top+feed.clientHeight
    })
    const y=anchor && anchor.getBoundingClientRect().top
    change()
    fit()
    if(bottom) feed.scrollTop=feed.scrollHeight
    else if(anchor) feed.scrollTop+=anchor.getBoundingClientRect().top-y
  }
  // Keep drafts, thread IDs and message text out of browser history.
  let returning = false, jumpOnReturn = false
  function backToMain(jump=false,target) {
    if(panel) return panel.back()
    if(side?.visible()) {
      main.target=target
      jumpOnReturn=jump
      return history.back()
    }
    if(returning || !current.id) return
    returning = true
    main.target = target
    jumpOnReturn = jump
    history.back()
  }
  if(!panel) history.scrollRestoration='manual'
  if(!panel) window.addEventListener('popstate',event=>{
    returning = false
    const key = event.state?.horizonView
    const v = key && [...views.values()].find(view=>view.historyKey===key)
    if(v) navigate(v,undefined,true)
    else if(side?.visible()) {
      side.dismiss(()=>{
        togglePane(()=>side.hide())
        if(main.target) render(main)
      })
    }
    if(jumpOnReturn && current===main) unread.click()
    jumpOnReturn = false
  },{signal:lifetime.signal})
  function navigate(v,target,restoring=false) {
    if(closed || !v) return
    if(!panel && v.id) {
      side ??= createPane(root,()=>backToMain(),timeline,decisions)
      if(!restoring) {
        v.historyKey ??= crypto.randomUUID()
        const state={...history.state,horizonView:v.historyKey}
        if(side.visible()) history.replaceState(state,'')
        else history.pushState(state,'')
      }
      togglePane(()=>side.open(v,target,restoring))
      return
    }
    if(!panel && side?.visible()) return backToMain(false,target)
    current.journal.compose(msg.value,current.journal.reply())
    if(current!==v) {
      current.offset = feed.scrollTop
      current.anchor = rows.contains(document.activeElement)?document.activeElement:null
    }
    for(const card of current.approvals.values()) card.disconnect()
    fallback.replaceChildren()
    delete fallback.dataset.key
    questions.replaceChildren()
    cue('neutral')
    observe(null)
    current = v
    for(const card of current.approvals.values()) card.connect()
    showRuns(v.runs)
    v.target = target
    home.disabled = !v.id
    if(panel) home.querySelector('span').textContent=v.title
    else home.textContent='kodrik'
    home.setAttribute('aria-label',v.id?tr('Назад к диалогу: ')+v.title:tr('Кодрик'))
    feed.setAttribute('aria-label',v.id?v.title:tr('Диалог'))
    msg.placeholder = v.id?tr('Ответить в ветке'):tr('Написать Кодрику')
    msg.value = v.journal.draft()
    msg.disabled = !v.loaded
    preview()
    showQuote()
    connection.textContent = v.loaded?'':tr('Загрузка…')
    fit()
    if(v.id) home.focus({preventScroll:true})
    else feed.focus({preventScroll:true})
    render(v,true)
    poll()
  }
  home.onclick = ()=>backToMain()
  if(!panel) document.onkeydown = e=>{
    if(e.isComposing || dialog.open || document.querySelector(':popover-open')) return
    if(e.key!=='Escape' || e.repeat || e.defaultPrevented) return
    if(side?.visible()) return side.escape()
    if(current.replyEvent) setReply(null)
    else if(current.id) backToMain()
  }
  function measure(name,start) {
    try {
      performance.clearMeasures(name)
      performance.measure(name,{start})
    } catch {} // Timing support must never affect delivery or retries.
  }
  async function deliver(payload,files,node) {
    const sentAt = performance.now()
    delete node.dataset.failed
    node.replaceChildren(tr('Отправка…'))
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
      measure('horizon.send-ack',sentAt)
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
      if(!stream && (ack.thread_id??null)===current.id && !(current.id && ack.recipient==='kodrik') && 'run_id' in ack) {
        observe({session_id:ack.session_id,run_id:null})
        stream.sentAt = sentAt
        stream.until = performance.now()+2000
        signal()
      }
      poll()
    } catch(error) {
      if(closed) return
      node.dataset.failed = 'true'
      const reason = error.status===409 ? tr('Конфликт. Уточните задачу в ветке: ')
        : error.status===413 ? tr('Файл слишком большой: ') : tr('Доставка не подтверждена: ')
      node.replaceChildren(reason+[payload.text.slice(0,48),...files.map(f=>f.name)].join(' '),
        button(tr('Повторить отправку'),()=>deliver(payload,files,node)),button(tr('Снять'),()=>{node.remove();signal()}))
      signal()
    }
  }
  function submit(thread) {
    const files = current.files
    // The web gateway quotes Telegram messages by event ID, even after unlinking.
    const payload = {request_id:crypto.randomUUID(),text:msg.value,thread,reply_to:current.journal.reply()}
    msg.value = ''
    current.files = []
    preview()
    setReply(null)
    const node = element('div')
    node.className = 'hint'
    deliveries.append(node)
    deliver(payload,files,node)
  }
  form.onsubmit = e=>{
    e.preventDefault()
    if(closed || !timeline || msg.disabled || (!msg.value.trim() && !current.files.length)) return
    submit(current.id||undefined)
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
      if(offset<matches.length) results.append(button(tr('Ещё результаты'),e=>{
        e.currentTarget.remove()
        batch()
      }))
      if(start) results.children[start].focus()
    }
    batch()
    count.textContent = tr('Найдено: ')+hits.size
  }
  query.oninput = find
  async function openSearch() {
    dialog.showModal()
    query.focus()
    find()
    const progress = element('div',tr('Загрузка веток…'))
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
      progress.textContent = tr('Поиск неполный. Откройте поиск снова.')
    }
  }
  window.addEventListener('horizon-language',()=>{
    clock=new Intl.DateTimeFormat(language,{hour:'2-digit',minute:'2-digit'})
    updateUnread(unreadCount)
    unread.textContent=tr('Новое сообщение ↓')
    older.textContent=tr('Загрузить более ранние сообщения')
    search.setAttribute('aria-label',tr('Поиск'))
    query.placeholder=tr('Поиск по диалогу и веткам')
    query.setAttribute('aria-label',query.placeholder)
    dialog.setAttribute('aria-label',tr('Поиск сообщений'))
    attach.setAttribute('aria-label',tr('Прикрепить файлы'))
    if(panel) {
      root.setAttribute('aria-label',tr('Ветка'))
      root.querySelector('header .round-action').setAttribute('aria-label',tr('Закрыть ветку'))
      msg.setAttribute('aria-label',tr('Ответить в ветке'))
    }
    for(const v of views.values()) v.nodes.clear()
    if(panel && !current.id) return
    home.setAttribute('aria-label',current.id?tr('Назад к диалогу: ')+current.title:tr('Кодрик'))
    feed.setAttribute('aria-label',current.id?current.title:tr('Диалог'))
    msg.placeholder=current.id?tr('Ответить в ветке'):tr('Написать Кодрику')
    for(const card of cards.values()) {
      card.querySelector('input').placeholder=tr('Свой ответ')
      card.querySelector('button:last-child').textContent=tr('Отправить ответ')
    }
    for(const card of current.approvals.values()) card.connect()
    showQuote()
    preview()
    if(current.loaded) render(current)
    for(const copy of rows.querySelectorAll('[data-streaming] .code-header button')) copy.textContent=tr('Копировать код')
  },listen)
  if(panel) {
    timeline=panel.timeline
    return {
      open(v,target,restoring) {
        if(!views.has(v.id)) views.set(v.id,view(v.id,v.title))
        const thread=views.get(v.id)
        if(!restoring && !target) thread.offset=null
        navigate(thread,target,true)
      },
      hide() {
        current.offset=feed.scrollTop
        current.journal.compose(msg.value,current.journal.reply())
        clearTimeout(timer)
        generation++
        observe(null)
        for(const card of current.approvals.values()) card.disconnect()
        current=main
        msg.value=''
        rows.replaceChildren()
      },
      escape:()=>current.replyEvent?setReply(null):panel.back(),close
    }
  }
  start()
}

// Keep the main session mounted: opening a branch must not interrupt its stream or input.
function createPane(app,back,timeline,decisions) {
  const pane=element('section'), header=element('header'), home=button('',back)
  pane.className='thread-pane'
  pane.hidden=true
  pane.setAttribute('aria-label',tr('Ветка'))
  const feed=element('main'), rows=element('article'), form=element('form'), status=element('div')
  const msg=app.querySelector('textarea').cloneNode(), send=app.querySelector('#send').cloneNode(true)
  msg.removeAttribute('id')
  msg.setAttribute('aria-label',tr('Ответить в ветке'))
  send.removeAttribute('id')
  send.className='thread-send'
  const picker=app.querySelector('input[type=file]').cloneNode()
  picker.removeAttribute('id')
  form.append(msg,send)
  feed.tabIndex=0
  feed.append(rows)
  const cross=button('',back)
  cross.className='round-action'
  cross.setAttribute('aria-label',tr('Закрыть ветку'))
  cross.innerHTML='<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18"/></svg>'
  home.innerHTML='<svg viewBox="0 0 16 25" aria-hidden="true"><path d="M12.5 3.5l-9 9 9 9"/></svg><span></span>'
  header.append(home,cross)
  pane.append(header,feed,status,form,picker)
  app.after(pane)
  const narrow=matchMedia('(max-width:999px)')
  function layout() {
    app.inert=!pane.hidden && !pane.inert && narrow.matches
    if(window.visualViewport?.scale===1) pane.classList.toggle('keyboard-open',innerHeight-visualViewport.height>100)
    msg.style.height='auto'
    msg.style.height=msg.scrollHeight+'px'
  }
  msg.oninput=layout
  msg.onkeydown=e=>{
    if(e.key!=='Enter'||e.isComposing||e.shiftKey||matchMedia('(pointer:coarse)').matches)return
    e.preventDefault()
    if(!e.repeat && send.type==='submit' && !send.disabled)form.requestSubmit()
  }
  window.addEventListener('resize',layout)
  window.visualViewport?.addEventListener('resize',layout)
  const controller=mount({msg,form,home,feed,rows,status,more:null,fit:layout,
    atBottom:()=>feed.scrollHeight-feed.scrollTop-feed.clientHeight<48,
    position:()=>{},project:()=>{},panel:{back,timeline,decisions}})
  let anchor, exit
  return {...controller,visible:()=>!pane.hidden && !exit,
    dismiss(finish) {
      app.inert=false
      if(pane.contains(document.activeElement) && anchor?.isConnected) anchor.focus({preventScroll:true})
      pane.inert=true
      pane.setAttribute('aria-hidden','true')
      pane.classList.add('closing')
      const animation=pane.getAnimations().find(a=>['branch-out','slide-out'].includes(a.animationName))
      if(!animation) return finish()
      exit=animation
      const done=()=>{if(exit===animation) finish()}
      animation.finished.then(done,done)
    },
    open(v,target,restoring) {
      exit=null
      pane.inert=false
      pane.removeAttribute('aria-hidden')
      pane.classList.remove('closing')
      if(pane.hidden) anchor=document.activeElement
      pane.hidden=false
      layout()
      controller.open(v,target,restoring)
    },
    hide() {
      exit=null
      controller.hide()
      pane.hidden=true
      pane.classList.remove('closing')
      layout()
    },
    close(){
      exit=null
      window.removeEventListener('resize',layout)
      window.visualViewport?.removeEventListener('resize',layout)
      controller.close()
      pane.remove()
      app.inert=false
    }
  }
}
