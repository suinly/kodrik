<script setup lang="ts">
import {t} from '../utils/i18n'
import {createBrowserCommandPoller} from '../utils/browser-commands'
import {createTabBridge,type BrowserContext} from '../utils/browser-tab'
import { api, checkedFetch, endpoint, login, requestStatus, AuthenticationError, ConversationNotFoundError, backoff, watchSnapshots, messageOf, type Conversation, type ConversationDraft, type Snapshot, type ChatMessage, type CommandAuditMode } from '../utils/api'
import {supersededDocuments,matchingMessages,conversationTimeline,auditModeLabel,formatMessageTime} from '../utils/chat-presentation'
import {compactionActive,formatCompaction} from '../utils/compaction'
import { TableKit } from '@tiptap/extension-table'
import { TaskList, TaskItem } from '@tiptap/extension-list'
import { Slice } from '@tiptap/pm/model'
import {useDocumentVisibility, useMediaQuery, useWindowFocus} from '@vueuse/core'
import type {Wakeup} from '../utils/wakeups'

const props = defineProps<{ conversation: Conversation; draftState: ConversationDraft; blocked: boolean;browserSidebar?:boolean;active?:boolean;initialSnapshot?:Snapshot;navigationRevision?:number;initialSearch?:string;searchOpen?:boolean;start?:()=>Promise<Conversation|undefined>;wakeupsById?:ReadonlyMap<string,Wakeup> }>()
const desktop = useMediaQuery('(min-width: 1024px)')
const canInspectChild = computed(()=>desktop.value && !props.browserSidebar && !props.conversation.subagent)
const sidePanel = ref<{kind:'child';id:string}|{kind:'statistics'}>()
const sidePanelView = useTemplateRef('sidePanelView')
const statisticsOpen = computed(()=>sidePanel.value?.kind==='statistics')
const inspectedChild = computed(()=>sidePanel.value?.kind==='child' ? sidePanel.value.id : undefined)
let panelTrigger: HTMLElement | undefined
async function openSidePanel(panel:NonNullable<typeof sidePanel.value>,trigger:HTMLElement) {
  sidePanel.value=panel
  panelTrigger=trigger
  await nextTick()
  sidePanelView.value?.focusClose()
}
function inspectChild(id:string,trigger:HTMLElement) {
  void openSidePanel({kind:'child',id},trigger)
}
function toggleStatistics(trigger:HTMLElement) {
  if(statisticsOpen.value) closeSidePanel()
  else void openSidePanel({kind:'statistics'},trigger)
}
function closeSidePanel(restoreFocus=true) {
  sidePanel.value=undefined
  const trigger=panelTrigger
  panelTrigger=undefined
  if(restoreFocus) void nextTick(()=>trigger?.focus())
}
watch(canInspectChild,enabled=>{if(!enabled && inspectedChild.value) closeSidePanel(false)})
watch(()=>props.active,active=>{if(active===false) closeSidePanel(false)})
const home = computed(() => !!props.start)
const homeView = !!props.start
const tabBridge = createTabBridge(window)
const tabState=ref({enabled:true,title:'',url:''})
const tabExpanded=ref(false)
const tabPreview=ref<BrowserContext|null>(null)
const tabPreviewLoading=ref(false)
const tabPreviewError=shallowRef<unknown>(null)
tabBridge.subscribe(value=>{tabState.value=value;if(tabPreview.value?.url!==value.url) tabPreview.value=null})
async function toggleTabPreview(){
  tabExpanded.value=!tabExpanded.value
  if(!tabExpanded.value) return
  tabPreviewLoading.value=true;tabPreviewError.value=null;tabPreview.value=null
  try {tabPreview.value=await tabBridge.preview()} catch(error){tabPreviewError.value=error} finally {tabPreviewLoading.value=false}
}
const tabClientId=crypto.randomUUID()
let tabRequestTimer:ReturnType<typeof setTimeout>|undefined
let tabRequestsStopped=false
let browserCommandTimer:ReturnType<typeof setTimeout>|undefined
const browserCommands=createBrowserCommandPoller({
  poll:()=>api(`browser-command?id=${encodeURIComponent(props.conversation.id)}&client_id=${tabClientId}`),
  execute:(command,id)=>tabBridge.command(command,id,async()=>{
    if(tabRequestsStopped || !props.active) return false
    const pending=await api<{request_id:string|null}>(`browser-command?id=${encodeURIComponent(props.conversation.id)}&client_id=${tabClientId}`)
    return !tabRequestsStopped && !!props.active && pending.request_id===id
  }),
  cancel:id=>tabBridge.cancel(id),
  complete:reply=>api('browser-command','POST',{id:props.conversation.id,client_id:tabClientId,...reply}),
})
async function pollBrowserCommands(){
  if(tabRequestsStopped) return
  if(props.active && !home.value) await browserCommands.tick()
  if(!tabRequestsStopped) browserCommandTimer=setTimeout(pollBrowserCommands,1000)
}
async function pollTabRequests(){
  try {
    if(props.browserSidebar && props.active && !home.value) {
      const {request_id}=await api<{request_id:string|null}>(`browser-context?id=${encodeURIComponent(props.conversation.id)}&client_id=${tabClientId}`)
      if(request_id && !tabRequestsStopped) {
        let context:BrowserContext|null=null,error:string|undefined
        try {context=await tabBridge.preview()} catch(cause){error=messageOf(cause)}
        if(!tabRequestsStopped) await api('browser-context','POST',{id:props.conversation.id,client_id:tabClientId,request_id,context,error})
      }
    }
  } catch { /* Reconnect on the next poll; tool requests have their own deadline. */ }
  finally {if(!tabRequestsStopped) tabRequestTimer=setTimeout(pollTabRequests,1000)}
}
onMounted(()=>{if(props.browserSidebar) {void pollTabRequests();void pollBrowserCommands()}})
onBeforeUnmount(()=>{tabRequestsStopped=true;clearTimeout(tabRequestTimer);clearTimeout(browserCommandTimer);browserCommands.stop();tabBridge.dispose()})
const emit = defineEmits<{ saved: [];new:[];navigate:[id:string];removed:[];'close-search':[];read:[] }>()
const search=ref(props.initialSearch ?? '')
const searchInput=useTemplateRef('searchInput')
const matchIndex=ref(0)
const matches=computed(()=>matchingMessages(snapshot.value?.messages ?? [],search.value))
const editingMessage=ref<string|null>(null)
type Pending = { id: string; text: string; files?: string[];browser_context?:BrowserContext|null }
const pendingKey = computed(() => `kodrik.pending.${props.conversation.id}`)
let pending: Pending | null = null
try { pending = JSON.parse(sessionStorage.getItem(pendingKey.value) || 'null') } catch {}
if(pending && !props.draftState.text) props.draftState.text=pending.text
const draft = toRef(props.draftState,'text')
const files = toRef(props.draftState,'files')
const attachmentsOpen = ref(false)
const loading = ref(!props.start)
const submitting = ref(false)
const busy = ref(props.conversation.busy)
const stopping = ref(false)
const childStopping = ref(new Set<string>())
const childProblems = ref<Record<string,string>>({})
const decidingCommands = ref(new Set<string>())
const commandProblems = ref<Record<string,string>>({})
const savingCommandAudit = ref(false)
const savingModel = ref(false)
const resuming = ref(false)
const problem = ref('')
const connection = ref('')
const hint = ref(pending?.files?.length ? t("Повторно выберите вложения, если предыдущая отправка не была принята.") : '')
const authExpired = ref(false)
const snapshot = ref<Snapshot | null>(null)
const questions = computed(() => snapshot.value?.async_questions ?? [])
const questionId = ref<string>()
const questionIndex = computed(() => Math.max(0, questions.value.findIndex(q => q.id === questionId.value)))
const pendingQuestion = computed(() => snapshot.value?.pending_question ?? questions.value[questionIndex.value])
function moveQuestion(delta: number) {
  const total = questions.value.length
  if (total) questionId.value = questions.value[(questionIndex.value + delta + total) % total]?.id
}
const questionText = ref('')
const questionProblem = ref('')
const answeringQuestion = ref(false)
watch(() => pendingQuestion.value?.id, () => { questionText.value = ''; questionProblem.value = '' })

