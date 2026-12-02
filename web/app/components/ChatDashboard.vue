<script setup lang="ts">
import {createReusableTemplate, useDocumentVisibility, useIntervalFn, useMediaQuery} from '@vueuse/core'
import {locale, t} from '../utils/i18n'
import { api, base, checkedFetch, endpoint, login, messageOf, type Conversation, type ConversationDraft, type PublishedPage, type Snapshot } from '../utils/api'
import {conversationTitle,shortConversationTitle,conversationRows,conversationPageSize} from '../utils/chat-presentation'
import {useWebhooks} from '../utils/webhooks'
import {useWakeups, wakeupCountdown, wakeupStatus} from '../utils/wakeups'
import {initializePush, pushEnabled, updatePushPresence, refreshPushPermission} from '../utils/push'
import icon from '../../public/chat/icon.svg?raw'
import {faviconHref, type ChatActivity} from '../utils/favicon'
import {accountKey,accountLabel,usersPath,type User} from '../utils/users'
import {settingsAreas,type SettingsArea} from '../utils/settings'

const sessions = ref<Conversation[]>([])
const selected = ref<Conversation | null>(null)
const homeConversation: Conversation = {id:'new',title:'',busy:false,unread:false,unread_session_id:null,updated_at:null}
const conversationKey = ref(0)
const conversationSeed = shallowRef<Snapshot>()
const initializing = ref(true)
const activity=ref<ChatActivity>({busy:false,unread:false})
const faviconFrame=ref(0)
const reducedMotion=useMediaQuery('(prefers-reduced-motion: reduce)')
useIntervalFn(()=>{if(activity.value.busy && !activity.value.unread && !reducedMotion.value) faviconFrame.value=(faviconFrame.value+1)%6},240)
// Replace the server-injected link instead of leaving two competing favicons.
const favicon=document.querySelector<HTMLLinkElement>('link[rel="icon"]')
const originalFavicon=favicon?.href
watchEffect(()=>{if(favicon) favicon.href=faviconHref(icon,activity.value,faviconFrame.value,reducedMotion.value)})
onBeforeUnmount(()=>{if(favicon && originalFavicon) favicon.href=originalFavicon})
let activityLoading=false
async function refreshActivity() {
  if(activityLoading) return
  activityLoading=true
  try {activity.value=await api<ChatActivity>('activity')}
  catch { /* Keep the last known state while offline. */ }
  finally {activityLoading=false}
}
const updatesOnline=ref(false)
const error = ref('')
const menu = ref(false)
const colorMode=useColorMode()
const backgroundColor=computed(()=>colorMode.value==='dark' ? menu.value?'#1e1e2e':'#23273a' : '#eff1f5')
useHead(()=>({
  meta:[{name:'theme-color',content:backgroundColor.value}],
  bodyAttrs:{style:{'background-color':backgroundColor.value}},
}))
const [DefineRail, ReuseRail] = createReusableTemplate()
const desktop = useMediaQuery('(min-width: 1024px)')
watch(desktop, value => { if(value) menu.value=false })
type Section = 'chat'|'pages'|'webhooks'|'wakeups'|'profile'|'settings'|'users'
function readLocation():{section:Section;id:string|null} {
  const [section,id]=window.location.pathname.slice(base.pathname.length).split('/').slice(1)
  return {section:section==='pages' || section==='webhooks' || section==='wakeups' || section==='profile' || section==='settings' || section==='users'?section:'chat',id:id?decodeURIComponent(id):null}
}
const section = ref<Section>(readLocation().section)
const owner=ref(false)
const checkingOwner=ref(true)
const usersAccount=ref<string|null>(null)
const users=ref<User[]>([])
const settingsDirty=ref(false)
const settingsArea=ref<SettingsArea>('config')
watch(section,value=>{if(value!=='settings') settingsArea.value='config'})
function chooseSettingsArea(area:SettingsArea) {
  settingsArea.value=area
  menu.value=false
}
function canLeaveSettings() {
  return section.value!=='settings' || !settingsDirty.value || window.confirm(t('Отбросить несохранённые изменения настроек?'))
}
// Avoid mounting the usage page before its initial location is restored.
const restoring = ref(section.value==='users')
const locationError = ref(false)
const navigationRevision=ref(0)
let openingConversation:AbortController|undefined
const selectionFailure=shallowRef<{message:string;retry:()=>void}>()
const webhookTab = ref(new URLSearchParams(window.location.search).get('view')==='events'?'events':'hooks')
const showEvents = computed(()=>section.value==='webhooks' && webhookTab.value==='events')
const viewingConversation = computed(()=>section.value==='chat' || showEvents.value && !!selected.value?.webhook)
const conversationVisible = computed(()=>viewingConversation.value && !restoring.value && !locationError.value)
const pushConversation = computed(()=>conversationVisible.value ? selected.value?.id ?? null : null)
const reportPushPresence = () => { refreshPushPermission(); void updatePushPresence(pushConversation.value) }
const reportWindowPresence = () => {
  reportPushPresence()
  if(!updatesOnline.value && !document.hidden) void refreshActivity()
}
watch([pushConversation,pushEnabled],reportPushPresence)
useIntervalFn(reportPushPresence,15000)
const webhooks = useWebhooks(computed(()=>section.value==='webhooks' && !showEvents.value))
const dashboardVisible=useDocumentVisibility()
const wakeups = useWakeups(computed(()=>section.value==='wakeups'),computed(()=>
  owner.value && dashboardVisible.value==='visible' && (conversationVisible.value && !!selected.value
    || (section.value==='chat' || showEvents.value) && (desktop.value || menu.value)),
))
const completedWakeups=computed(()=>new Map(wakeups.items
  .filter(item=>owner.value && !!selected.value && item.source_session===selected.value.id
    && (item.completed_at || ['ready','sending','completed','sent'].includes(item.status)))
  .map(item=>[item.id,item])))
