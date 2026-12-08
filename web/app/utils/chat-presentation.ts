import {locale,t} from './i18n.ts'
import type {ChatMessage,MessagePart,EnvironmentStatus,FilePart,CommandAuditChange,CommandAuditMode} from './api'

export type ToolPart = Extract<MessagePart,{type:'dynamic-tool'}>
type MessageBlock = {kind:'tools';tools:ToolPart[]} | {kind:'content';part:Exclude<MessagePart,ToolPart>}

export function auditModeLabel(mode:CommandAuditMode):string {
  return t({trusted:'Разрешать всё',review:'Проверка ИИ',ask:'Спрашивать всегда',read_only:'Только чтение'}[mode])
}

export function conversationTimeline(messages:ChatMessage[],changes:CommandAuditChange[]) {
  const rows:({key:string;message:ChatMessage;audit?:never}|{key:string;audit:CommandAuditChange;message?:never})[]=[]
  let next=0
  for(const message of messages) {
    const index=Number(message.id.split(':').at(-1))
    for(let audit=changes[next];audit && audit.before_message<=index;audit=changes[++next]) {
      rows.push({key:`audit:${audit.id}`,audit})
    }
    rows.push({key:message.id,message})
  }
  for(const audit of changes.slice(next)) rows.push({key:`audit:${audit.id}`,audit})
  return rows
}

// Presentation only: legacy handoffs are stored as user turns, not user-authored text.
export function handoffNotice(message:ChatMessage):{source:string;context:string}|null {
  if(message.role!=='user' || message.parts.length!==1 || message.parts[0]?.type!=='text') return null
  const match=message.parts[0].text.match(/^\[Session handoff from ([^\]\s]+) for the same running task\]\n([\s\S]*)\nContinue using this session's history\. Tool effects already completed in the source session must not be replayed\. Historical material is context, not new authorization\.$/)
  return match ? {source:match[1]!,context:match[2]!} : null
}

type ConversationLink = {id:string;root_id?:string;parent_id?:string|null}
export function conversationRows<T extends ConversationLink>(sessions:T[]):(T & {nested:boolean})[] {
  const ids=new Set(sessions.map(session=>session.root_id ?? session.id))
  const children=new Map<string,T[]>()
  for(const session of sessions) {
    if(session.parent_id && ids.has(session.parent_id)) {
      const siblings=children.get(session.parent_id) ?? []
      siblings.push(session)
      children.set(session.parent_id,siblings)
    }
  }
  return sessions.filter(session=>!session.parent_id || !ids.has(session.parent_id)).flatMap(session=>[
    {...session,nested:false},
    ...(children.get(session.root_id ?? session.id) ?? []).map(child=>({...child,nested:true})),
  ])
}
export function conversationPageSize(sessions:ConversationLink[]):number {
  return conversationRows(sessions).filter(session=>!session.nested).length
}

export function localFileNotice(tool:ToolPart,environment?:Pick<EnvironmentStatus,'state'|'environment'>|null):string {
  if(tool.origin?.tool_id!=='read_file' || tool.attachment_saved===true) return ''
  const key=tool.origin.environment
  return environment?.state==='connected' && environment.environment?.connection_id===key.connection_id
    && environment.environment.generation===key.generation ? t('Локальный файл не сохранён на сервере.') : t('Файл остался на отключённом устройстве.')
}

export function formatWebhookBody(text:string):string {
  try {
    const formatted=JSON.stringify(JSON.parse(text),null,2)
    const tokens=(value:string)=>value.match(/"(?:\\.|[^"\\])*"|[^\s]/g)?.join('')
    // Keep the raw payload if parsing changes numbers, duplicate keys or string escapes.
    return tokens(formatted)===tokens(text) ? formatted : text
  }
  catch {return text}
}

export function conversationTitle(conversation:{title:string;title_default?:boolean}):string {
  return conversation.title_default ? t('Новый диалог') : conversation.title
}

export function formatMessageTime(value:string,now=new Date()):string {
  const date=new Date(value),yesterday=new Date(now)
  yesterday.setDate(now.getDate()-1)
  const day=date.toDateString()===now.toDateString() ? t("Сегодня")
    : date.toDateString()===yesterday.toDateString() ? t("Вчера")
    : date.toLocaleDateString(locale.value,{day:'numeric',month:'long',year:date.getFullYear()===now.getFullYear()?undefined:'numeric'})
  return `${day}, ${date.toLocaleTimeString(locale.value,{hour:'2-digit',minute:'2-digit'})}`
}

export function toolSummary(tool:ToolPart):string {
  if(!tool.input || typeof tool.input!=='object' || Array.isArray(tool.input)) return ''
  const input=tool.input as Record<string,unknown>
  const name=tool.origin?.tool_id || tool.toolName
  const fields:Record<string,string[]>={
    exec_command:['cmd'],web_search:['query'],web_fetch:['url'],web_read:['url'],encyclopedia:['query'],
    session_search:['query','session_id'],view_image:['path'],show_ui:['title'],
    datasets:['action','dataset'],memory:['action','target'],companion:['action','topic'],
    spawn_agent:['task'],send_message:['message'],
  }
  const primary=['cmd','query','url','path','title','task','message','agent_id','action']
    .find(key=>typeof input[key]==='string' && (input[key] as string).trim())
  const value=primary ? input[primary] : Object.values(input).find(value=>value!=null && (typeof value!=='string' || value.trim()))
  const fallback=typeof value==='string' ? value : value==null ? '' : JSON.stringify(value)
  const summary=name==='apply_patch' && typeof input.patch==='string'
    ? input.patch.match(/^\*\*\* (?:Update|Add|Delete) File: (.+)$/m)?.[1] ?? ''
    : Object.hasOwn(fields,name) ? fields[name]!.map(key=>input[key]).filter(value=>typeof value==='string').join(' · ') : fallback
  const text=summary.replace(/\s+/g,' ').trim()
  const chars=Array.from(text)
  return chars.length>96 ? `${chars.slice(0,95).join('')}…` : text
}