async function answerQuestion(answer: {kind:'choice';index:number} | {kind:'text';text:string}) {
  const question = pendingQuestion.value
  if (!question || answeringQuestion.value) return
  answeringQuestion.value = true
  questionProblem.value = ''
  try {
    await api(`sessions/${encodeURIComponent(props.conversation.id)}/questions/${encodeURIComponent(question.id)}`, 'POST', answer)
    await reload()
  } catch (error) {
    if (pendingQuestion.value?.id === question.id) questionProblem.value = messageOf(error)
  } finally { answeringQuestion.value = false }
}
const timeline = computed(()=>conversationTimeline(snapshot.value?.messages ?? [],snapshot.value?.command_audit_changes ?? []))
const visibility=useDocumentVisibility()
const focused=useWindowFocus()
let readRevision:string|undefined
let markingRead=false
let opening=true
async function markRead() {
  if(!mounted || markingRead || !props.active || visibility.value!=='visible' || !snapshot.value || (!opening && !focused.value)) return
  const revision=snapshot.value?.read_revision
  if(!revision || revision===readRevision) {
    opening=false
    return
  }
  markingRead=true
  try {
    await api(`sessions/${props.conversation.id}/read`,'POST',{revision})
    opening=false
    readRevision=revision
    if(mounted) emit('read')
  } catch { /* Retry on the next snapshot or focus change. */ }
  finally {
    markingRead=false
    if(snapshot.value?.read_revision!==revision) void markRead()
  }
}
watch([()=>snapshot.value,()=>props.active,visibility,focused],()=>{
  if(!props.active) opening=true
  else void markRead()
},{flush:'post'})
const prompt = useTemplateRef('prompt')
const editorExtensions = [TableKit, TaskList, TaskItem]
const transcript = useTemplateRef('transcript')
const transcriptContent = useTemplateRef('transcriptContent')
const selectedChild = computed(()=>snapshot.value?.subagents?.find(child=>child.id===inspectedChild.value))
const editorLocked = computed(() => loading.value || submitting.value || savingModel.value || props.blocked || authExpired.value || !!props.conversation.subagent)
const locked = computed(() => editorLocked.value || stopping.value || resuming.value || busy.value && !!snapshot.value?.cancel_requested)
const hasDraft = computed(() => !!draft.value.trim() || !!files.value.length)
const hasInput = computed(() => hasDraft.value || !!pending)
const superseded = computed(()=>supersededDocuments(snapshot.value?.messages ?? []))
const queuedMessages = computed<ChatMessage[]>(()=>(snapshot.value?.queued ?? []).map((item,index)=>({
  id:item.id,role:'user',browser_context:item.browser_context,parts:[
    {type:'text',text:item.text,format:(item.webhook ?? (props.conversation.webhook && !snapshot.value?.messages.some(message=>message.role==='user') && index===0)) ? 'code' : undefined},
    ...(item.files ?? []).map(filename=>({type:'file' as const,filename,mediaType:'application/octet-stream'})),
    ...Array.from({length:item.photos ?? 0},(_,index)=>({type:'file' as const,filename:`Фото ${index+1}`,genericLabel:'photo' as const,genericIndex:index+1,mediaType:'image/png'})),
  ],
})))
const planStates={
  completed:{label:'Готово',icon:'i-lucide-circle-check',color:'text-success'},
  in_progress:{label:'В работе',icon:'i-lucide-loader-circle',color:'text-primary'},
  pending:{label:'Ожидает',icon:'i-lucide-circle',color:'text-muted'},
} as const
const planState=(status:string)=>status==='completed' || status==='in_progress' ? planStates[status] : planStates.pending
const currentPlanStep = computed(()=>snapshot.value?.plan?.plan.find(step=>step.status==='in_progress')?.step)
const planCounts = computed(()=>{
  const steps=snapshot.value?.plan?.plan ?? []
  const completed=steps.filter(step=>step.status==='completed').length
  const running=steps.filter(step=>step.status==='in_progress').length
  return {completed,running,pending:steps.length-completed-running}
})
let revision = -1
let lastBusy = false
const follow = ref(true)
let lastScrollTop = 0
let mounted = true
let scrollObserver: ResizeObserver | undefined
let searchObserver: MutationObserver | undefined
const controller = new AbortController()

function highlightSearch() {
  if(!CSS.highlights) return
  const query=search.value.trim()
  if(!query) {CSS.highlights.delete('conversation-search');return}
  const highlight=new Highlight()
  const pattern=new RegExp(query.replace(/[.*+?^${}()|[\]\\]/g,'\\$&'),'giu')
  for(const id of matches.value) {
    const message=transcript.value?.querySelector(`[data-message-id="${CSS.escape(id)}"]`)
    for(const content of message?.querySelectorAll('[data-search-text]') ?? []) {
      const walker=document.createTreeWalker(content,NodeFilter.SHOW_TEXT)
      let node:Node|null
      while((node=walker.nextNode())) {
        for(const match of node.textContent!.matchAll(pattern)) {
          const range=new Range()
          range.setStart(node,match.index)
          range.setEnd(node,match.index+match[0].length)
          highlight.add(range)
        }
      }
    }
  }
  CSS.highlights.set('conversation-search',highlight)
}
watch(search,highlightSearch,{flush:'post'})

async function showMatch(index:number) {
  matchIndex.value=matches.value.length ? (index+matches.value.length)%matches.value.length : 0
  follow.value=false
  await nextTick()
  const id=matches.value[matchIndex.value]
  if(id) transcript.value?.querySelector(`[data-message-id="${CSS.escape(id)}"]`)?.scrollIntoView({block:'center',behavior:'smooth'})
}
watch([search,()=>matches.value.join('\n')],()=>showMatch(0))
watch(()=>props.initialSearch,value=>{search.value=value ?? ''})
watch(()=>props.searchOpen,open=>{
  if(!open) {search.value='';return}
  void nextTick(focusSearch)
})
function focusSearch() {searchInput.value?.inputRef?.focus({preventScroll:true})}
function closeSearch() {search.value='';emit('close-search')}

async function editMessage(message:ChatMessage,text:string) {
  if(locked.value || busy.value || snapshot.value?.queued.length || editingMessage.value) return
  const navigation=props.navigationRevision
  editingMessage.value=message.id
  const key=`kodrik.edit.${message.id}`
  try {
    let pendingEdit:{request_id:string;text:string}|null=null
    try {pendingEdit=JSON.parse(sessionStorage.getItem(key)||'null')} catch {}
    if(!pendingEdit || pendingEdit.text!==text) pendingEdit={request_id:crypto.randomUUID(),text}
    sessionStorage.setItem(key,JSON.stringify(pendingEdit))
    const index=message.id.split(':').at(-1)
    const branch=await api<{id:string}>(`sessions/${props.conversation.id}/messages/${index}/edit`,'POST',pendingEdit)
    sessionStorage.removeItem(key)
    if(mounted && props.active && navigation===props.navigationRevision) emit('navigate',branch.id)
  } catch(reason) {if(mounted) problem.value=messageOf(reason)}
  finally {editingMessage.value=null}
}