const countdownNow=ref(Date.now())
const countdownFormat=computed(()=>new Intl.RelativeTimeFormat(locale.value,{style:'short'}))
useIntervalFn(()=>{if(dashboardVisible.value==='visible' && wakeups.nextByConversation.size) countdownNow.value=Date.now()},1000)
const wakeupSearch = ref('')
const visibleWakeups = computed(()=>wakeups.items.filter(item=>item.instruction.toLowerCase().includes(wakeupSearch.value.trim().toLowerCase())))
const webhookSearch = ref('')
const visibleWebhooks = computed(() => {
  const query = webhookSearch.value.trim().toLowerCase()
  return webhooks.hooks.filter(hook => hook.name.toLowerCase().includes(query))
})
const sections = [
  {id:'chat',label:'Чат',icon:'i-lucide-messages-square'},
  {id:'wakeups',label:'Пробуждения',icon:'i-lucide-alarm-clock'},
  {id:'pages',label:'Страницы',icon:'i-lucide-panels-top-left'},
  {id:'webhooks',label:'Вебхуки',icon:'i-lucide-webhook'},
  {id:'users',label:'Пользователи',icon:'i-lucide-users'},
] as const
const visibleSections = computed(()=>sections.filter(item=>item.id==='users'?owner.value:!['webhooks','wakeups'].includes(item.id) || webhooks.allowed))
function sectionUnread(id:string) {
  return id==='chat' ? activity.value.unread_chats ?? 0 : id==='webhooks' ? activity.value.unread_events ?? 0 : 0
}
function sectionLabel(id:string,label:string) {
  const count=sectionUnread(id)
  return count ? `${t(label)} · ${t('Непрочитанных: {0}',count)}` : t(label)
}
const sectionTitle = computed(()=>section.value==='settings'?t('Настройки'):section.value==='wakeups'?t('Пробуждения'):section.value==='chat'?t('Диалоги'):showEvents.value?t('События'):section.value==='pages'?t('Страницы'):section.value==='profile'?t('Профиль'):t('Вебхуки'))
const menuLabel = computed(()=>section.value==='users'?t('Показать меню'):section.value==='settings'?t('Настройки'):section.value==='wakeups'?t('Показать пробуждения'):section.value==='chat'?t('Показать диалоги'):section.value==='pages'?t('Показать страницы'):section.value==='profile'?t('Показать профиль'):t('Показать вебхуки'))
const selectedPage = ref<PublishedPage | null>(null)
const pageRevision = ref(0)
const pageCatalogRevision = ref(0)
const pageToDelete = ref<PublishedPage | null>(null)
const deletingPage = ref(false)
const pageDeleteError = ref('')
const pageDocumentUrl = computed(() => selectedPage.value ? new URL('document.json', selectedPage.value.url).href : '')
const mainTitle = computed(()=>section.value==='users'?t('Пользователи'):section.value==='settings'?t('Настройки'):section.value==='wakeups'?t('Пробуждения'):viewingConversation.value ? selected.value ? conversationTitle(selected.value) : t('Кодрик') : showEvents.value ? t('События') : section.value==='profile' ? t('Профиль') : section.value==='pages' ? selectedPage.value?.title ?? t('Страницы') : webhooks.current?.name ?? t(webhooks.editing?'Новый вебхук':'Вебхуки'))
const conversationView = useTemplateRef('conversationView')
let focusAfterMenu=false
const creating = ref(false)
const search = ref('')
const unreadOnly = ref(false)
const markingRead = ref(false)
const markReadError = ref('')
const webhookViews = computed(()=>[
  {label:t('Вебхуки'),icon:'i-lucide-webhook',value:'hooks'},
  {label:t('События'),icon:'i-lucide-history',value:'events'},
])
const listing = ref(false)
const listError = ref('')
const retryReset = ref(true)
const hasMore = ref(false)
const searching = computed(()=>listing.value && !!search.value.trim())
const conversationSearch = ref('')
const conversationSearchOpen = ref(false)
async function openConversationSearch(event:KeyboardEvent) {
  if(event.defaultPrevented || event.isComposing || event.shiftKey || event.altKey || !(event.ctrlKey || event.metaKey) || event.key.toLowerCase()!=='f') return
  if(!viewingConversation.value || !selected.value || restoring.value || locationError.value || menu.value || management.value) return
  event.preventDefault()
  conversationSearchOpen.value=true
  await nextTick()
  conversationView.value?.focusSearch()
}
const managing = ref<Conversation|null>(null)
const management = ref<'rename'|'delete'|null>(null)
const title = ref('')
const saving = ref(false)
const drafts = reactive<Record<string,ConversationDraft>>({})
const visibleSessions = computed(()=>conversationRows(sessions.value).map(session=>({
  ...session,nextWakeup:owner.value ? wakeups.nextByConversation.get(session.root_id ?? session.id) : undefined,
})))
function countdown(dueAt:string) {return wakeupCountdown(dueAt,countdownNow.value,countdownFormat.value)}
function conversationRowLabel(session:typeof visibleSessions.value[number]) {
  const title=conversationTitle(session)
  return session.nextWakeup ? `${title} · ${t('Ближайшее пробуждение: {0}',countdown(session.nextWakeup.due_at))}` : title
}
const pageSize=30
let listQuery=''
let nextOffset=0
let listRevision=0
let disposed=false
let searchTimer:ReturnType<typeof setTimeout>|undefined
async function loadSessions(reset=false) {
  const query=search.value.trim()
  const webhookEvents=showEvents.value
  const unread=unreadOnly.value
  const queryKey=`${webhookEvents}:${unread}:${query}`
  if(disposed || !reset && (listing.value || !hasMore.value || listQuery!==queryKey)) return false
  const target=reset && listQuery===queryKey ? Math.max(pageSize,nextOffset) : pageSize
  const revision=++listRevision
  let offset=reset ? 0 : nextOffset
  const items=reset ? [] : [...sessions.value]
  let more=false
  listing.value=true
  listError.value=''
  try {
    do {
      const found=await api<Conversation[]>(`sessions?limit=${pageSize}&offset=${offset}&q=${encodeURIComponent(query)}&webhooks=${webhookEvents}&unread=${unread}`)
      if(disposed || revision!==listRevision) return false
      for(const item of found) {
        const index=items.findIndex(existing=>(existing.root_id ?? existing.id)===(item.root_id ?? item.id))
        if(index<0) items.push(item)
        else items[index]=item
      }
      const count=query ? found.length : conversationPageSize(found)
      offset+=count
      more=count===pageSize
    } while(reset && more && offset<target)
    sessions.value=items
    listQuery=queryKey
    nextOffset=offset
    hasMore.value=more
    return true
  } catch(reason) {
    if(revision===listRevision) {listError.value=messageOf(reason);retryReset.value=reset}
    return false
  }
  finally {if(revision===listRevision) listing.value=false}
}
function scrollSessions(event:Event) {
  const list=event.currentTarget as HTMLElement
  if(list.scrollHeight-list.scrollTop-list.clientHeight<80) void loadSessions()
}
watch([search,showEvents,unreadOnly],()=>{
  clearTimeout(searchTimer);listRevision++;listing.value=false
  sessions.value=[];nextOffset=0;hasMore.value=false
  searchTimer=setTimeout(()=>{void loadSessions(true)},200)
})
onBeforeUnmount(()=>{disposed=true;clearTimeout(searchTimer);listRevision++;beginNavigation()})
const dateFormat = computed(() => new Intl.DateTimeFormat(locale.value,{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'}))
const chatUrl = new URL('app/chat', base).pathname
const browserSidebar = new URLSearchParams(window.location.search).get('browser_sidebar')==='1'
const readingRoom = computed(() => section.value === 'chat' && !browserSidebar)
const readingHistory = computed(() => !browserSidebar && (section.value === 'chat' || showEvents.value))
const readingWorkspace = computed(() => !browserSidebar && ['pages','wakeups','webhooks','profile','users'].includes(section.value) && !viewingConversation.value)

function notifySidebarLocation(url:URL) {
  if(browserSidebar && window.parent!==window && section.value==='chat') {
    window.parent.postMessage({type:'kodrik-tab-location',path:url.pathname},'chrome-extension://iiajbdommloibgimhfmoojnhknbaklih')
  }
}

function beginNavigation() {
  openingConversation?.abort()
  openingConversation=undefined
  selectionFailure.value=undefined
  return ++navigationRevision.value
}

function replaceConversation(conversation:Conversation|null, seed?:Snapshot) {
  if(selected.value?.id!==conversation?.id) {
    conversationSeed.value=seed
    conversationKey.value++
  }
  selected.value=conversation && seed ? {
    ...conversation,busy:seed.busy,title:seed.title || conversation.title,
    title_default:seed.title_default ?? conversation.title_default,
    title_pending:seed.title_pending ?? conversation.title_pending,
  } : conversation
}

async function loadConversationSeed(id:string,signal:AbortSignal):Promise<Snapshot> {
  const response=await checkedFetch(endpoint(`sessions/${encodeURIComponent(id)}/run`),{signal,cache:'no-store'})
  const view:Snapshot=await response.json()
  if(view?.type!=='snapshot' || view.session_id!==id || !Number.isSafeInteger(view.revision) || view.revision<0 ||
    !Array.isArray(view.messages) || !Array.isArray(view.queued) || !view.live) {
    throw new Error(t('Не удалось подключиться к серверу.'))
  }
  return view
}

function writeLocation(push=false) {
  beginNavigation();restoring.value=false;locationError.value=false;error.value=''
  const event=showEvents.value && selected.value?.webhook ? selected.value : null
  const id=event?.id ?? (section.value==='users'?usersAccount.value:section.value==='wakeups'?wakeups.selected:section.value==='chat'?selected.value?.id:section.value==='pages'?selectedPage.value?.slug:section.value==='webhooks' && !showEvents.value?webhooks.selected:null)
  const url=new URL(window.location.href)
  url.pathname=new URL(`app/${event?'chat':section.value}${id?`/${encodeURIComponent(id)}`:''}`,base).pathname
  url.search=showEvents.value && !event?'?view=events':''
  if(browserSidebar) url.searchParams.set('browser_sidebar','1')
  url.hash=''
  notifySidebarLocation(url)
  if(url.href===window.location.href) return
  if(push) window.history.pushState(window.history.state,'',url)
  else window.history.replaceState(window.history.state,'',url)
}

async function restoreLocation() {
  if(!canLeaveSettings()) {writeLocation();return}
  const revision=beginNavigation()
  const target=readLocation()
  const keepConversation=target.section==='chat' && !!selected.value && conversationVisible.value
  const request=target.section==='chat' ? openingConversation=new AbortController() : undefined
  restoring.value=!keepConversation;locationError.value=false;error.value='';menu.value=false;focusAfterMenu=false
  if(!keepConversation) section.value=target.section
  usersAccount.value=target.section==='users'?target.id:null
  try {
    if(target.section==='chat') {
      const id=target.id
      const signal=request!.signal
      const conversation=id ? sessions.value.find(item=>item.id===id) ?? await loadConversation(id,signal) : null
      if(revision!==navigationRevision.value) return
      const seed=id && keepConversation && selected.value?.id!==id ? await loadConversationSeed(id,signal) : undefined
      if(revision!==navigationRevision.value) return
      if(selected.value?.id!==conversation?.id) {conversationSearchOpen.value=false;conversationSearch.value=''}
      replaceConversation(conversation,seed)
      section.value=conversation?.webhook?'webhooks':'chat'
      if(conversation?.webhook) webhookTab.value='events'
      if(conversation) rememberBranch(conversation)
    } else if(target.section==='pages') {
      selectedPage.value=null
      if(target.id) {
        const response=await checkedFetch(new URL('api/pages',base))
        const pages:PublishedPage[]=await response.json()
        if(revision!==navigationRevision.value) return
        const page=pages.find(page=>page.slug===target.id)
        if(!page) throw new Error(t('Страница удалена или не найдена.'))
        selectedPage.value=page;pageRevision.value++
      }
    } else if(target.section==='wakeups') {
      wakeups.choose(target.id)
      await wakeups.load()
    } else if(target.section==='webhooks') {
      webhookTab.value=!target.id && new URLSearchParams(window.location.search).get('view')==='events'?'events':'hooks'
      webhooks.clear()
      await webhooks.load()
      if(revision!==navigationRevision.value) return
      if(webhooks.error) throw new Error(webhooks.error)
      if(!webhooks.allowed) throw new Error(t('Вебхуки доступны только владельцу.'))
      if(target.id) {
        const hook=webhooks.hooks.find(hook=>hook.id===target.id)
        if(!hook) throw new Error(t('Вебхук удалён или не найден.'))
        webhooks.choose(hook)
      }
    }
  } catch(reason) {
    if(revision===navigationRevision.value) {
      if(keepConversation && selected.value) {
        selectionFailure.value={message:messageOf(reason),retry:()=>void restoreLocation()}
      } else {
        locationError.value=true;error.value=messageOf(reason)
        if(target.section==='chat') {section.value='chat';replaceConversation(null)}
      }
    }
  } finally {
    await nextTick()
    if(revision===navigationRevision.value) {
      if(openingConversation===request) openingConversation=undefined
      restoring.value=false
      if(!locationError.value) notifySidebarLocation(new URL(window.location.href))
    }
  }
}
watch(()=>wakeups.selected,()=>{
  if(section.value==='wakeups' && !restoring.value) writeLocation()
},{flush:'post'})
watch(()=>webhooks.selected,()=>{
  if(section.value==='webhooks' && !showEvents.value && !restoring.value) writeLocation()
},{flush:'post'})
function chooseWebhookTab(value:'hooks'|'events') {
  webhookTab.value=value
  writeLocation()
}

function draftFor(id:string):ConversationDraft {
  if(!drafts[id]) {
    let text='',missingFiles:string[]=[],model:string|null=null
    try {
      const saved=JSON.parse(sessionStorage.getItem(`kodrik.draft.${id}`)||'null')
      if(typeof saved?.text==='string') text=saved.text
      if(typeof saved?.model==='string') model=saved.model
      if(Array.isArray(saved?.files)) missingFiles=saved.files.filter((file:unknown)=>typeof file==='string')
    } catch {}
    drafts[id]={text,files:[],missingFiles,revision:0,model}
  }
  return drafts[id]!
}

async function refresh() {
  const revision=navigationRevision.value
  try {
    if(!await loadSessions(true)) return
    if(revision!==navigationRevision.value) return
    if(section.value==='chat' && !locationError.value) error.value = ''
    if(selected.value) {
      const current=selected.value
      const item=sessions.value.find(item=>(item.root_id ?? item.id)===(current.root_id ?? current.id)) ?? await api<Conversation>(`sessions/${current.id}`)
      if(revision===navigationRevision.value && selected.value?.id===current.id) selected.value={...current,...item,id:current.id}
    } else if(section.value==='chat' && readLocation().id && !creating.value && !openingConversation && !locationError.value) {
      await restoreLocation()
    }
  } catch (reason) {if(revision===navigationRevision.value) error.value = messageOf(reason)}
}

function refreshSidebar() {
  if(document.hidden || !desktop.value && !menu.value || restoring.value) return
  if(section.value==='chat' || showEvents.value) {
    if(!listing.value && !creating.value && !saving.value) void refresh()
  } else if(section.value==='webhooks' && webhooks.allowed && !webhooks.saving) {
    void webhooks.load()
  }
}
const sessionsDirty=ref(false)
watchEffect(()=>{
  if(!sessionsDirty.value || initializing.value || dashboardVisible.value!=='visible' || !desktop.value && !menu.value || restoring.value || listing.value || creating.value || saving.value || section.value!=='chat' && !showEvents.value) return
  sessionsDirty.value=false
  void refresh()
},{flush:'post'})
useIntervalFn(()=>{
  if(!updatesOnline.value && !document.hidden) void refreshActivity()
  if(!updatesOnline.value || section.value==='webhooks' && !showEvents.value) refreshSidebar()
},5000)
watch(menu,open=>{if(open && (!updatesOnline.value || section.value==='webhooks' && !showEvents.value)) refreshSidebar()})
function refreshAfterConversationChange() {
  if(!updatesOnline.value) {void refresh();void refreshActivity()}
}

async function markAllRead() {
  if(markingRead.value) return
  markingRead.value=true;markReadError.value=''
  try {
    await api('sessions/read-all','POST',{webhooks:showEvents.value})
    await Promise.all([refresh(),refreshActivity()])
  } catch(reason) {markReadError.value=messageOf(reason)}
  finally {markingRead.value=false}
}

async function openWebhookConversation(id:string) {
  if(await select(id)) await refresh()
}

async function loadConversation(id:string, signal:AbortSignal):Promise<Conversation> {
  const response=await checkedFetch(endpoint(`sessions/${encodeURIComponent(id)}`),{signal})
  return response.json()
}

function rememberBranch(conversation:Conversation) {
  const revision=navigationRevision.value
  if(!conversation.subagent) api(`sessions/${encodeURIComponent(conversation.id)}/select`,'POST').catch(reason=>{if(revision===navigationRevision.value) error.value=messageOf(reason)})
}

async function select(target:Conversation|string) {
  if(!canLeaveSettings()) return
  const revision=beginNavigation()
  const request=openingConversation=new AbortController()
  const query=search.value.trim()
  const interruptedRestore=restoring.value
  const previousId=selected.value?.id
  // Leave the displayed component (including its operations and draft) on the
  // old session until the target's authorized snapshot can replace it in one render.
  try {
    const conversation=typeof target==='string' ? await loadConversation(target,request.signal) : target
    if(revision!==navigationRevision.value) return
    const seed=selected.value?.id!==conversation.id ? await loadConversationSeed(conversation.id,request.signal) : undefined
    if(revision!==navigationRevision.value) return
    commitSelection(conversation,seed,false,query)
    return true
  } catch(reason) {
    if(revision===navigationRevision.value) {
      if(interruptedRestore || previousId!==selected.value?.id || readLocation().section==='chat' && readLocation().id!==(selected.value?.id ?? null)) writeLocation()
      selectionFailure.value={message:messageOf(reason),retry:()=>void select(target)}
    }
  } finally {
    if(openingConversation===request) openingConversation=undefined
  }
}

function commitSelection(conversation:Conversation, seed?:Snapshot, preserveView=false, query='') {
  section.value = conversation.webhook ? 'webhooks' : 'chat'
  if(conversation.webhook) webhookTab.value='events'
  focusAfterMenu=menu.value
  const root=conversation.root_id ?? conversation.id
  try {
    const key=`kodrik.branches.${root}`
    const ids=JSON.parse(sessionStorage.getItem(key)||'[]')
    sessionStorage.setItem(key,JSON.stringify([...new Set([...ids,conversation.id])]))
  } catch {}
  if(preserveView) selected.value=conversation // The home composer is submitting on this same instance.
  else replaceConversation(conversation,seed)
  writeLocation()
  conversationSearch.value=conversation.snippet ? query : ''
  conversationSearchOpen.value=!!conversationSearch.value
  menu.value = false
  if(!focusAfterMenu) void nextTick(()=>conversationView.value?.focusInput())
  rememberBranch(conversation)
}

function sidebarCloseFocus(event:Event) {
  if(!focusAfterMenu) return
  focusAfterMenu=false
  event.preventDefault()
  void nextTick(()=>conversationView.value?.focusInput())
}

let menuSwipe:Touch|undefined
function startMenuSwipe(event:TouchEvent) {
  menuSwipe=undefined
  if(menu.value || webhooks.saving || event.touches.length!==1 || !window.matchMedia('(max-width: 1023px)').matches) return
  const touch=event.touches[0]
  if(touch && touch.clientX<=24) menuSwipe=touch
}

function moveMenuSwipe(event:TouchEvent) {
  if(!menuSwipe) return
  const touch=event.touches[0]
  if(menu.value || webhooks.saving || event.touches.length!==1 || !touch || touch.identifier!==menuSwipe.identifier) {
    menuSwipe=undefined
    return
  }
  const dx=touch.clientX-menuSwipe.clientX,dy=Math.abs(touch.clientY-menuSwipe.clientY)
  if(dx < -12 || dy>12 && dy>Math.abs(dx)) {
    menuSwipe=undefined
    return
  }
  if(dx>12 && dx>dy*1.5) {
    if(event.cancelable) event.preventDefault()
    if(dx>=64) {
      menuSwipe=undefined
      menu.value=true
    }
  }
}

function endMenuSwipe() { menuSwipe=undefined }

function bindPageMenuSwipe(event:Event) {
  const document=(event.target as HTMLIFrameElement).contentDocument
  if(!document) return
  // Iframe touches do not bubble to the dashboard; listeners live with its document.
  document.addEventListener('touchstart',startMenuSwipe,{passive:true})
  document.addEventListener('touchmove',moveMenuSwipe,{passive:false})
  document.addEventListener('touchend',endMenuSwipe)
  document.addEventListener('touchcancel',endMenuSwipe)
}

function openPage(page: PublishedPage) {
  if(!canLeaveSettings()) return
  section.value = 'pages'
  selectedPage.value = page
  pageRevision.value++
  focusAfterMenu = false
  menu.value = false
  writeLocation()
}

function closePage() {
  section.value = selected.value?.webhook ? 'webhooks' : 'chat'
  if(selected.value?.webhook) webhookTab.value='events'
  writeLocation()
  void nextTick(() => conversationView.value?.focusInput())
}

function confirmPageDeletion(page: PublishedPage) {
  focusAfterMenu = false
  menu.value = false
  pageDeleteError.value = ''
  pageToDelete.value = page
}

async function deletePage() {
  if (!pageToDelete.value || deletingPage.value) return
  const slug = pageToDelete.value.slug
  deletingPage.value = true
  pageDeleteError.value = ''
  try {
    const response = await fetch(new URL(`api/pages/${encodeURIComponent(slug)}`, base), {
      method: 'DELETE', headers: {'Accept-Language': locale.value},
    })
    if (response.status === 401) throw new Error(t('Сессия истекла. Войдите снова.'))
    if (!response.ok && response.status !== 404) throw new Error(t('Не удалось удалить страницу. Попробуйте ещё раз.'))
    if (selectedPage.value?.slug === slug) {
      selectedPage.value = null
      if (section.value === 'pages') writeLocation()
    }
    pageCatalogRevision.value++
    pageToDelete.value = null
  } catch (reason) {
    pageDeleteError.value = messageOf(reason)
  } finally { deletingPage.value = false }
}

function openUsers(account:string|null) {
  if(!owner.value || !canLeaveSettings()) return
  section.value='users'
  usersAccount.value=account
  writeLocation(true)
  focusAfterMenu=false
  menu.value=false
}

function followUser(event:MouseEvent,account:string|null) {
  if(event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return
  event.preventDefault()
  openUsers(account)
}

function openSection(next:Section) {
  if(next==='users') {openUsers(null);return}
  if(next===section.value || !canLeaveSettings()) return
  if(next==='chat' && selected.value?.webhook) replaceConversation(null)
  section.value=next
  writeLocation()
  focusAfterMenu=false
  if(next==='profile' || next==='settings') menu.value=false
  else if(window.matchMedia('(max-width: 1023px)').matches) menu.value=true
}

function chooseWakeup(id:string) {
  wakeups.choose(id)
  writeLocation()
  focusAfterMenu=false
  menu.value=false
}

function chooseWebhook(hook?:typeof webhooks.hooks[number]) {
  webhookTab.value='hooks'
  webhooks.choose(hook)
  writeLocation()
  focusAfterMenu=false
  menu.value=false
}

function manage(session:Conversation,action:'rename'|'delete') {
  menu.value=false
  managing.value=session;title.value=conversationTitle(session);management.value=action;error.value=''
}
async function togglePin(session:Conversation) {
  try {
    await api(`sessions/${session.id}/pin`,'POST',{pinned:!session.pinned})
    await refresh()
  } catch(reason) {error.value=messageOf(reason)}
}
async function saveManagement() {
  if(!managing.value || saving.value) return
  saving.value=true
  const session=managing.value
  try {
    await api(`sessions/${session.id}`,management.value==='rename'?'PATCH':'DELETE',management.value==='rename'?{title:title.value}:undefined)
    if(management.value==='delete') {
      const root=session.root_id ?? session.id
      if((selected.value?.root_id ?? selected.value?.id)===root) {
        replaceConversation(null)
        writeLocation()
      }
      try {
        const ids=JSON.parse(sessionStorage.getItem(`kodrik.branches.${root}`)||'[]')
        for(const id of [root,session.id,...ids]) {
          delete drafts[id];sessionStorage.removeItem(`kodrik.draft.${id}`);sessionStorage.removeItem(`kodrik.pending.${id}`)
        }
        sessionStorage.removeItem(`kodrik.branches.${root}`)
      } catch {}
    }
    management.value=null
    await refresh()
  } catch(reason) {error.value=messageOf(reason)}
  finally {saving.value=false}
}

async function openVersion(id:string) {
  if(!selected.value) return
  if(await select({...selected.value,id,snippet:null,match_message:null})) await refresh()
}
function removed() {
  replaceConversation(null)
  // A 404 from an old observer must not cancel a newer open intent.
  if(!openingConversation) {writeLocation();void refresh()}
}

function newDraft() {
  if(!canLeaveSettings()) return
  if(creating.value) return
  section.value='chat'
  selected.value=null
  conversationSeed.value=undefined
  conversationKey.value++
  conversationSearch.value=''
  conversationSearchOpen.value=false
  menu.value=false
  const draft=draftFor('new')
  Object.assign(draft,{text:'',files:[],missingFiles:[],model:null,revision:draft.revision+1})
  sessionStorage.removeItem('kodrik.draft.new')
  writeLocation()
  void nextTick(()=>conversationView.value?.focusInput())
}

async function create(fromHome = false) {
  if (creating.value) return
  const revision=navigationRevision.value
  creating.value = true
  try {
    const conversation = await api<Conversation>('sessions', 'POST')
    if(revision!==navigationRevision.value) return
    if(fromHome) {
      drafts[conversation.id] = draftFor('new')
      delete drafts.new
    }
    commitSelection(conversation,undefined,fromHome)
    await refresh()
    return conversation
  } catch (reason) {if(revision===navigationRevision.value) error.value=messageOf(reason)}
  finally { creating.value = false }
}

onMounted(() => {
  void checkedFetch(new URL('api/profile',base),{cache:'no-store'}).then(response=>response.json()).then(profile=>{owner.value=profile.owner===true}).catch(()=>{}).finally(()=>{checkingOwner.value=false})
  window.addEventListener('popstate',restoreLocation)
  onBeforeUnmount(()=>window.removeEventListener('popstate',restoreLocation))
  void initializePush().then(reportPushPresence)
  document.addEventListener('visibilitychange',reportWindowPresence)
  document.addEventListener('keydown',openConversationSearch)
  window.addEventListener('focus',reportWindowPresence)
  window.addEventListener('blur',reportPushPresence)
  window.addEventListener('storage',reportPushPresence)
  const clearPresence = () => { void updatePushPresence(null) }
  window.addEventListener('pagehide',clearPresence)
  onBeforeUnmount(()=>{
    clearPresence()
    document.removeEventListener('visibilitychange',reportWindowPresence)
    document.removeEventListener('keydown',openConversationSearch)
    window.removeEventListener('focus',reportWindowPresence)
    window.removeEventListener('blur',reportPushPresence)
    window.removeEventListener('storage',reportPushPresence)
    window.removeEventListener('pagehide',clearPresence)
  })
  const target=section.value==='chat'?Promise.resolve():restoreLocation()
  let initial=true
  function initialize() {
    if(!initial) return
    initial=false
    void Promise.all([refresh(),target]).finally(() => {
      initializing.value = false
      if(!restoring.value && !locationError.value) notifySidebarLocation(new URL(window.location.href))
    })
  }
  function fallback() {
    updatesOnline.value=false
    initialize()
    void refreshActivity()
  }
  let updates:EventSource|undefined
  let startup:ReturnType<typeof setTimeout>|undefined
  let reconnect:ReturnType<typeof setTimeout>|undefined
  function connect() {
    const stream=updates=new EventSource(endpoint('updates'))
    startup=setTimeout(fallback,1500)
    stream.onmessage=event=>{
      clearTimeout(startup)
      const update=JSON.parse(event.data) as {activity:ChatActivity;sessions_changed:boolean}
      updatesOnline.value=true
      activity.value=update.activity
      if(update.sessions_changed && !initial) sessionsDirty.value=true
      initialize()
    }
    stream.onerror=()=>{
      clearTimeout(startup)
      fallback()
      if(stream.readyState===EventSource.CLOSED) reconnect=setTimeout(connect,15000)
    }
  }
  connect()
  onBeforeUnmount(()=>{clearTimeout(startup);clearTimeout(reconnect);updates?.close()})
  const viewport = window.visualViewport
  const updateViewport = () => {
    // Safari's keyboard shrinks the visual viewport, not the layout viewport.
    if (!viewport || viewport.scale !== 1) return
    document.documentElement.style.setProperty('--chat-viewport-height', `${viewport.height}px`)
    document.documentElement.style.setProperty('--chat-viewport-top', `${viewport.offsetTop}px`)
  }
  updateViewport()
  viewport?.addEventListener('resize', updateViewport)
  viewport?.addEventListener('scroll', updateViewport)
  onBeforeUnmount(() => {
    viewport?.removeEventListener('resize', updateViewport)
    viewport?.removeEventListener('scroll', updateViewport)
    document.documentElement.style.removeProperty('--chat-viewport-height')
    document.documentElement.style.removeProperty('--chat-viewport-top')
  })
})
</script>

<template>
  <DefineRail>
      <nav :aria-label="t('Разделы')" class="flex w-full flex-col items-center gap-2">
        <UButton v-for="item in visibleSections" :key="item.id" :icon="item.icon" :aria-label="sectionLabel(item.id,item.label)" :title="sectionLabel(item.id,item.label)"
          :aria-current="section===item.id?'page':undefined" :color="section===item.id?'primary':'neutral'" :variant="section===item.id?'soft':'ghost'"
          :disabled="webhooks.saving" size="lg" class="relative size-11 justify-center p-0" @click="openSection(item.id)">
          <template #trailing>
            <span v-if="sectionUnread(item.id)" class="pointer-events-none absolute -right-1 -top-1 flex min-h-4 min-w-4 items-center justify-center rounded-full bg-error px-1 text-[10px] font-semibold leading-4 text-white" aria-hidden="true">{{ sectionUnread(item.id)>99?'99+':sectionUnread(item.id) }}</span>
          </template>
        </UButton>
      </nav>
      <div class="mt-auto"><SidebarProfile :active="section==='profile' || section==='settings' || section==='users'" :owner="owner" :disabled="webhooks.saving" @settings="openSection('profile')" @gateway-settings="openSection('settings')" @users="openSection('users')" /></div>
  </DefineRail>
  <div aria-hidden="true" class="chat-screen-edge top-0 lg:hidden" :style="{backgroundColor}" />
  <div aria-hidden="true" class="chat-screen-edge bottom-0 lg:hidden" :style="{backgroundColor}" />
  <UDashboardGroup unit="rem" class="chat-viewport bg-default" :class="{'browser-sidebar':browserSidebar,'chat-reading-room':readingRoom,'reading-workspace':readingWorkspace}" :style="{backgroundColor:desktop?undefined:backgroundColor}"
    @touchstart.passive="startMenuSwipe" @touchmove="moveMenuSwipe" @touchend="endMenuSwipe" @touchcancel="endMenuSwipe">
    <aside class="reading-rail hidden h-full w-14 shrink-0 flex-col items-center border-r border-default bg-muted/40 py-3 lg:flex">
      <ReuseRail />
    </aside>
    <UDashboardSidebar v-model:open="menu" :default-size="18" toggle-side="right" class="chat-sidebar" :class="{'reading-sidebar':readingHistory}"
      :menu="{content:{onCloseAutoFocus:sidebarCloseFocus}}"
      :toggle="{size:'sm',class:'sidebar-action'}" :ui="{root:'min-h-0',header:'h-auto min-h-(--ui-header-height) gap-0.5 py-2 sm:px-4',toggle:'ms-0',body:'gap-3 overflow-hidden py-4 sm:px-4',content:['chat-sidebar chat-viewport w-[calc(100%-48px)] max-w-96 sm:max-w-96 ps-14! bg-default',readingHistory?'chat-reading-room reading-sidebar':readingWorkspace?'workspace-drawer':undefined],overlay:'bg-black/40'}">
      <template #header>
        <aside class="reading-rail absolute top-[max(12px,env(safe-area-inset-top))] bottom-[max(12px,env(safe-area-inset-bottom))] left-0 flex w-14 flex-col items-center border-r border-default bg-muted/40 py-3 lg:hidden"><ReuseRail /></aside>
        <UButton :to="chatUrl" external target="_self" aria-label="kodrik" variant="link" size="xl" class="sidebar-logo min-w-0 flex-1 justify-start px-0"><KodrikLogo class="w-[calc(1.5rem*26/7)] max-w-full" /></UButton>
        <div class="sidebar-header-actions ml-auto flex shrink-0 items-center gap-1" />
      </template>
      <SidebarSearch v-if="section==='chat' || showEvents" v-model="search" :title="sectionTitle" :label="t(showEvents?'Поиск событий':'Поиск диалогов')" :placeholder="t('Поиск по переписке…')" :loading="searching">
          <template #actions>
            <UButton icon="i-lucide-filter" :aria-label="t('Только непрочитанные')" :title="t('Только непрочитанные')" :aria-pressed="unreadOnly" :color="unreadOnly?'primary':'neutral'" :variant="unreadOnly?'soft':'ghost'" size="sm" class="sidebar-action" @click="unreadOnly=!unreadOnly" />
          </template>
          <template #section-actions>
            <UButton icon="i-lucide-check-check" :aria-label="t('Пометить всё прочитанным')" :title="t('Пометить всё прочитанным')" color="neutral" variant="ghost" size="sm" class="sidebar-action shrink-0 max-lg:size-[44px]" :loading="markingRead" :disabled="!(showEvents?activity.unread_events:activity.unread_chats) && !sessions.some(session=>session.unread)" @click="markAllRead" />
          </template>
          <template v-if="showEvents" #title>
            <UTabs :model-value="webhookTab" @update:model-value="value=>chooseWebhookTab(value==='events'?'events':'hooks')" :items="webhookViews" :content="false" color="neutral" size="sm"
              :ui="{list:'p-0.5',trigger:'h-7 flex-1 px-2 py-0',indicator:'inset-y-0.5'}" class="w-full" />
          </template>
          <UButton v-if="!showEvents" :label="t('Новый диалог')" icon="i-lucide-plus" :color="readingRoom?'primary':'neutral'" :variant="readingRoom?'solid':'soft'" size="lg" block class="reading-new" :loading="creating" @click="newDraft()" />
      </SidebarSearch>
      <SidebarSearch v-else-if="section==='wakeups'" v-model="wakeupSearch" :title="sectionTitle" :label="t('Поиск пробуждений')" :placeholder="t('Поиск пробуждений…')" />
      <SidebarSearch v-else-if="section==='webhooks' && webhooks.allowed" v-model="webhookSearch" :title="sectionTitle" :label="t('Поиск вебхуков')" :placeholder="t('Поиск вебхуков…')">
          <template #title>
            <UTabs :model-value="webhookTab" @update:model-value="value=>chooseWebhookTab(value==='events'?'events':'hooks')" :items="webhookViews" :content="false" color="neutral" size="sm"
              :ui="{list:'p-0.5',trigger:'h-7 flex-1 px-2 py-0',indicator:'inset-y-0.5'}" class="w-full" />
          </template>
          <UButton :label="t('Создать вебхук')" icon="i-lucide-plus" color="primary" size="lg" block class="workspace-action justify-start" :disabled="webhooks.saving" @click="chooseWebhook()" />
      </SidebarSearch>
      <template v-if="section==='chat' || showEvents">
      <p v-if="markReadError" role="alert" class="text-sm text-error">{{ markReadError }}</p>
      <nav :aria-label="t(showEvents?'История событий':'История диалогов')" class="reading-history flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain" @scroll.passive="scrollSessions">
        <div v-for="session in visibleSessions" :key="session.root_id ?? session.id" :class="{'sidebar-child':session.nested}" :data-parent-id="session.parent_id ?? undefined" class="sidebar-row relative flex shrink-0 items-center">
        <UButton
          :aria-label="conversationRowLabel(session)" :title="conversationRowLabel(session)" :data-conversation-id="session.id" color="neutral"
          :variant="(selected?.root_id ?? selected?.id) === (session.root_id ?? session.id) ? 'soft' : 'ghost'"
          :aria-current="(selected?.root_id ?? selected?.id) === (session.root_id ?? session.id) ? 'page' : undefined"
          :disabled="creating" class="sidebar-item sidebar-item-with-actions"
          @click="select(unreadOnly && !search.trim() && session.unread_session_id ? {...session,id:session.unread_session_id} : session)">
          <span v-if="session.pinned || !session.busy" class="relative inline-flex shrink-0 text-muted">
            <UIcon :name="session.pinned?'i-lucide-pin':session.subagent?'i-lucide-bot':session.webhook?'i-lucide-webhook':'i-lucide-message-square'" :aria-label="session.pinned?t('Закреплённый диалог'):undefined" class="size-4 shrink-0" />
            <span v-if="session.unread" role="img" :aria-label="t('Непрочитанный ответ')" :title="t('Непрочитанный ответ')" class="absolute -right-0.5 -top-0.5 size-1.5 rounded-full bg-error" />
          </span>
          <span v-if="session.busy" class="relative inline-flex shrink-0 text-muted">
            <UIcon name="i-lucide-loader-circle" class="size-4 shrink-0 motion-safe:animate-spin" :aria-label="t('Выполняется')" />
            <span v-if="session.unread && !session.pinned" role="img" :aria-label="t('Непрочитанный ответ')" :title="t('Непрочитанный ответ')" class="absolute -right-0.5 -top-0.5 size-1.5 rounded-full bg-error" />
          </span>
          <span class="min-w-0 flex-1 text-left">
            <UChatShimmer v-if="session.title_pending" :text="shortConversationTitle(session.title)" data-testid="title-shimmer" :aria-label="t('Создаю название диалога')" class="block truncate motion-reduce:animate-none" />
            <span v-else class="block truncate">{{ shortConversationTitle(conversationTitle(session)) }}</span>
            <span v-if="session.webhook" class="block truncate text-xs font-normal text-muted">{{ session.webhook.name }}</span>
            <span v-if="session.subagent" class="block truncate text-xs font-normal text-muted">{{ t('Сабагент · только просмотр') }}</span>
            <span v-if="session.snippet" class="block truncate text-xs font-normal text-muted">{{ session.snippet }}</span>
            <span v-if="session.updated_at || session.nextWakeup" class="flex min-w-0 items-center gap-2 text-xs font-normal text-muted">
              <time v-if="session.updated_at" :datetime="session.updated_at" class="min-w-0 truncate">{{ dateFormat.format(new Date(session.updated_at)) }}</time>
              <span v-if="session.nextWakeup" class="inline-flex shrink-0 items-center gap-1 whitespace-nowrap">
                <UIcon name="i-lucide-alarm-clock" class="size-3 shrink-0" aria-hidden="true" />
                <time :datetime="session.nextWakeup.due_at">{{ countdown(session.nextWakeup.due_at) }}</time>
              </span>
            </span>
          </span>
        </UButton>
        <UDropdownMenu v-if="!session.subagent" :items="[{label:session.pinned?t('Открепить диалог'):t('Закрепить диалог'),icon:session.pinned?'i-lucide-pin-off':'i-lucide-pin',onSelect:()=>togglePin(session)},{label:t('Переименовать'),icon:'i-lucide-pencil',onSelect:()=>manage(session,'rename')},{label:t('Удалить диалог'),icon:'i-lucide-trash-2',color:'error',disabled:session.busy,onSelect:()=>manage(session,'delete')}]">
          <UButton icon="i-lucide-ellipsis" :aria-label="t('Действия с диалогом «{0}»', conversationTitle(session))" color="neutral" variant="ghost" size="sm" class="sidebar-action sidebar-secondary absolute right-1" />
        </UDropdownMenu>
        </div>
        <p v-if="listError" role="alert" class="text-sm text-error">{{ t(listError) }}</p>
        <UButton v-if="listError || hasMore" :label="listError ? t('Повторить загрузку') : t('Показать ещё')" :loading="listing" color="neutral" variant="link" class="shrink-0 justify-center" @click="listError && retryReset ? refresh() : loadSessions()" />
        <p v-else-if="listing" role="status" class="text-sm text-muted"> {{ t("Загружаю диалоги…") }} </p>
      </nav>
      <p v-if="!listing && !listError && !sessions.length" class="text-sm text-muted">{{ unreadOnly ? t(showEvents?'Нет непрочитанных событий.':'Нет непрочитанных диалогов.') : search.trim() ? t(showEvents?'События не найдены.':'Диалоги не найдены.') : t(showEvents?'Здесь появятся события вебхуков.':'Здесь появятся ваши разговоры.') }}</p>
      </template>
      <PageCatalog v-else-if="section==='pages'" :selected="selectedPage?.slug" :revision="pageCatalogRevision" @open="openPage" @delete="confirmPageDeletion" />
      <nav v-else-if="section==='users' && owner" :aria-label="t('Пользователи')" class="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain">
        <a :href="usersPath()" :aria-current="usersAccount===null?'page':undefined" class="sidebar-item flex items-center hover:bg-elevated" :class="{'bg-elevated':usersAccount===null}" @click="followUser($event,null)">
          <UIcon name="i-lucide-users" class="sidebar-icon" />
          <span class="truncate">{{ t('Все аккаунты') }}</span>
        </a>
        <a v-for="user in users" :key="accountKey(user)" :href="usersPath(accountKey(user))" :aria-current="usersAccount===accountKey(user)?'page':undefined" class="sidebar-item flex items-center hover:bg-elevated" :class="{'bg-elevated':usersAccount===accountKey(user)}" @click="followUser($event,accountKey(user))">
          <UIcon :name="user.owner?'i-lucide-crown':'i-lucide-user-round'" class="sidebar-icon" />
          <span class="min-w-0 flex-1">
            <span class="block truncate">{{ accountLabel(user) }}</span>
            <span v-if="user.blocked" class="block text-xs text-muted">{{ t('Заблокирован') }}</span>
          </span>
        </a>
      </nav>
      <div v-else-if="section==='settings'" class="flex min-h-0 flex-col gap-3 text-sm">
        <h2 class="font-semibold text-highlighted">{{ t('Настройки') }}</h2>
        <nav v-if="owner" :aria-label="t('Раздел настроек')" class="flex min-h-0 flex-col gap-1 overflow-y-auto overscroll-contain">
          <UButton v-for="item in settingsAreas" :key="item.id" :label="t(item.label)" :icon="item.icon" color="neutral" :variant="settingsArea===item.id?'soft':'ghost'"
            :aria-current="settingsArea===item.id?'page':undefined" class="sidebar-item" @click="chooseSettingsArea(item.id)" />
        </nav>
      </div>
      <div v-else-if="section==='profile'" class="space-y-2 text-sm">
        <h2 class="font-semibold text-highlighted">{{ t('Профиль') }}</h2>
        <p class="leading-relaxed text-muted">{{ t('Настройки имени и безопасности аккаунта.') }}</p>
      </div>
      <div v-else-if="section==='wakeups'" class="flex min-h-0 flex-1 flex-col gap-3">
        <p v-if="wakeups.loading && !wakeups.items.length" role="status" class="text-sm text-muted">{{ t('Загружаю пробуждения…') }}</p>
        <p v-else-if="!visibleWakeups.length && !wakeups.error" class="text-sm text-muted">{{ wakeups.items.length ? t('Пробуждения не найдены.') : t('Пока нет пробуждений.') }}</p>
        <nav :aria-label="t('Список пробуждений')" class="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain">
          <UButton v-for="item in visibleWakeups" :key="item.id" :aria-label="item.instruction" :title="item.instruction" color="neutral" :variant="wakeups.selected===item.id?'soft':'ghost'" :aria-current="wakeups.selected===item.id?'page':undefined" class="sidebar-item" @click="chooseWakeup(item.id)">
            <UIcon name="i-lucide-alarm-clock" class="sidebar-icon" />
            <span class="min-w-0 flex-1 text-left">
              <span class="block truncate">{{ item.instruction }}</span>
              <span class="block text-xs font-normal text-muted">{{ wakeupStatus(item.status) }} · {{ wakeups.dateFormat.format(new Date(item.due_at)) }}</span>
            </span>
          </UButton>
        </nav>
      </div>
      <div v-else-if="section==='webhooks' && webhooks.allowed" class="flex min-h-0 flex-1 flex-col gap-3">
        <p v-if="webhooks.loading" role="status" class="text-sm text-muted">{{ t('Загружаю вебхуки…') }}</p>
        <p v-else-if="!visibleWebhooks.length" class="text-sm text-muted">{{ webhooks.hooks.length ? t('Вебхуки не найдены.') : t('Пока нет вебхуков.') }}</p>
        <nav :aria-label="t('Список вебхуков')" class="flex min-h-0 flex-1 flex-col gap-1 overflow-y-auto overscroll-contain">
          <UButton v-for="hook in visibleWebhooks" :key="hook.id" :aria-label="hook.name" :aria-description="hook.enabled?t('Включён'):t('Отключён')" :title="hook.name" color="neutral" :variant="webhooks.selected===hook.id?'soft':'ghost'"
            :aria-current="webhooks.selected===hook.id?'page':undefined" :disabled="webhooks.saving || webhooks.loading" class="sidebar-item" @click="chooseWebhook(hook)">
            <UIcon :name="hook.enabled?'i-lucide-webhook':'i-lucide-pause'" class="sidebar-icon" />
            <span class="min-w-0 flex-1 text-left">
              <span class="block truncate">{{ hook.name }}</span>
              <span class="block text-xs font-normal text-muted">{{ hook.enabled ? t('Включён') : t('Отключён') }}</span>
            </span>
          </UButton>
        </nav>
      </div>
    </UDashboardSidebar>

    <UDashboardPanel id="chat" class="reading-panel bg-default dark:[--ui-bg:#23273a]" :ui="{root:'min-h-0',body:'min-h-0 p-0 sm:p-0 overflow-hidden'}">
      <template #header>
        <UDashboardNavbar as="header" :title="browserSidebar && viewingConversation ? undefined : mainTitle" :class="{'browser-sidebar-navbar':browserSidebar,'reading-navbar':section==='chat' && !browserSidebar}"
          :ui="browserSidebar ? {root:'h-12 min-h-12 flex-nowrap gap-1 px-3',left:'min-w-0 flex-none',right:'min-w-0 flex-1 justify-end gap-1'} : undefined">
          <template #left>
            <div v-if="section==='pages' && selectedPage" class="flex min-w-0 items-center gap-1.5">
              <UButton icon="i-lucide-arrow-left" :aria-label="t('Вернуться в диалог')" :title="t('Вернуться в диалог')" color="neutral" variant="ghost" @click="closePage" />
              <h1 class="min-w-0 truncate font-semibold text-highlighted">{{ selectedPage.title }}</h1>
            </div>
            <div v-else-if="viewingConversation && !browserSidebar" class="conversation-heading min-w-0 items-center gap-1.5" :class="section==='chat' && selected ? 'flex flex-1' : 'hidden sm:flex'">
              <div class="min-w-0 flex-1 sm:flex sm:items-center sm:gap-1.5">
              <h1 class="min-w-0 truncate font-semibold text-highlighted">
                <UChatShimmer v-if="selected?.title_pending" :text="selected.title" data-testid="navbar-title-shimmer" :aria-label="t('Создаю название диалога')" class="truncate motion-reduce:animate-none" />
                <span v-else>{{ selected ? conversationTitle(selected) : t("Кодрик") }}</span>
              </h1>
              <UBadge v-if="selected?.webhook" icon="i-lucide-webhook" color="neutral" variant="subtle" :title="t('Вебхук: {0}', selected.webhook.name)" class="conversation-origin mt-0.5 max-w-full sm:mt-0 sm:max-w-64 sm:shrink-0">
                <span class="truncate">{{ t('Вебхук: {0}', selected.webhook.name) }}</span>
              </UBadge>
              </div>
              <UButton v-if="selected" icon="i-lucide-pencil" :aria-label="t('Переименовать диалог')" color="neutral" variant="ghost" size="sm" class="conversation-rename shrink-0" @click="manage(selected,'rename')" />
            </div>
            <h1 v-else-if="!viewingConversation || !browserSidebar" class="min-w-0 truncate font-semibold text-highlighted">{{ mainTitle }}</h1>
          </template>
          <template #toggle><UDashboardSidebarToggle :aria-label="menuLabel" :disabled="webhooks.saving" :size="browserSidebar ? 'sm' : 'xl'" /></template>
          <template #right>
            <template v-if="section==='pages' && selectedPage">
              <UButton icon="i-lucide-refresh-cw" :aria-label="t('Обновить страницу')" :title="t('Обновить страницу')" color="neutral" variant="ghost" @click="pageRevision++" />
              <UButton :to="selectedPage.url" external target="_blank" rel="noopener noreferrer" icon="i-lucide-external-link" :aria-label="t('Открыть в новой вкладке')" :title="t('Открыть в новой вкладке')" color="neutral" variant="ghost" />
            </template>
            <template v-else-if="viewingConversation && selected">
              <ChatTokenUsage :key="selected.id" :session-id="selected.id" :usage="conversationView?.tokenUsage" :cost="conversationView?.sessionCost" :run-cost="conversationView?.runCost" :context="conversationView?.contextTokens" :limit="conversationView?.contextLimit" :threshold="conversationView?.contextCompactionThreshold" />
              <UPopover v-if="conversationView?.environment" :content="{align:'end'}">
                <UButton :icon="conversationView.environment.state==='connected' ? 'i-lucide-monitor-dot' : 'i-lucide-monitor-off'"
                  :color="conversationView.environment.state==='connected' ? 'success' : 'neutral'" variant="ghost" size="sm"
                  :aria-label="t('Среда выполнения')"
                  :title="`${conversationView.environment.state==='connected' ? t('Подключено') : conversationView.environment.state==='disconnected' ? t('Отключено') : conversationView.environment.state} · ${conversationView.environment.label}`" />
                <template #content>
                  <EnvironmentStatus :status="conversationView.environment" class="w-80 max-w-[calc(100vw-1rem)] p-4 [overflow-wrap:anywhere]" />
                </template>
              </UPopover>
              <CommandAuditMenu compact-mobile :mode="conversationView?.commandAuditMode ?? 'review'" :disabled="!conversationView || conversationView.commandAuditDisabled"
                :loading="conversationView?.savingCommandAudit" @select="mode=>conversationView?.setCommandAudit(mode)" />
              <UButton v-if="browserSidebar" icon="i-lucide-settings" :aria-label="t('Настройки расширения')" color="neutral" variant="ghost" @click="conversationView?.openBrowserSettings()" />
            </template>
            <UButton v-else-if="browserSidebar && viewingConversation" icon="i-lucide-settings" :aria-label="t('Настройки расширения')" color="neutral" variant="ghost" @click="conversationView?.openBrowserSettings()" />
          </template>
        </UDashboardNavbar>
      </template>
      <template #body>
        <p v-if="restoring" role="status" class="p-4 text-sm text-muted">{{ t('Открываю ссылку…') }}</p>
        <div v-if="selectionFailure" class="m-4 space-y-1">
          <p role="alert" class="text-sm text-error break-words">{{ selectionFailure.message }}</p>
          <UButton :label="t('Повторить')" color="neutral" variant="link" size="sm" @click="selectionFailure.retry()" />
          <UButton :label="t('Войти')" :to="login()" external color="neutral" variant="link" size="sm" />
        </div>
        <div v-if="error" class="m-4 space-y-1">
          <p role="alert" class="text-sm text-error break-words">{{ t(error) }}</p>
          <div class="flex flex-wrap gap-2">
            <UButton :label="t('Повторить')" color="neutral" variant="link" size="sm" @click="restoreLocation" />
            <UButton :label="t('Войти')" :to="login()" external color="neutral" variant="link" size="sm" />
          </div>
        </div>
        <section v-if="section==='pages'" :aria-label="t('Просмотр страницы')" class="flex min-h-0 flex-1 flex-col overflow-y-auto">
          <template v-if="selectedPage">
            <DocumentPage v-if="selectedPage.document" :key="`${selectedPage.slug}:${pageRevision}`" :url="pageDocumentUrl" :chat-url="chatUrl" :login-url="login()" embedded />
            <iframe v-else :key="`${selectedPage.slug}:${pageRevision}`" :src="selectedPage.url" :title="selectedPage.title" class="min-h-0 w-full flex-1 border-0 bg-default" @load="bindPageMenuSwipe" />
          </template>
          <div v-else-if="!restoring" class="workspace-empty">
            <UIcon name="i-lucide-panels-top-left" class="workspace-empty-icon" />
            <h2 class="workspace-title">{{ t('Страницы') }}</h2>
            <p>{{ t('Выберите страницу в боковом меню.') }}</p>
          </div>
        </section>
        <div v-if="section==='wakeups' && !restoring" class="min-h-0 flex-1 overflow-y-auto">
          <WakeupsManager :manager="wakeups" />
        </div>
        <div v-show="section==='webhooks' && !showEvents && !restoring" class="min-h-0 flex-1 overflow-y-auto">
          <LazyWebhooksManager v-if="webhooks.allowed && !locationError" :manager="webhooks" @open="openWebhookConversation" />
        </div>
        <div v-if="showEvents && !selected?.webhook && !restoring" class="flex min-h-0 flex-1 flex-col items-center justify-center gap-3 p-6 text-center">
          <UIcon name="i-lucide-history" class="size-8 text-dimmed" />
          <h2 class="font-semibold text-highlighted">{{ t('Выберите событие') }}</h2>
          <p class="max-w-sm text-sm text-muted">{{ t('Откройте событие из списка слева, чтобы посмотреть запрос и ответ агента.') }}</p>
        </div>
        <div v-if="section==='settings' && !restoring" class="min-h-0 flex-1 overflow-y-auto overscroll-contain">
          <LazySettingsPage v-model:area="settingsArea" :owner="owner" @dirty="settingsDirty=$event" />
        </div>
        <div v-if="section==='profile' && !restoring" class="min-h-0 flex-1 overflow-y-auto overscroll-contain">
          <LazyProfilePage />
        </div>
        <div v-if="section==='users' && !restoring" class="min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain">
          <LazyUsersPage v-if="owner" :account="usersAccount" @open="openUsers" @catalog="users=$event" />
          <p v-else-if="checkingOwner" role="status" class="p-4 text-sm text-muted">{{ t('Загрузка статистики…') }}</p>
          <p v-else role="alert" class="p-4 text-sm text-error">{{ t('Пользователи доступны только владельцу.') }}</p>
        </div>
        <ChatConversation v-if="selected || !initializing" v-show="conversationVisible" ref="conversationView" :key="conversationKey" :browser-sidebar="browserSidebar" :conversation="selected ?? homeConversation" :completed-wakeups="completedWakeups" :draft-state="draftFor(selected?.id ?? 'new')" :start="selected ? undefined : () => create(true)" :active="conversationVisible" :blocked="creating" :initial-snapshot="conversationSeed" :navigation-revision="navigationRevision" :initial-search="conversationSearch" :search-open="conversationSearchOpen" @close-search="conversationSearchOpen=false;conversationSearch=''" @read="refreshAfterConversationChange" @saved="refreshAfterConversationChange" @navigate="openVersion" @removed="removed" @new="newDraft" />
      </template>
    </UDashboardPanel>
  </UDashboardGroup>
  <UModal :open="pageToDelete!==null" :title="t('Удалить страницу?')" :dismissible="!deletingPage" :close="deletingPage?false:undefined" @update:open="open=>{if(!open) pageToDelete=null}">
    <template #body>
      <p class="text-sm text-muted">{{ t('Удалить страницу «{0}»? Она исчезнет из каталога, а её ссылка перестанет работать. Черновики и исходные данные сохранятся.', pageToDelete?.title ?? '') }}</p>
      <p v-if="pageDeleteError" role="alert" class="mt-3 text-sm text-error">{{ t(pageDeleteError) }}</p>
    </template>
    <template #footer>
      <UButton :label="t('Отмена')" color="neutral" variant="ghost" :disabled="deletingPage" @click="pageToDelete=null" />
      <UButton :label="t('Подтвердить удаление')" color="error" :loading="deletingPage" @click="deletePage" />
    </template>
  </UModal>
  <UModal :open="management!==null" :title="management==='rename'?t('Переименовать диалог'):t('Удалить диалог?')" :dismissible="!saving" @update:open="open=>{if(!open) management=null}">
    <template #body>
      <form v-if="management==='rename'" id="rename-conversation" @submit.prevent="saveManagement">
        <UFormField :label="t('Название диалога')"><UInput v-model="title" :aria-label="t('Название диалога')" :maxlength="200" :disabled="saving" autofocus class="w-full" /></UFormField>
      </form>
      <p v-else class="text-sm text-muted">{{ t('Удалить «{0}» и все версии переписки вместе с вложениями? Это действие нельзя отменить.', managing ? conversationTitle(managing) : '') }}</p>
      <p v-if="error" role="alert" class="mt-3 text-sm text-error">{{ t(error) }}</p>
    </template>
    <template #footer>
      <UButton :label="t('Отмена')" color="neutral" variant="ghost" :disabled="saving" @click="management=null" />
      <UButton v-if="management==='rename'" :label="t('Сохранить название')" type="submit" form="rename-conversation" :disabled="!title.trim()" :loading="saving" />
      <UButton v-else :label="t('Удалить навсегда')" color="error" :loading="saving" @click="saveManagement" />
    </template>
  </UModal>
</template>

<style scoped>
.browser-sidebar { --ui-header-height: 3rem; }
.browser-sidebar-navbar .conversation-heading h1 { font-size: 0.875rem; line-height: 1.5rem; }
.browser-sidebar-navbar .conversation-heading > div { min-width: 0; }

@media (hover: hover) and (pointer: fine) {
  .conversation-rename { opacity: 0; }
  .conversation-heading:hover .conversation-rename,
  .conversation-heading:focus-within .conversation-rename { opacity: 1; }
}
</style>
