<script setup lang="ts">
import {locale,t} from '../utils/i18n'
import {type ChatMessage, type EnvironmentStatus} from '../utils/api'
import {groupMessageParts,formatMessageTime,handoffNotice,type ToolPart} from '../utils/chat-presentation'
import {useDocumentVisibility, useIntervalFn} from '@vueuse/core'
import {wakeupCountdown,type Wakeup} from '../utils/wakeups'
const props=defineProps<{ message: ChatMessage; environment?:EnvironmentStatus|null; actions?:boolean;superseded?:Set<string>;status?:string;editable?:boolean;saving?:boolean;searchSelected?:boolean;wakeupsById?:ReadonlyMap<string,Wakeup> }>()
const emit=defineEmits<{prompt:[text:string];edit:[text:string];version:[id:string]}>()
const blocks=computed(()=>{
  const {id,role,parts}=props.message
  const separator=id.lastIndexOf(':')
  const session=role==='assistant' && separator>0 ? id.slice(0,separator) : null
  return groupMessageParts(parts).map(block=>block.kind==='content' ? block : {
    ...block,wakeups:session ? block.tools.flatMap(tool=>scheduledWakeup(tool,session) ?? []) : [],
  })
})
const wakeupDateFormat=computed(()=>new Intl.DateTimeFormat(locale.value,{dateStyle:'short',timeStyle:'short'}))
const countdownFormat=computed(()=>new Intl.RelativeTimeFormat(locale.value,{style:'short'}))
const countdownNow=ref(0)
const visible=useDocumentVisibility()
const {pause,resume}=useIntervalFn(()=>{countdownNow.value=Date.now()},1000,{immediate:false,immediateCallback:true})
watch(()=>visible.value==='visible' && blocks.value.some(block=>block.kind==='tools' && block.wakeups.some(wakeup=>wakeup.pending)),active=>{
  if(active) resume()
  else pause()
},{immediate:true})
const handoff=computed(()=>handoffNotice(props.message))
const editing=ref(false)
const text=ref('')
const hasActions=computed(()=>props.message.role==='user' && !editing.value && (props.editable || (props.message.versions?.length ?? 0)>1))
const searchRing=computed(()=>props.searchSelected?'rounded-lg ring-2 ring-primary ring-offset-4 ring-offset-default':undefined)
function isRecord(value:unknown):value is Record<string,unknown> {
  return value!==null && typeof value==='object' && !Array.isArray(value)
}
function scheduledWakeup(tool:ToolPart,session:string) {
  if(tool.toolName!=='wakeups' || tool.state!=='output-available' || !isRecord(tool.input) || tool.input.action!=='create'
    || !isRecord(tool.output) || !isRecord(tool.output.wakeup)) return null
  // History may be inherited by a fork; only show the event in its source session.
  const {id,text,due_at,source_session}=tool.output.wakeup
  if(source_session!==session || typeof id!=='string' || !id.trim() || typeof text!=='string' || !text.trim()
    || typeof due_at!=='string' || !Number.isFinite(Date.parse(due_at))) return null
  const record=props.wakeupsById?.get(id)
  let time=due_at, pending=false
  if(record?.source_session===session) {
    if(record.status==='cancelled') return {callId:tool.toolCallId,text,label:'Пробуждение отменено',icon:'i-lucide-circle-x'}
    if(record.completed_at || ['ready','sending','completed','sent'].includes(record.status)) {
      return {callId:tool.toolCallId,text,label:'Пробуждение выполнено',icon:'i-lucide-circle-check',time:record.completed_at,missingTime:'Время выполнения не записано'}
    }
    pending=record.status==='pending'
    if(Number.isFinite(Date.parse(record.due_at))) time=record.due_at
    if(pending && record.retry_at && Date.parse(record.retry_at)>Date.parse(time)) time=record.retry_at
  }
  return {callId:tool.toolCallId,text,label:'Пробуждение запланировано',icon:'i-lucide-alarm-clock',time,pending}
}
function beginEdit() {
  text.value=props.message.parts.filter(part=>part.type==='text').map(part=>part.text).join('\n')
  try {
    const pending=JSON.parse(sessionStorage.getItem(`kodrik.edit.${props.message.id}`)||'null')
    if(typeof pending?.text==='string') text.value=pending.text
  } catch {}
  editing.value=true
}
</script>