function persistDraft() {
  try {
    const names=files.value.length?files.value.map(file=>file.name):props.draftState.missingFiles
    if(draft.value || names.length || props.draftState.model) sessionStorage.setItem(`kodrik.draft.${props.conversation.id}`,JSON.stringify({text:draft.value,files:names,model:props.draftState.model}))
    else sessionStorage.removeItem(`kodrik.draft.${props.conversation.id}`)
    if(homeView && props.conversation.id !== 'new') sessionStorage.removeItem('kodrik.draft.new')
  } catch { hint.value=t("Не удалось сохранить черновик в браузере. Не закрывайте вкладку до отправки.") }
}
watch([draft,files],()=>{props.draftState.revision++},{deep:true,flush:'sync'})
watch([draft,files,()=>props.draftState.missingFiles,()=>props.draftState.model],persistDraft,{deep:true,flush:'sync'})

function scrollToLatest() {
  follow.value=true
  if(transcript.value) {
    transcript.value.scrollTop=transcript.value.scrollHeight
    lastScrollTop=transcript.value.scrollTop
  }
}

function trackScroll() {
  const view=transcript.value
  if(!view) return
  if(search.value.trim()) follow.value=false
  else if(view.scrollHeight-view.scrollTop-view.clientHeight<100) follow.value=true
  else if(view.scrollTop<lastScrollTop) follow.value=false
  lastScrollTop=view.scrollTop
}

function clearPending() {
  const id=pending?.id
  pending = null
  if(JSON.parse(sessionStorage.getItem(pendingKey.value)||'null')?.id===id) sessionStorage.removeItem(pendingKey.value)
  if(props.draftState.pendingFiles?.id===id) props.draftState.pendingFiles=undefined
}

function receive(view: Snapshot, initial=false) {
  if (!mounted || view.session_id !== props.conversation.id) return
  loading.value = false
  if(snapshot.value && (view.environment_revision ?? 0) > (snapshot.value.environment_revision ?? 0)) {
    snapshot.value.environment=view.environment
    snapshot.value.environment_revision=view.environment_revision
  }
  if (view.revision <= revision) return
  const titleChanged = (!!view.title && view.title !== (snapshot.value?.title ?? props.conversation.title)) ||
    (snapshot.value !== null && view.titles_revision !== undefined && view.titles_revision !== snapshot.value.titles_revision) ||
    (view.title_pending !== undefined && view.title_pending !== (snapshot.value?.title_pending ?? props.conversation.title_pending ?? false)) ||
    (view.title_default !== undefined && view.title_default !== (snapshot.value?.title_default ?? props.conversation.title_default ?? false))
  revision = view.revision
  snapshot.value = view
  for(const child of view.subagents ?? []) if(child.status!=='running') {
    delete childProblems.value[child.id]
  }
  busy.value = view.busy
  if (view.cancel_requested || !view.busy) stopping.value = false
  hint.value = view.blocked_reason ? view.queued.length ? t("Очередь приостановлена. Нажмите «Продолжить очередь».") : '' :
    view.cancel_requested && view.busy ? t("Останавливаю и сохраняю историю…") :
    view.phase === 'Cancelled' ? t("Остановлено") :
    typeof view.phase === 'object' && view.phase?.Failed ? t("Агент не смог завершить ответ. История сохранена.") :
    typeof view.phase === 'object' && view.phase?.EnvironmentPaused ? t("Связь с устройством потеряна. История сохранена; для продолжения отправьте новое сообщение.") :
    typeof view.phase === 'object' && view.phase?.Parked ? t("Запуск приостановлен после повторных сбоев.") : ''
  if (!initial && ((lastBusy && !view.busy) || titleChanged)) emit('saved')
  lastBusy = view.busy
}

async function reload(block = false) {
  if (block) loading.value = true
  try { receive(await api<Snapshot>(`sessions/${props.conversation.id}/run`)) }
  catch (error) {
    if (!mounted) return
    if (error instanceof ConversationNotFoundError) {emit('removed');return}
    if (error instanceof AuthenticationError) authExpired.value = true
    problem.value = messageOf(error)
    loading.value = false
  }
}

async function refreshModel() {
  receive(await api<Snapshot>(`sessions/${props.conversation.id}/run`))
}