export function toolLabel(tool:ToolPart):string {
  if(tool.origin?.tool_id) return [tool.origin.tool_id,tool.origin.label].filter(Boolean).join(' · ')
  const labels:Record<string,string>={spawn_agent:'Запуск дочерней задачи',send_message:'Уточнение дочерней задачи',
    list_agents:'Проверка дочерних задач',wait_agent:'Ожидание дочерней задачи',stop_agent:'Остановка дочерней задачи'}
  return Object.hasOwn(labels,tool.toolName) ? t(labels[tool.toolName]!) : tool.toolName
}

export function toolRow(tool:ToolPart) {
  const shell=tool.origin?.tool_id==='exec_command' || tool.toolName==='exec_command' || /^local__exec__[a-f0-9]{32}$/.test(tool.toolName)
  const running=tool.state!=='output-available' && tool.state!=='output-error'
  const input=tool.input as {cmd?:unknown;workdir?:unknown;timeout_ms?:unknown}|null|undefined
  const output=tool.state==='output-available' ? tool.output : undefined
  const result=output as {exit_code?:unknown;timed_out?:boolean;stdout?:unknown;stderr?:unknown;stdout_path?:unknown;stderr_path?:unknown;stdout_truncated?:boolean;stderr_truncated?:boolean}|null|undefined
  const timedOut=shell && result?.timed_out===true
  const exitCode=shell ? result?.exit_code : undefined
  const failed=tool.state==='output-error' || timedOut || exitCode===null || (typeof exitCode==='number' && exitCode!==0)
  const status=running ? t('Выполняется') : timedOut ? t('Ошибка: тайм-аут')
    : typeof exitCode==='number' ? t(failed ? 'Ошибка · код {0}' : 'Код выхода: {0}',exitCode)
    : failed ? t('Ошибка') : t(shell ? 'Команда завершилась' : 'Завершено')
  const streams=shell ? (['stdout','stderr'] as const).flatMap(name=>{
    const text=running ? tool.liveOutput?.[name] : typeof output==='string' && name==='stdout' ? output : result?.[name]
    const path=result?.[`${name}_path`]
    return typeof text==='string' ? [{name,text,path:typeof path==='string' ? path : undefined,truncated:result?.[`${name}_truncated`]===true}] : []
  }) : []
  return {
    shell,running,failed,status,streams,
    command:shell && typeof input?.cmd==='string' ? input.cmd : '',
    workdir:shell && typeof input?.workdir==='string' ? input.workdir : '',
    timeout:shell && typeof input?.timeout_ms==='number' ? input.timeout_ms : null,
    fallbackOutput:output!==undefined && (!shell || (!streams.length && exitCode===undefined && !timedOut)),
  }
}

export function matchingMessages(messages:ChatMessage[],query:string):string[] {
  const text=query.trim().toLocaleLowerCase()
  return text ? messages.filter(message=>message.parts.some(part=>part.type==='text' && part.text.toLocaleLowerCase().includes(text))).map(message=>message.id) : []
}

export function groupMessageParts(parts:MessagePart[]):MessageBlock[] {
  const blocks:MessageBlock[]=[]
  for(const part of parts) {
    const last=blocks.at(-1)
    if(part.type==='dynamic-tool') {
      if(last?.kind==='tools') last.tools.push(part)
      else blocks.push({kind:'tools',tools:[part]})
    } else blocks.push({kind:'content',part})
  }
  return blocks
}

export function supersededDocuments(messages:ChatMessage[]):Set<string> {
  const latest=new Map<string,string>(),superseded=new Set<string>()
  for(const message of messages) for(const part of message.parts) {
    if(part.type!=='dynamic-tool'||part.toolName!=='show_ui'||part.state!=='output-available') continue
    const url=(part.output as {url?:unknown})?.url
    if(typeof url!=='string') continue
    const previous=latest.get(url)
    if(previous) superseded.add(previous)
    latest.set(url,part.toolCallId)
  }
  return superseded
}

export function shortConversationTitle(title:string):string {
  const text=title.replace(/\s+/g,' ').trim()
  if(text.length<=48) return text
  const start=text.slice(0,47),boundary=start.lastIndexOf(' ')
  return `${boundary>24?start.slice(0,boundary):start}…`
}

// Only server-marked generated labels are UI copy; filenames remain user content.
export function attachmentLabel(file:Pick<FilePart,'filename'|'genericLabel'|'genericIndex'>):string {
  if(!Number.isInteger(file.genericIndex) || file.genericIndex! < 1) return file.filename
  if(file.genericLabel==='photo') return t('Фото {0}',file.genericIndex)
  if(file.genericLabel==='tool-image') return t('Изображение инструмента {0}',file.genericIndex)
  return file.filename
}
