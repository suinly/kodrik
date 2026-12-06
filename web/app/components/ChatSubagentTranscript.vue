<script setup lang="ts">
import {checkedFetch,endpoint,messageOf,watchSnapshots,type Snapshot,type Subagent} from '../utils/api'
import {supersededDocuments} from '../utils/chat-presentation'
import {t} from '../utils/i18n'

const props=defineProps<{agent:Subagent}>()
const emit=defineEmits<{close:[]}>()
const snapshot=shallowRef<Snapshot>()
const problem=ref('')
const aside=useTemplateRef('aside')
const superseded=computed(()=>supersededDocuments(snapshot.value?.messages ?? []))
let observation: AbortController | undefined
defineExpose({focusClose:()=>aside.value?.querySelector('button')?.focus()})

async function observe() {
  observation?.abort()
  const {signal}=observation=new AbortController()
  const id=encodeURIComponent(props.agent.id)
  problem.value=''
  try {
    const response=await checkedFetch(endpoint(`sessions/${id}/run`),{signal})
    const view:Snapshot=await response.json()
    if(signal.aborted) return
    snapshot.value=view
    if(props.agent.status!=='running') return
    await watchSnapshots(id,signal,view=>{
      if(!signal.aborted && view.type==='snapshot' && view.session_id===props.agent.id) snapshot.value=view
    })
  } catch(error) {
    if(!signal.aborted) problem.value=messageOf(error)
  }
}
// Re-read the canonical result when the parent reports a terminal state.
watch(()=>props.agent.status,()=>{void observe()},{immediate:true})
onBeforeUnmount(()=>observation?.abort())
</script>

<template>
  <aside id="chat-subagent-transcript" ref="aside" :aria-label="t('Диалог с сабагентом')"
    class="flex w-[clamp(18rem,30vw,30rem)] shrink-0 flex-col border-s border-default bg-default"
    @keydown.esc.stop="emit('close')">
    <header class="flex shrink-0 items-start gap-2 border-b border-default px-4 py-3">
      <div class="min-w-0 flex-1">
        <h2 class="text-sm font-semibold text-highlighted">{{ t('Диалог с сабагентом') }}</h2>
        <p class="mt-0.5 truncate text-xs text-muted" :title="agent.task">{{ agent.task.split('\n')[0] || t('Дочерняя задача') }}</p>
      </div>
      <UButton icon="i-lucide-x" :aria-label="t('Закрыть диалог с сабагентом')" color="neutral" variant="ghost" size="sm" @click="emit('close')" />
    </header>
    <div class="min-h-0 flex-1 space-y-4 overflow-y-auto overscroll-contain px-4 py-4 [overflow-wrap:anywhere]">
      <UCollapsible>
        <UButton :label="t('Подробности задачи «{0}»',agent.task.split('\n')[0] || t('Дочерняя задача'))" trailing-icon="i-lucide-chevron-down"
          color="neutral" variant="ghost" size="sm" class="max-w-full text-start" :ui="{label:'truncate'}" />
        <template #content><ChatSubagentDetails :agent="agent" class="mt-2" /></template>
      </UCollapsible>
      <div v-if="problem" class="space-y-1">
        <p role="alert" class="text-sm text-error">{{ problem }}</p>
        <UButton :label="t('Обновить историю')" color="neutral" variant="link" size="sm" @click="observe" />
      </div>
      <p v-else-if="!snapshot" role="status" class="text-sm text-muted">{{ t('Загружаю историю…') }}</p>
      <template v-if="snapshot">
        <p v-if="!snapshot.messages.length && !snapshot.live.current?.text" class="text-sm text-muted">{{ t('Сообщений пока нет.') }}</p>
        <ChatItem v-for="message in snapshot.messages" :key="message.id" :message="message" :environment="snapshot.environment" :superseded="superseded" />
        <ChatItem v-if="snapshot.live.current?.text" :message="{id:`${agent.id}:partial`,role:'assistant',parts:[{type:'text',text:snapshot.live.current.text}]}" />
      </template>
    </div>
  </aside>
</template>