const streamStartupMs = 1000
let observation:AbortController|undefined
async function observe(refresh = false) {
  observation?.abort()
  if (!props.active || home.value || visibility.value !== 'visible') return
  const current=new AbortController()
  observation=current
  const signal=AbortSignal.any([controller.signal,current.signal])
  const sessionId=props.conversation.id
  let delay = 500
  while (!signal.aborted) {
    const startup = refresh ? undefined : new AbortController()
    const streamSignal = startup ? AbortSignal.any([signal,startup.signal]) : signal
    const timeout = startup && setTimeout(() => startup.abort(), streamStartupMs)
    let received = false
    let readingRun = refresh
    try {
      if (refresh) {
        const response = await checkedFetch(endpoint(`sessions/${sessionId}/run`), { signal })
        const view = await response.json()
        if (signal.aborted) break
        receive(view)
        readingRun = false
      }
      await watchSnapshots(sessionId, streamSignal, view => {
        if (streamSignal.aborted || view.type !== 'snapshot' || view.session_id !== sessionId) return
        clearTimeout(timeout)
        received = true
        connection.value = ''
        receive(view)
        delay = 500
      })
    } catch (error) {
      if (signal.aborted) break
      if (readingRun && error instanceof ConversationNotFoundError) {emit('removed');break}
      if (error instanceof AuthenticationError) {
        authExpired.value = true
        problem.value = messageOf(error)
        loading.value = false
        break
      }
      // No first snapshot: recover immediately from /run, then resume normal reconnects.
      if (!refresh && !received) {refresh = true;continue}
      refresh = true
      connection.value = t("Соединение потеряно, работа продолжается")
      await backoff(delay, signal)
      delay = Math.min(delay * 2, 8000)
    } finally {
      clearTimeout(timeout)
    }
  }
}
// Release the stream slot while hidden and fetch canonical state on return.
watch([()=>props.active,visibility,focused],([active,visible,focus],[wasActive,previousVisible,previousFocus])=>{
  if(!active || visible!=='visible') observation?.abort()
  else if(!wasActive || previousVisible!=='visible') void observe(!!observation)
  else if(focus && !previousFocus) void observe(true)
})
onMounted(() => {
  document.addEventListener('keydown', recoverInputFocus, {signal:controller.signal})
  searchObserver = new MutationObserver(highlightSearch)
  if (transcript.value) searchObserver.observe(transcript.value,{childList:true,subtree:true,characterData:true})
  scrollObserver = new ResizeObserver(() => {
    if (follow.value) scrollToLatest()
  })
  if (transcript.value) scrollObserver.observe(transcript.value)
  if (transcriptContent.value) scrollObserver.observe(transcriptContent.value)
  if(home.value) void nextTick(focusInput)
  else void observe()
})
watch(() => props.conversation.id, () => { persistDraft(); void observe() })
onBeforeUnmount(() => { mounted = false; controller.abort(); scrollObserver?.disconnect(); searchObserver?.disconnect(); CSS.highlights?.delete('conversation-search') })
function focusInput() {
  if (mounted && !editorLocked.value) prompt.value?.editor?.view.focus()
}
function recoverInputFocus(event:KeyboardEvent) {
  if(event.defaultPrevented || event.isComposing || event.ctrlKey || event.metaKey || event.altKey || [...event.key].length!==1 || editorLocked.value) return
  const target=event.target
  if(target instanceof HTMLElement && (target.isContentEditable || target.closest('input,textarea,select,[role="textbox"],[role="combobox"]'))) return
  if(event.key===' ' && target instanceof HTMLElement && target.closest('button,a,summary,[role="button"]')) return
  const input=prompt.value?.editor?.view.dom
  if(!input || !input.isContentEditable || !input.getClientRects().length) return
  if([...document.querySelectorAll('[role="dialog"],[role="alertdialog"],[role="menu"],[role="listbox"]')].some(element=>element.getClientRects().length)) return
  // Focus synchronously so the browser inserts the first character at the saved selection.
  prompt.value?.editor?.view.focus()
}
const commandAuditMode=computed(()=>snapshot.value?.command_audit_mode ?? 'review')
const commandAuditDisabled=computed(()=>!snapshot.value || editorLocked.value || savingCommandAudit.value || decidingCommands.value.size > 0)
const environment=computed(()=>snapshot.value?.environment?.session_id===props.conversation.id ? snapshot.value.environment : null)
const tokenUsage=computed(()=>snapshot.value?.token_usage)
const sessionCost=computed(()=>snapshot.value?.session_cost)
const runCost=computed(()=>snapshot.value?.run_cost)
const contextTokens=computed(()=>snapshot.value?.context_tokens)
const contextLimit=computed(()=>snapshot.value?.context_limit)
const contextCompactionThreshold=computed(()=>snapshot.value?.context_compaction_threshold)
defineExpose({statisticsOpen,toggleStatistics,openBrowserSettings:()=>tabBridge.settings(),focusInput,focusSearch,setCommandAudit,commandAuditMode,commandAuditDisabled,savingCommandAudit,environment,tokenUsage,sessionCost,runCost,contextTokens,contextLimit,contextCompactionThreshold})
watch([editorLocked,()=>prompt.value?.editor,()=>t('Сообщение')], async ([locked,editor,label],previous) => {
  if(!editor) return
  // UEditor applies options only at creation; keep its live instance in sync.
  editor.setOptions({editable:!locked,editorProps:{...editor.options.editorProps,attributes:{
    ...editor.options.editorProps.attributes,'aria-label':label,'aria-readonly':String(locked),
  }}})
  editor.view.dispatch(editor.state.tr)
  if(!locked && (previous[0]!==locked || previous[1]!==editor)) {
    await nextTick()
    focusInput()
  }
}, {flush:'post'})
watch(snapshot, async () => {
  await nextTick()
  if (follow.value) scrollToLatest()
}, { flush: 'post' })

function exceedsAttachmentLimit(selected: File[]) {
  return selected.length > 25 || selected.reduce((size, file) => size + file.size, 0) > 250_000_000
}

function selectFiles(selected: File[] | null | undefined) {
  if (editorLocked.value) return
  const next = selected ?? []
  if (exceedsAttachmentLimit(next)) {
    problem.value = t("Можно отправить до 25 вложений, суммарно до 250 MB.")
    return
  }
  for (const file of next) {
    const image = file.type.startsWith('image/') || /\.(png|jpe?g|webp)$/i.test(file.name)
    if (!file.size || file.size > (image ? 20 * 1024 * 1024 : 20_000_000)) {
      problem.value = t("«{0}»: файл пустой или слишком большой. Фото — до 20 MiB, документ — до 20 MB.", file.name)
      return
    }
  }
  const submitted=props.draftState.pendingFiles
  if(submitted) submitted.files=submitted.files.filter(file=>!files.value.includes(file)||next.includes(file))
  files.value = next
  props.draftState.missingFiles=[]
  problem.value = ''
}

function drop(event: DragEvent) {
  if (event.dataTransfer?.files.length) selectFiles([...files.value, ...event.dataTransfer.files])
}
function paste(event: ClipboardEvent) {
  if (!event.clipboardData?.files.length) return
  event.preventDefault()
  selectFiles([...files.value, ...event.clipboardData.files])
}
function pasteMarkdown(event:ClipboardEvent):boolean {
  const editor=prompt.value?.editor
  const text=event.clipboardData?.getData('text/plain')
  if(!text || event.clipboardData?.getData('text/html') || !editor?.markdown || editor.isActive('codeBlock') || editor.isActive('code')) return false
  // Open paragraphs for inline paste, while leaving isolating tables intact.
  const content=editor.schema.nodeFromJSON(editor.markdown.parse(text)).content
  editor.view.dispatch(editor.state.tr.replaceSelection(Slice.maxOpen(content,false)).setMeta('paste',true).setMeta('uiEvent','paste').scrollIntoView())
  return true
}
function editorKeydown(event: KeyboardEvent) {
  if(event.isComposing || event.keyCode===229 || prompt.value?.editor?.view.composing) return false
  if(event.key==='Escape') {
    prompt.value?.editor?.view.dom.blur()
    return true
  }
  if (event.key === 'Enter' && !event.shiftKey && !event.ctrlKey && !event.metaKey && !event.altKey) {
    event.preventDefault()
    void submit()
    return true
  }
  return false
}

async function fingerprints(selected: File[]) {
  return Promise.all(selected.map(async file => {
    const digest = await crypto.subtle.digest('SHA-256', await file.arrayBuffer())
    return `${file.name}:${file.size}:${Array.from(new Uint8Array(digest), byte => byte.toString(16).padStart(2, '0')).join('')}`
  }))
}