<template>
  <div v-if="handoff" :id="message.id" :data-message-id="message.id" class="message min-w-0 text-sm text-muted" :class="searchRing">
    <details class="rounded-lg border border-default bg-elevated/50 px-4 py-3">
      <summary class="cursor-pointer select-none">
        <UIcon name="i-lucide-arrow-right-left" class="mx-2 align-middle" />
        <span>{{ t('Перенос контекста') }}</span>
        <span class="ml-2 text-xs">{{ t('Служебная заметка Kodrik') }}</span>
      </summary>
      <div class="mt-3 space-y-3">
        <p class="text-xs break-all">{{ t('Исходный диалог') }}: {{ handoff.source }}</p>
        <p class="whitespace-pre-wrap break-words">{{ handoff.context }}</p>
        <time v-if="message.created_at" :datetime="message.created_at" class="text-xs">{{ formatMessageTime(message.created_at) }}</time>
      </div>
    </details>
  </div>
  <UChatMessage v-else :id="message.id" :data-message-id="message.id" :role="message.role" :parts="[]"
    :side="message.role === 'user' ? 'right' : 'left'"
    :variant="message.role === 'user' ? 'soft' : 'naked'"
    :ui="{actions:'gap-1 group-focus-within/message:opacity-100',container:hasActions?'[@media(pointer:coarse)]:pb-12':undefined,
      root:message.role==='user'?undefined:searchRing,content:message.role==='user'?['reading-user-message',searchRing]:undefined}"
    class="message min-w-0" :class="{'search-match':searchSelected}">
    <template #content>
      <div class="min-w-0 space-y-3">
        <template v-for="(block,index) in blocks" :key="block.kind==='tools' ? block.tools[0]?.toolCallId : index">
          <template v-if="block.kind==='content'">
            <ChatMessageText v-if="block.part.type==='text' && block.part.text && !editing" :text="block.part.text" :code="block.part.format==='code'" />
            <ChatAttachment v-else-if="block.part.type==='file'" :file="block.part" />
          </template>
          <template v-else>
            <ChatToolSteps :tools="block.tools" :environment="environment" />
            <div v-for="wakeup in block.wakeups" :key="wakeup.callId" class="flex min-w-0 items-start gap-2 rounded-lg border border-default px-3 py-2 text-sm">
              <UIcon :name="wakeup.icon" class="mt-0.5 shrink-0 text-muted" aria-hidden="true" />
              <div class="min-w-0">
                <p class="text-xs text-muted">
                  {{ t(wakeup.label) }}
                  <template v-if="wakeup.time"> · <time :datetime="wakeup.time">{{ wakeupDateFormat.format(new Date(wakeup.time)) }}</time></template>
                  <span v-else-if="wakeup.missingTime"> · {{ t(wakeup.missingTime) }}</span>
                  <template v-if="wakeup.pending && wakeup.time && countdownNow"> · {{ wakeupCountdown(wakeup.time,countdownNow,countdownFormat) }}</template>
                </p>
                <p class="whitespace-pre-wrap [overflow-wrap:anywhere]">{{ wakeup.text }}</p>
              </div>
            </div>
            <template v-for="tool in block.tools" :key="tool.toolCallId">
              <template v-if="tool.toolName==='show_ui' && tool.state==='output-available'">
                <UCollapsible v-if="superseded?.has(tool.toolCallId)" class="space-y-3">
                  <UButton :label="t('Предыдущая версия документа')" icon="i-lucide-history" variant="ghost" color="neutral" trailing-icon="i-lucide-chevron-down" />
                  <template #content>
                    <p class="text-sm text-muted"> {{ t("Ниже в переписке есть более новая версия этого документа.") }} </p>
                    <ChatDocument :output="tool.output" :actions="actions" :session-id="message.id.slice(0,message.id.lastIndexOf(':'))" :call-id="tool.toolCallId" @prompt="emit('prompt',$event)" />
                  </template>
                </UCollapsible>
                <ChatDocument v-else :output="tool.output" :actions="actions" :session-id="message.id.slice(0,message.id.lastIndexOf(':'))" :call-id="tool.toolCallId" @prompt="emit('prompt',$event)" />
              </template>
            </template>
          </template>
        </template>
        <details v-if="message.role==='user' && !editing && message.associative_recall?.length" :key="message.id" class="min-w-0 text-sm text-muted">
          <summary class="cursor-pointer">{{ t('Ассоциативные воспоминания ({0})', message.associative_recall.length) }}</summary>
          <ul class="mt-2 space-y-2">
            <li v-for="(clip,index) in message.associative_recall" :key="index" class="whitespace-pre-wrap [overflow-wrap:anywhere]">{{ clip }}</li>
          </ul>
        </details>
        <p v-if="status" class="text-xs text-muted">{{ status }}</p>
        <div v-if="editing" class="space-y-3 min-w-64">
          <UTextarea v-model="text" :aria-label="t('Редактирование сообщения')" autoresize :rows="3" :maxrows="12" :disabled="saving" class="w-full" autofocus />
          <p class="text-xs text-muted"> {{ t("Новый ответ появится в отдельной версии. Исходная переписка сохранится.") }} </p>
          <div class="flex justify-end gap-2">
            <UButton :label="t('Отмена')" color="neutral" variant="ghost" :disabled="saving" @click="editing=false" />
            <UButton :label="t('Сохранить и отправить')" :loading="saving" :disabled="!editable || (!text.trim() && !message.parts.some(part=>part.type==='file'))" @click="emit('edit',text)" />
          </div>
        </div>
      </div>
    </template>
    <template v-if="message.created_at || hasActions" #actions>
      <template v-if="hasActions && message.versions && message.versions.length>1">
        <UButton icon="i-lucide-chevron-left" :aria-label="t('Предыдущая версия сообщения')" color="neutral" variant="link" size="sm" :disabled="saving || (message.version ?? 0)===0" @click="emit('version',message.versions[(message.version ?? 0)-1]!)" />
        <span class="text-xs text-muted tabular-nums" :aria-label="t('Версия сообщения')">{{ (message.version ?? 0)+1 }} / {{ message.versions.length }}</span>
        <UButton icon="i-lucide-chevron-right" :aria-label="t('Следующая версия сообщения')" color="neutral" variant="link" size="sm" :disabled="saving || (message.version ?? 0)>=message.versions.length-1" @click="emit('version',message.versions[(message.version ?? 0)+1]!)" />
      </template>
      <time v-if="message.created_at" :datetime="message.created_at" class="text-xs text-muted tabular-nums whitespace-nowrap invisible group-hover/message:visible">{{ formatMessageTime(message.created_at) }}</time>
      <UButton v-if="hasActions && editable" icon="i-lucide-pencil" :aria-label="t('Редактировать сообщение')" color="neutral" variant="link" size="sm" @click="beginEdit" />
    </template>
  </UChatMessage>
</template>
