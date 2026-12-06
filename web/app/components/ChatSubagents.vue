<script setup lang="ts">
import type {Subagent} from '../utils/api'
import {t} from '../utils/i18n'

const props=defineProps<{agents:Subagent[];stopping:Set<string>;problems:Record<string,string>;disabled:boolean;sidePanel?:boolean;selected?:string}>()
const emit=defineEmits<{stop:[id:string];refresh:[];inspect:[id:string,trigger:HTMLElement]}>()
const open=ref(props.agents.some(agent=>agent.status==='running') ? 'subagents' : undefined)
const running=computed(()=>props.agents.filter(agent=>agent.status==='running').length)
const attention=computed(()=>props.agents.filter(agent=>agent.status==='failed' || agent.status==='interrupted').length)
const completed=computed(()=>props.agents.filter(agent=>agent.status==='completed').length)
const stopped=computed(()=>props.agents.filter(agent=>agent.status==='stopped').length)
const announcement=computed(()=>t('Дочерние задачи: в работе {0}, готово {1}, остановлено {2}, требуют внимания {3}.',running.value,
  completed.value,stopped.value,attention.value))
const states={
  running:{label:'В работе',icon:'i-lucide-loader-circle',color:'text-primary'},
  completed:{label:'Готово',icon:'i-lucide-circle-check',color:'text-success'},
  stopped:{label:'Остановлено',icon:'i-lucide-circle-stop',color:'text-muted'},
  failed:{label:'Ошибка',icon:'i-lucide-circle-alert',color:'text-error'},
  interrupted:{label:'Прервано',icon:'i-lucide-circle-pause',color:'text-warning'},
}
const title=(agent:Subagent)=>agent.task?.split('\n').find(line=>line.trim())?.trim() || t('Дочерняя задача')
const state=(agent:Subagent)=>states[agent.status] ?? {label:'Нет данных',icon:'i-lucide-circle-help',color:'text-muted'}
const stopping=(agent:Subagent)=>props.stopping.has(agent.id) || !!agent.cancel_requested
const status=(agent:Subagent)=>t(stopping(agent) && agent.status==='running' ? 'Останавливаю…' : state(agent).label)
const expanded=reactive(new Set<string>())
function openTask(id:string,event:MouseEvent) {
  if(props.sidePanel) emit('inspect',id,event.currentTarget as HTMLElement)
  else if(expanded.has(id)) expanded.delete(id)
  else expanded.add(id)
}
</script>

<template>
  <section :aria-label="t('Дочерние задачи')" data-testid="subagents-panel" class="rounded-xl border border-default bg-default px-2.5">
  <p role="status" aria-live="polite" class="sr-only">{{ announcement }}</p>
  <UAccordion v-model="open"
    :items="[{label:t('Дочерние задачи · {0}',agents.length),icon:'i-lucide-git-branch',value:'subagents'}]"
    :ui="{body:'max-h-64 overflow-y-auto overscroll-contain pb-2.5',trigger:'gap-2.5 px-1.5 py-2.5 text-start font-semibold',label:'min-w-0 flex-1',leadingIcon:'text-muted'}">
    <template #default="{item}">
      <span class="block text-highlighted">{{ item.label }}</span>
      <span class="mt-1 flex flex-wrap gap-x-3 gap-y-1 text-xs font-medium tabular-nums">
        <span v-if="running" class="text-primary">{{ t('В работе: {0}',running) }}</span>
        <span v-if="completed" class="text-success">{{ t('Готово: {0}',completed) }}</span>
        <span v-if="attention" class="text-warning">{{ t('Требуют внимания: {0}',attention) }}</span>
        <span v-if="stopped" class="text-muted">{{ t('Остановлено: {0}',stopped) }}</span>
      </span>
    </template>
    <template #body>
      <ul class="divide-y divide-default border-y border-default">
        <li v-for="agent in agents" :key="agent.id" :data-testid="`subagent-${agent.id}`"
          class="grid grid-cols-[minmax(0,1fr)_auto] hover:bg-elevated/50 focus-within:bg-elevated/50">
          <UButton :aria-label="t('Подробности задачи «{0}»',title(agent))" :aria-describedby="`status-${agent.id}`"
            color="neutral" variant="ghost"
            :aria-expanded="!sidePanel ? expanded.has(agent.id) : undefined"
            :aria-pressed="sidePanel ? selected===agent.id : undefined"
            :aria-controls="sidePanel ? (selected===agent.id ? 'chat-subagent-transcript' : undefined) : (expanded.has(agent.id) ? `child-details-${agent.id}` : undefined)"
            @click="openTask(agent.id,$event)"
            class="col-start-1 row-start-1 w-full min-w-0 justify-start gap-2.5 rounded-lg px-2.5 py-2.5 text-left hover:bg-transparent active:bg-transparent focus-visible:-outline-offset-3"
            :class="{'col-span-full':agent.status!=='running','bg-elevated':sidePanel && selected===agent.id}">
            <span class="grid size-5 shrink-0 place-items-center" :class="state(agent).color">
              <UIcon :name="state(agent).icon" aria-hidden="true" class="size-4" :class="{'motion-safe:animate-spin':agent.status==='running'}" />
            </span>
            <span class="flex min-w-0 flex-1 flex-col items-start gap-0.5 sm:flex-row sm:items-center sm:justify-between sm:gap-3">
              <span class="line-clamp-2 text-sm font-semibold text-highlighted wrap-anywhere">{{ title(agent) }}</span>
              <span :id="`status-${agent.id}`" class="shrink-0 text-xs font-medium" :class="state(agent).color">{{ status(agent) }}</span>
            </span>
            <UIcon :name="sidePanel ? 'i-lucide-panel-right' : 'i-lucide-chevron-down'" aria-hidden="true" class="size-4 shrink-0 text-muted motion-safe:transition-transform" :class="{'rotate-180':!sidePanel && expanded.has(agent.id)}" />
          </UButton>
          <ChatSubagentDetails v-if="!sidePanel && expanded.has(agent.id)" :id="`child-details-${agent.id}`" :agent="agent" class="col-span-full mx-2.5 mb-2" />
          <UButton v-if="agent.status==='running'" :label="t('Остановить')" :title="t('Остановить')" :aria-label="t('Остановить задачу «{0}»',title(agent))"
            :loading="stopping(agent)" :disabled="disabled || stopping(agent)" icon="i-lucide-square"
            color="neutral" variant="outline" size="sm" :ui="{label:'hidden sm:inline'}"
            class="col-start-2 row-start-1 me-2.5 min-h-9 min-w-9 self-center justify-center px-2"
            @click="emit('stop',agent.id)" />
          <div v-if="problems[agent.id]" class="col-span-full mx-2.5 space-y-1 border-t border-default px-1 py-2 [overflow-wrap:anywhere]">
            <p role="alert" class="text-sm text-error">{{ problems[agent.id] }}</p>
            <UButton :label="t('Обновить задачи')" color="neutral" variant="link" size="sm" class="px-0" @click="emit('refresh')" />
          </div>
        </li>
      </ul>
      <p v-if="running" class="px-1 pt-2 text-xs text-muted">{{ t('Дочерние задачи остановятся, когда завершится основной ответ.') }}</p>
    </template>
  </UAccordion>
  </section>
</template>