async function submit() {
  if (locked.value || !hasInput.value) return
  if(draft.value.trim()==='/new' && !files.value.length) {
    draft.value=''
    emit('new')
    return
  }
  submitting.value = true
  prompt.value?.editor?.view.focus()
  const text = draft.value
  let selectedFiles = [...files.value]
  let sent = false
  let sentRevision = -1
  try {
    let keys = await fingerprints(selectedFiles)
    if (!mounted) return
    if(props.start) {
      const conversation = await props.start()
      if(!conversation || !mounted) return
      await nextTick()
      persistDraft()
    }
    if(props.draftState.model) {
      await api(`sessions/${props.conversation.id}/model`,'POST',{model:props.draftState.model})
      props.draftState.model=null
      await refreshModel()
      if(!mounted) return
    }
    if (pending) {
      const saved = await requestStatus(props.conversation.id, pending.id)
      if (!mounted) return
      const markdown=prompt.value?.editor?.markdown
      const sameText=pending.text===text || !!markdown && markdown.serialize(markdown.parse(pending.text))===markdown.serialize(markdown.parse(text))
      const changed = !sameText || (selectedFiles.length > 0 && JSON.stringify(pending.files ?? []) !== JSON.stringify(keys))
      if(saved && changed && props.draftState.pendingFiles?.id===pending.id) {
        const submitted=props.draftState.pendingFiles.files
        keys=keys.filter((_,index)=>!submitted.includes(selectedFiles[index]!))
        selectedFiles=selectedFiles.filter(file=>!submitted.includes(file))
        files.value=files.value.filter(file=>!submitted.includes(file))
      }
      if (saved?.status === 'Queued' && saved.blocked_reason && changed) {
        clearPending()
      } else if (saved) {
        if (saved.status === 'Queued' || saved.status === 'Running') {
          busy.value = !saved.blocked_reason
          hint.value = saved.blocked_reason ? t("Запрос сохранён; очередь приостановлена.") : t("Запрос уже принят. Проверяю результат…")
          if(changed) clearPending()
          else {
            if(!saved.blocked_reason) { draft.value=''; files.value=[]; props.draftState.missingFiles=[] }
            await reload(true)
            return
          }
        } else {
          clearPending()
          hint.value = t("Результат предыдущей отправки загружен.")
          if(!changed) {
            draft.value='';files.value=[];props.draftState.missingFiles=[]
            await reload(true)
            return
          }
        }
      }
      if (pending && changed) clearPending()
      if(pending?.files?.length && !selectedFiles.length) {
        if(props.draftState.pendingFiles?.id===pending.id) {
          selectedFiles=[...props.draftState.pendingFiles.files]
          keys=await fingerprints(selectedFiles)
          if(!mounted) return
        }
        if(!selectedFiles.length) throw new Error(t("Предыдущий запрос не принят. Повторно выберите вложения перед отправкой."))
      }
    }
    if (!text.trim() && !selectedFiles.length) return
    // Preserve this exact snapshot for uncertain retries; never recapture it.
    if(!pending) {
      // Refresh before deciding: a failed/stale history load is not an empty conversation.
      const current=props.browserSidebar ? await api<Snapshot>(`sessions/${props.conversation.id}/run`) : snapshot.value
      if(!mounted) return
      const firstMessage=!!current && !(current.messages.some(message=>message.role==='user') || current.queued.length)
      const capture=firstMessage ? await tabBridge.capture() : null
      if(!mounted) return
      const {document:tabDocument,...context}=capture ?? {}
      const browser_context=capture ? context as BrowserContext : null
      if(tabDocument) {
        selectedFiles.push(tabDocument)
        if(exceedsAttachmentLimit(selectedFiles)) throw new Error(t('С учётом документа вкладки разрешено не более 25 вложений и 250 MB суммарно.'))
        keys=await fingerprints(selectedFiles)
        if(!mounted) return
      }
      pending = { id: crypto.randomUUID(), text, files: keys, browser_context }
    }
    sessionStorage.setItem(pendingKey.value, JSON.stringify(pending))
    props.draftState.pendingFiles={id:pending.id,files:selectedFiles}
    draft.value = ''
    files.value=[]
    sentRevision=props.draftState.revision
    problem.value = ''
    hint.value = ''
    follow.value = true
    loading.value = true
    sent = true
    let browser_client_id:string|undefined
    if(props.browserSidebar && tabBridge.connected()) {
      // Register/refresh this panel's lease even on the very first send.
      await api(`browser-command?id=${encodeURIComponent(props.conversation.id)}&client_id=${tabClientId}`)
      browser_client_id=tabClientId
    }
    const body = selectedFiles.length ? new FormData() : JSON.stringify({ id: props.conversation.id, request_id: pending.id, text: pending.text, browser_context:pending.browser_context, browser_client_id })
    if (body instanceof FormData) {
      body.set('id', props.conversation.id)
      body.set('request_id', pending.id)
      body.set('text', pending.text)
      if(browser_client_id) body.set('browser_client_id',browser_client_id)
      if(pending.browser_context) body.set('browser_context',JSON.stringify(pending.browser_context))
      selectedFiles.forEach(file => body.append('files', file, file.name))
    }
    // The observer's abort signal must never cancel a durable submission.
    await checkedFetch(endpoint('send'), { method: 'POST', body,
      ...(typeof body === 'string' ? { headers: { 'Content-Type': 'application/json' } } : {}) })
    // Draft state outlives this component; remove only this request's selection.
    const clearRestoredDraft=props.draftState.revision===sentRevision && draft.value===text
    files.value=files.value.filter(file=>!selectedFiles.includes(file))
    props.draftState.missingFiles=props.draftState.missingFiles.filter(name=>!selectedFiles.some(file=>file.name===name))
    if(clearRestoredDraft) draft.value=''
    persistDraft()
    clearPending()
    if (!mounted) return
    attachmentsOpen.value = false
    await reload(true)
    emit('saved')
  } catch (error) {
    if (!mounted) return
    if (error instanceof AuthenticationError) authExpired.value = true
    problem.value = messageOf(error)
    if (sent) { draft.value = text; files.value=selectedFiles; await reload() }
  } finally { submitting.value = false }
}

async function stop() {
  stopping.value = true
  try { await api(`sessions/${props.conversation.id}/stop`, 'POST'); await reload() }
  catch (error) { stopping.value = false; problem.value = messageOf(error) }
}

async function stopChild(id:string) {
  if(editorLocked.value || childStopping.value.has(id)) return
  childStopping.value.add(id)
  delete childProblems.value[id]
  try {
    await api(`sessions/${props.conversation.id}/subagents/${encodeURIComponent(id)}/stop`,'POST')
    if(mounted) await reload()
  } catch(error) {
    if(!mounted) return
    if(error instanceof AuthenticationError) {authExpired.value=true;problem.value=messageOf(error)}
    childProblems.value[id]=error instanceof ConversationNotFoundError ? t('Диалог или дочерняя задача недоступны. Обновите историю.') : messageOf(error)
  } finally {childStopping.value.delete(id)}
}

async function decideCommand(id:string,approve:boolean) {
  if(editorLocked.value || savingCommandAudit.value || decidingCommands.value.has(id)) return
  decidingCommands.value.add(id)
  delete commandProblems.value[id]
  try {
    await api(`sessions/${props.conversation.id}/command-approvals/${encodeURIComponent(id)}`,'POST',{approve})
    if(mounted) await reload()
  } catch(error) {
    if(!mounted) return
    if(error instanceof AuthenticationError) {authExpired.value=true;problem.value=messageOf(error)}
    commandProblems.value[id]=messageOf(error)
  } finally {decidingCommands.value.delete(id)}
}

async function setCommandAudit(mode:CommandAuditMode) {
  if(editorLocked.value || savingCommandAudit.value || decidingCommands.value.size) return
  savingCommandAudit.value=true
  problem.value=''
  try {
    await api(`sessions/${props.conversation.id}/command-audit`,'POST',{mode})
    if(mounted) await reload()
  } catch(error) {
    if(!mounted) return
    if(error instanceof AuthenticationError) authExpired.value=true
    problem.value=messageOf(error)
  } finally {savingCommandAudit.value=false}
}

async function resumeQueue() {
  resuming.value=true
  try {await api(`sessions/${props.conversation.id}/resume`,'POST');await reload(true);emit('saved')}
  catch(error) {if(error instanceof AuthenticationError) authExpired.value=true;problem.value=messageOf(error)}
  finally {resuming.value=false}
}

const compactionNow=ref(Date.now())
const compactionState=computed(()=>{
  const state=snapshot.value?.compaction
  if(!state || !compactionActive(state)) return state
  if(snapshot.value?.cancel_requested || snapshot.value?.phase==='Cancelled') return {...state,status:'cancelled' as const}
  if(snapshot.value?.phase==='Failed' || (typeof snapshot.value?.phase==='object' && snapshot.value.phase && 'Failed' in snapshot.value.phase)) return {...state,status:'failed' as const}
  return state
})
const compacting=computed(()=>compactionActive(compactionState.value))
const compactionText=computed(()=>compactionState.value ? formatCompaction(compactionState.value,compactionNow.value) : '')
let compactionTimer:ReturnType<typeof setInterval> | undefined
watch([compacting,()=>snapshot.value?.compaction?.progress?.started_at],([active])=>{
  clearInterval(compactionTimer)
  compactionTimer=undefined
  compactionNow.value=Date.now()
  if(active && snapshot.value?.compaction?.progress) compactionTimer=setInterval(()=>{compactionNow.value=Date.now()},1000)
},{immediate:true})
onBeforeUnmount(()=>clearInterval(compactionTimer))

// Apply the seed before the first render, with the same revision watermark as
// live snapshots. The observer still subscribes to catch changes after the GET.
if(props.initialSnapshot) receive(props.initialSnapshot,true)
</script>

<template>
  <section :aria-label="t('Разговор с Кодриком')" class="flex min-h-0 flex-1" :class="{'sidebar-conversation':browserSidebar}">
    <div class="flex min-h-0 min-w-0 flex-1 flex-col">
    <div v-if="searchOpen || search.trim()" class="reading-column mx-auto flex w-full max-w-3xl shrink-0 items-center gap-1 px-4 py-2 sm:px-6">
      <UInput ref="searchInput" v-model="search" :aria-label="t('Поиск в диалоге')" :placeholder="t('Найти в диалоге…')" icon="i-lucide-search" size="sm" class="min-w-0 flex-1" @keydown.enter.prevent="showMatch(matchIndex+1)" @keydown.esc="closeSearch" />
      <template v-if="search.trim()">
        <span role="status" class="whitespace-nowrap text-xs text-muted tabular-nums">{{ matches.length ? `${matchIndex+1} / ${matches.length}` : t("Нет совпадений") }}</span>
        <UButton icon="i-lucide-chevron-up" :aria-label="t('Предыдущее совпадение')" color="neutral" variant="ghost" size="sm" :disabled="!matches.length" @click="showMatch(matchIndex-1)" />
        <UButton icon="i-lucide-chevron-down" :aria-label="t('Следующее совпадение')" color="neutral" variant="ghost" size="sm" :disabled="!matches.length" @click="showMatch(matchIndex+1)" />
      </template>
      <UButton icon="i-lucide-x" :aria-label="t('Закрыть поиск')" color="neutral" variant="ghost" size="sm" @click="closeSearch" />
    </div>
    <div class="conversation-layout" :class="{'conversation-layout-home':homeView,'conversation-layout-centered':home && !submitting}">
    <div class="relative flex min-h-0 flex-1 flex-col">
      <div ref="transcript" data-testid="chat-transcript" class="min-h-0 flex-1 overflow-y-auto overscroll-contain" :class="{'flex flex-col justify-end':home}" @scroll="trackScroll">
        <div ref="transcriptContent" class="reading-column conversation-messages mx-auto w-full max-w-3xl space-y-5 px-4 py-6 sm:px-6">
          <p v-if="loading" role="status" class="text-muted text-sm"> {{ t("Загружаю историю…") }} </p>
          <div v-if="!loading && !submitting && !timeline.length && !queuedMessages.length && !snapshot?.command_approvals?.length" class="conversation-empty text-center space-y-3" :class="home ? 'pb-4' : 'py-12'">
            <KodrikLogo v-if="home && !browserSidebar" class="reading-wordmark mx-auto mb-5 h-10" />
            <h1 class="text-2xl font-semibold text-highlighted">{{ home ? t('С чего начнём?') : t('Есть мысль?') }}</h1>
            <p class="text-muted">{{ home ? t('Задайте вопрос, поделитесь идеей или отправьте файл и фото — разберёмся вместе.') : t('Начните с вопроса, задачи, файла или фотографии.') }}</p>
          </div>
          <template v-for="row in timeline" :key="row.key">
            <div v-if="row.audit" class="flex flex-wrap items-center justify-center gap-x-2 gap-y-1 text-center text-xs text-muted" data-testid="audit-mode-change">
              <UIcon name="i-lucide-shield" class="size-3.5 shrink-0" aria-hidden="true" />
              <span>{{ t('Проверка инструментов: {0}', `${auditModeLabel(row.audit.from)} → ${auditModeLabel(row.audit.to)}`) }}</span>
              <time :datetime="row.audit.created_at">{{ formatMessageTime(row.audit.created_at) }}</time>
            </div>
            <ChatItem v-else-if="row.message" :message="row.message" :environment="snapshot?.environment" :superseded="superseded" :actions="!editorLocked" :wakeups-by-id="wakeupsById"
              :editable="row.message.role==='user' && !locked && !busy && !snapshot?.queued.length && !editingMessage" :saving="editingMessage===row.message.id"
              :search-selected="matches[matchIndex]===row.message.id"
              @edit="text=>editMessage(row.message!,text)" @version="id=>emit('navigate',id)"
              @prompt="text=>{if(!editorLocked){draft=draft.trim()?`${draft}\n\n${text}`:text;focusInput()}}" />
          </template>
          <p v-if="snapshot?.live.current?.status === 'Active' && snapshot.live.current.preview" class="text-muted text-sm whitespace-pre-wrap break-all">{{ snapshot.live.current.preview }}</p>
          <div v-if="snapshot?.live.current?.text" data-testid="partial">
            <p v-if="snapshot.live.current.status === 'Interrupted'" class="text-muted text-sm"> {{ t("Незавершённая попытка") }} </p>
            <ChatItem :environment="snapshot?.environment" :message="{ id: 'partial', role: 'assistant', parts: [{ type: 'text', text: snapshot.live.current.text }] }" />
          </div>
          <UCollapsible v-if="snapshot?.live.interrupted?.text">
            <UButton :label="t('Предыдущая незавершённая попытка')" variant="ghost" color="neutral" trailing-icon="i-lucide-chevron-down" />
            <template #content><ChatMarkdown :text="snapshot.live.interrupted.text" /></template>
          </UCollapsible>
          <ChatItem v-for="message in queuedMessages" :key="message.id" :message="message" :environment="snapshot?.environment"
            :status="snapshot?.blocked_reason ? t('Передача приостановлена') : t('Сообщение будет передано агенту после завершения текущего инструмента или ответа')" />
          <UChatShimmer v-if="busy && !hint && !stopping && !snapshot?.command_approvals?.length" as="p" :text="t('Кодрик работает…')" role="status" aria-live="polite" class="text-sm" />
        </div>
      </div>
      <p v-if="connection" role="status" class="pointer-events-none absolute inset-x-3 top-2 mx-auto w-fit max-w-[calc(100%-1.5rem)] rounded-md border border-default bg-default px-2 py-1 text-center text-xs text-muted shadow-sm">{{ connection }}</p>
      <div v-if="!follow" class="pointer-events-none absolute inset-x-0 bottom-4 flex justify-center bg-transparent">
        <UButton :label="t('К последнему сообщению')" icon="i-lucide-arrow-down" color="neutral" variant="outline" class="pointer-events-auto" @click="scrollToLatest" />
      </div>
    </div>
    <div data-testid="chat-composer" class="reading-column mx-auto flex max-h-[75%] w-full max-w-3xl shrink-0 flex-col gap-2 px-3 py-2 sm:px-6" @dragover.prevent @drop.prevent.capture="drop" @paste.capture="paste">
      <form v-if="pendingQuestion" class="min-h-0 space-y-2 overflow-y-auto rounded-xl border border-default p-3"
        @submit.prevent="answerQuestion({kind:'text',text:questionText})">
        <div v-if="!snapshot?.pending_question && questions.length > 1" class="flex items-center gap-2 text-sm text-muted">
          <span>{{ t('Вопрос {0} из {1}', questionIndex + 1, questions.length) }}</span>
          <UButton type="button" size="xs" variant="ghost" icon="i-lucide-chevron-left" :aria-label="t('Предыдущий вопрос')" :disabled="answeringQuestion" @click="moveQuestion(-1)" />
          <UButton type="button" size="xs" variant="ghost" icon="i-lucide-chevron-right" :aria-label="t('Следующий вопрос')" :disabled="answeringQuestion" @click="moveQuestion(1)" />
        </div>
        <p class="whitespace-pre-wrap break-words text-sm font-medium">{{ pendingQuestion.prompt }}</p>
        <div class="flex flex-wrap gap-2">
          <UButton v-for="(option,index) in pendingQuestion.options" :key="index" type="button" size="sm" variant="outline"
            :label="option" :disabled="answeringQuestion" @click="answerQuestion({kind:'choice',index})" />
        </div>
        <div class="flex items-center gap-2">
          <UInput v-model="questionText" class="flex-1" :aria-label="t('Свой вариант')" :placeholder="t('Свой вариант')" :maxlength="4000" :disabled="answeringQuestion" />
          <UButton type="submit" :label="t('Ответить')" :disabled="!questionText.trim() || answeringQuestion" />
        </div>
        <p v-if="questionProblem" role="alert" class="text-sm text-error">{{ questionProblem }}</p>
      </form>
      <div v-if="problem || draftState.missingFiles.length || snapshot?.blocked_reason && snapshot.queued.length || attachmentsOpen || files.length || snapshot?.plan || snapshot?.subagents?.length || snapshot?.command_approvals?.length" class="min-h-0 space-y-3 overflow-y-auto overscroll-contain">
        <div v-if="problem" class="space-y-1">
          <p role="alert" class="text-sm text-error break-words">{{ t(problem) }}</p>
          <div class="flex flex-wrap gap-2">
            <UButton v-if="!home" :label="t('Обновить историю')" color="neutral" variant="link" size="sm" @click="problem = ''; reload(true)" />
            <UButton v-if="authExpired" :label="t('Войти')" :to="login()" external color="neutral" variant="link" size="sm" />
          </div>
        </div>
        <UAlert v-if="draftState.missingFiles.length" variant="soft" :description="t('Повторно выберите вложения: {0}. Браузер не сохраняет файлы после перезагрузки.', draftState.missingFiles.join(', '))"
          :actions="[{label:t('Убрать напоминание'),onClick:()=>{draftState.missingFiles=[]}}]" />
        <UAlert v-if="snapshot?.blocked_reason && snapshot.queued.length" variant="soft" :description="t('Передача сообщений приостановлена.')"
          :actions="[{label:t('Продолжить очередь'),loading:resuming,disabled:editorLocked || busy || resuming,onClick:resumeQueue}]" />
        <ChatCommandApprovals v-if="snapshot?.command_approvals?.length" :approvals="snapshot.command_approvals" :deciding="decidingCommands" :problems="commandProblems" :disabled="editorLocked || savingCommandAudit"
          @decide="decideCommand" @refresh="reload()" />
        <UFileUpload v-if="attachmentsOpen || files.length" :model-value="files" multiple layout="list" :disabled="editorLocked" :dropzone="false"
          :label="t('Добавить файлы и фото')" :description="t('До 25 вложений и 250 MB суммарно · фото до 20 MiB · файлы до 20 MB')"
          icon="i-lucide-paperclip" class="max-h-56 overflow-y-auto" @update:model-value="selectFiles" />
        <ChatSubagents v-if="snapshot?.subagents?.length" :agents="snapshot.subagents" :stopping="childStopping" :problems="childProblems" :disabled="editorLocked"
          :side-panel="canInspectChild" :selected="inspectedChild" @inspect="inspectChild" @stop="stopChild" @refresh="reload()" />
        <section v-if="snapshot?.plan" :aria-label="t('План выполнения')" data-testid="composer-plan" class="rounded-xl border border-default bg-default px-2.5">
          <UAccordion :items="[{label:currentPlanStep ? t('План · {0}',currentPlanStep) : t('План'),icon:'i-lucide-list-checks',value:'plan'}]"
            :ui="{body:'max-h-64 overflow-y-auto overscroll-contain pb-2.5',trigger:'gap-2.5 px-1.5 py-2.5 text-start font-semibold',label:'min-w-0 flex-1',leadingIcon:'text-muted'}">
            <template #default="{item}">
              <span class="block text-highlighted wrap-anywhere">{{ item.label }}</span>
              <span class="mt-1 flex flex-wrap gap-x-3 gap-y-1 text-xs font-medium tabular-nums">
                <span v-if="planCounts.running" class="text-primary">{{ t('В работе: {0}',planCounts.running) }}</span>
                <span v-if="planCounts.completed" class="text-success">{{ t('Готово: {0}',planCounts.completed) }}</span>
                <span v-if="planCounts.pending" class="text-muted">{{ t('Ожидают: {0}',planCounts.pending) }}</span>
              </span>
            </template>
            <template #body>
              <p v-if="snapshot.plan.explanation" class="px-2.5 pb-2 text-sm text-muted wrap-anywhere">{{ snapshot.plan.explanation }}</p>
              <ol :aria-label="t('Шаги плана')" class="divide-y divide-default border-y border-default">
                <li v-for="(step, index) in snapshot.plan.plan" :key="index" :aria-current="step.status==='in_progress' ? 'step' : undefined"
                  class="flex items-start gap-2.5 px-2.5 py-2.5">
                  <span class="grid size-5 shrink-0 place-items-center" :class="planState(step.status).color">
                    <UIcon :name="planState(step.status).icon" aria-hidden="true" class="size-4" :class="{'motion-safe:animate-spin':step.status==='in_progress'}" />
                  </span>
                  <span class="flex min-w-0 flex-1 flex-col items-start gap-0.5 sm:flex-row sm:items-baseline sm:justify-between sm:gap-3">
                    <span class="text-sm font-semibold text-highlighted wrap-anywhere">{{ step.step }}</span>
                    <span class="shrink-0 text-xs font-medium" :class="planState(step.status).color">{{ t(planState(step.status).label) }}</span>
                  </span>
                </li>
              </ol>
            </template>
          </UAccordion>
        </section>
      </div>
      <section v-if="browserSidebar" data-testid="tab-context" class="relative shrink-0 rounded-lg border border-default bg-default">
        <div v-if="tabExpanded" id="tab-context-preview" class="absolute bottom-full inset-x-0 mb-2 max-h-[45vh] overflow-auto rounded-lg border border-default bg-default p-3 shadow-lg" role="region" :aria-label="t('Содержимое вкладки')">
          <p v-if="tabPreviewLoading" role="status" class="text-sm text-muted">{{ t('Читаю вкладку…') }}</p>
          <p v-else-if="tabPreviewError" role="alert" class="text-sm text-error">{{ messageOf(tabPreviewError) }}</p>
          <template v-else-if="tabPreview">
            <p class="text-sm font-medium break-words">{{ tabPreview.title }}</p>
            <p class="mt-1 text-xs text-muted break-all">{{ tabPreview.url }}</p>
            <p v-if="tabPreview.truncated" class="mt-1 text-xs text-muted">{{ t('Снимок усечён') }}</p>
            <pre class="mt-3 whitespace-pre-wrap break-words text-xs">{{ tabPreview.text }}</pre>
          </template>
        </div>
        <div class="flex min-w-0 items-center gap-2 px-2 py-1">
          <button type="button" class="flex min-w-0 flex-1 items-center gap-2 text-left text-xs py-1" :aria-expanded="tabExpanded" aria-controls="tab-context-preview" @click="toggleTabPreview">
            <span class="min-w-0 flex-1 truncate" :title="tabState.url">{{ t('Вкладка: {0}', tabState.title || t('Текущая вкладка')) }}</span>
            <UIcon :name="tabExpanded?'i-lucide-chevron-down':'i-lucide-chevron-up'" class="size-4 shrink-0" />
          </button>
        </div>
      </section>
      <p v-if="conversation.subagent" class="text-center text-sm text-muted">{{ t('Сабагент · только просмотр') }}</p>
      <UChatPrompt v-if="!conversation.subagent" v-model="draft" as="div" :placeholder="t('Напишите Кодрику…')"
        class="chat-prompt shrink-0 gap-1.5 p-2" :ui="{footer:'flex items-center gap-1.5'}"
        @submit="submit">
        <template #body>
          <UEditor ref="prompt" v-model="draft" content-type="markdown" :placeholder="{placeholder:()=>t('Напишите Кодрику…'),mode:'firstLine'}"
            :editable="!editorLocked" :extensions="editorExtensions" :mention="false"
            :markdown="{markedOptions:{breaks:true}}"
            :editor-props="{handleKeyDown:(_view,event)=>editorKeydown(event),handlePaste:(_view,event)=>pasteMarkdown(event)}"
            :aria-label="t('Сообщение')" role="textbox" aria-multiline="true" :aria-readonly="editorLocked"
            name="chat-message" autocomplete="off" autocorrect="on" autocapitalize="sentences" spellcheck="true" enterkeyhint="send" class="chat-editor min-w-0 flex-1"
            :ui="{base:'min-h-8 max-h-26 overflow-auto px-0! py-1 text-base/6 text-default [scrollbar-width:none] *:my-0 [&_p]:leading-6 [&_li]:my-0'}" />
        </template>
        <template #footer>
          <UButton type="button" icon="i-lucide-paperclip" color="neutral" variant="ghost" size="md" :aria-label="t('Прикрепить файлы и фото')" :disabled="editorLocked" @click="attachmentsOpen = !attachmentsOpen" />
          <ChatModelPicker :session-id="home ? null : conversation.id" :key="conversation.id"
            :model="snapshot?.model" :model-override="draftState.model ?? snapshot?.model_override" :refresh="refreshModel" class="ml-auto max-w-[65%]"
            :disabled="(!home && !snapshot) || locked || !!editingMessage || savingCommandAudit"
            @update:model-override="draftState.model=$event" @saving="savingModel=$event" />
          <UButton v-if="busy && !hasDraft" type="button" icon="i-lucide-square" color="neutral" variant="outline"
            :aria-label="stopping ? t('Останавливаю') : t('Остановить')" size="md" :disabled="submitting || stopping || !!snapshot?.cancel_requested || authExpired" @click="stop" />
          <UButton v-else type="button" icon="i-lucide-arrow-up" :aria-label="t('Отправить')" size="md" :disabled="locked || !hasInput" @click="submit" />
        </template>
      </UChatPrompt>
      <div v-if="snapshot?.compaction || stopping || hint" class="min-h-0 space-y-1 overflow-y-auto text-xs text-muted">
        <p v-if="snapshot?.compaction" role="status" :aria-busy="compacting" class="flex items-center gap-1.5">
          <UIcon v-if="compacting" name="i-lucide-loader-circle" class="size-3 shrink-0 animate-spin motion-reduce:animate-none" aria-hidden="true" />
          {{ compactionText }}
        </p>
        <p v-if="stopping || hint" role="status" aria-live="polite">{{ stopping ? t("Останавливаю и сохраняю историю…") : t(hint) }}</p>
      </div>
      <p v-if="!conversation.subagent" class="chat-keyboard-hint hidden text-center text-xs text-muted sm:block"> {{ t("Enter — отправить · Shift + Enter — новая строка") }} </p>
    </div>
    <div v-if="homeView" aria-hidden="true" class="min-h-0" />
    </div>
    </div>
    <ChatSidePanel v-if="statisticsOpen || canInspectChild && selectedChild" ref="sidePanelView"
      :id="statisticsOpen ? 'chat-statistics' : 'chat-subagent-transcript'"
      :title="statisticsOpen ? t('Статистика диалога') : t('Диалог с сабагентом')"
      :close-label="statisticsOpen ? t('Закрыть статистику диалога') : t('Закрыть диалог с сабагентом')"
      :subtitle="statisticsOpen ? undefined : selectedChild?.task.trim().split('\n')[0]"
      :overlay="!desktop || browserSidebar" @close="closeSidePanel()">
      <ChatTokenUsage v-if="statisticsOpen" :session-id="conversation.id" :usage="tokenUsage" :cost="sessionCost" :run-cost="runCost"
        :context="contextTokens" :limit="contextLimit" :threshold="contextCompactionThreshold" />
      <ChatSubagentTranscript v-else-if="selectedChild" :key="selectedChild.id" :agent="selectedChild" />
    </ChatSidePanel>
  </section>
</template>

<style scoped>
.sidebar-conversation { min-width: 0; }
.sidebar-conversation .conversation-layout-home { display: flex; }
.sidebar-conversation .conversation-messages { padding: 1.25rem 1rem; }
.sidebar-conversation .conversation-empty { padding: 2rem 0.5rem; text-align: left; }
.sidebar-conversation .conversation-empty h1 { font-size: 1.25rem; line-height: 1.75rem; letter-spacing: -0.025em; }
.sidebar-conversation .conversation-empty p { font-size: 0.875rem; line-height: 1.6; }
.sidebar-conversation [data-testid='chat-composer'] { padding: 0.75rem; }
.sidebar-conversation .chat-prompt { border-radius: var(--app-radius-bubble); padding: 0.5rem; }
.sidebar-conversation .chat-editor :deep(.tiptap) { font-size: 0.875rem; }
.sidebar-conversation .chat-keyboard-hint { display: none; }

.chat-editor :deep(table) { border-collapse: collapse; width: 100%; }
.chat-editor :deep(th), .chat-editor :deep(td) { border: 1px solid var(--ui-border); padding: 0.125rem 0.5rem; min-width: 5rem; }
.chat-editor :deep(ul[data-type='taskList']) { list-style: none; padding: 0; }
.chat-editor :deep(li[data-type='taskItem']) { display: flex; align-items: baseline; gap: 0.5rem; padding: 0; }
.chat-editor :deep(li[data-type='taskItem'] > div) { flex: 1; }
.conversation-layout { display: flex; flex: 1; min-height: 0; flex-direction: column; }
.conversation-layout-home { display: grid; grid-template-columns: minmax(0, 1fr); grid-template-rows: minmax(0, 1fr) auto minmax(0, 0fr); }
.conversation-layout-home > [data-testid='chat-composer'] { max-height: calc(var(--chat-viewport-height, 100dvh) * 0.75); }
@media (min-width: 1024px) {
  .conversation-layout-centered { grid-template-rows: minmax(0, 1fr) auto minmax(0, 1fr); }
}
</style>
