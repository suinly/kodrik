<script setup lang="ts">
import {useId} from 'vue'
import {t} from '../utils/i18n'
import {toolLabel,toolSummary,toolRow,localFileNotice,type ToolPart} from '../utils/chat-presentation'
import type {EnvironmentStatus} from '../utils/api'

const props=defineProps<{tools:ToolPart[];environment?:EnvironmentStatus|null}>()
// Snapshots replace tool parts, but opening a row is local to the call, not its output or status.
const expanded=reactive(new Set<string>())
const groupOpen=ref(false)
const listId=useId()
const rows=computed(()=>props.tools.map(tool=>{
  const row=toolRow(tool)
  const label=row.shell ? row.command || 'exec_command' : toolLabel(tool)
  return {tool,...row,label,summary:row.shell ? tool.origin?.label : toolSummary(tool),
    notice:localFileNotice(tool,props.environment),panel:`${listId}-${encodeURIComponent(tool.toolCallId)}`}
}))
const runningCount=computed(()=>rows.value.filter(row=>row.running).length)
const failedCount=computed(()=>rows.value.filter(row=>!row.running && row.failed).length)
function toggle(callId:string) {
  if(expanded.has(callId)) expanded.delete(callId)
  else expanded.add(callId)
}
</script>

<template>
  <button v-if="rows.length" type="button"
    class="mb-1 flex w-full min-w-0 items-center gap-2 rounded-md border border-default bg-elevated/30 px-2.5 py-1.5 text-left text-xs hover:bg-elevated focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary"
    :aria-expanded="groupOpen" :aria-controls="listId" @click="groupOpen=!groupOpen">
    <UIcon name="i-lucide-wrench" aria-hidden="true" class="size-4 shrink-0 text-muted" />
    <span class="min-w-0 flex-1">{{ t('Вызовы инструментов ({0})',rows.length) }}<span v-if="runningCount" class="text-primary"> · {{ t('В работе: {0}',runningCount) }}</span><span v-if="failedCount" class="text-error"> · {{ t('С ошибками: {0}',failedCount) }}</span></span>
    <UIcon name="i-lucide-chevron-down" aria-hidden="true" class="size-3.5 shrink-0 text-muted" :class="{'rotate-180':groupOpen}" />
  </button>
  <ul v-show="groupOpen && rows.length" :id="listId" :aria-label="t('Шаги инструментов')" role="list" class="min-w-0 divide-y divide-default rounded-md border border-default bg-elevated/30">
    <li v-for="row in groupOpen ? rows : []" :key="row.tool.toolCallId" class="min-w-0">
      <button type="button" class="flex w-full min-w-0 items-center gap-2 rounded-sm px-2.5 py-1.5 text-left text-xs hover:bg-elevated focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-primary"
        :aria-expanded="expanded.has(row.tool.toolCallId)" :aria-controls="row.panel" @click="toggle(row.tool.toolCallId)">
        <UIcon :name="row.shell ? 'i-lucide-terminal' : 'i-lucide-wrench'" aria-hidden="true" class="size-4 shrink-0 text-muted" />
        <span class="min-w-0 flex-1 truncate" :title="[row.label,row.summary].filter(Boolean).join(' · ')">
          <span :class="row.shell ? 'font-mono' : 'font-medium'">{{ row.label }}</span><span v-if="row.summary" class="text-muted"> · {{ row.summary }}</span>
        </span>
        <span class="flex shrink-0 items-center gap-1" :class="row.failed ? 'text-error' : row.running ? 'text-primary' : 'text-muted'">
          <UIcon v-if="row.running" name="i-lucide-loader-circle" class="size-3 motion-safe:animate-spin" aria-hidden="true" />
          {{ row.status }}
        </span>
        <UIcon name="i-lucide-chevron-down" aria-hidden="true" class="size-3.5 shrink-0 text-muted" :class="{'rotate-180':expanded.has(row.tool.toolCallId)}" />
      </button>
      <div :id="row.panel" :hidden="!expanded.has(row.tool.toolCallId)">
        <div v-if="expanded.has(row.tool.toolCallId)" class="min-w-0 space-y-2 px-2.5 pb-2.5 text-sm">
          <div v-if="row.tool.origin" class="text-xs text-muted whitespace-pre-wrap break-all">
            <p>{{ row.tool.origin.label }} · {{ row.tool.origin.project_root }}</p>
            <p>{{ row.tool.origin.tool_id }} · {{ row.tool.origin.environment.connection_id }} / {{ row.tool.origin.environment.generation }}</p>
            <p v-if="row.notice" role="status">{{ row.notice }}</p>
          </div>
          <div v-if="row.shell" class="overflow-hidden rounded-md border border-default bg-neutral-950 text-neutral-100">
            <pre v-if="row.command" class="max-h-28 overflow-auto whitespace-pre-wrap px-3 py-2 font-mono text-xs [overflow-wrap:anywhere]"><span class="text-neutral-400" aria-hidden="true">$ </span>{{ row.command }}</pre>
            <p v-if="row.workdir" class="px-3 pb-2 text-xs text-neutral-400 [overflow-wrap:anywhere]">{{ t('Рабочая папка') }}: {{ row.workdir }}</p>
            <p v-if="row.timeout!==null" class="px-3 pb-2 text-xs text-neutral-400">{{ t('Тайм-аут: {0} мс', row.timeout) }}</p>
            <div class="max-h-64 overflow-auto border-t border-neutral-800 px-3 py-2">
              <template v-for="stream in row.streams" :key="stream.name">
                <div v-if="stream.text || stream.path || stream.truncated" class="not-first:mt-2">
                  <p class="font-mono text-xs" :class="stream.name==='stderr' ? 'text-amber-300' : 'text-neutral-400'">{{ stream.name }}</p>
                  <pre :data-stream="stream.name" class="whitespace-pre-wrap font-mono text-xs/5 [overflow-wrap:anywhere]">{{ stream.text }}</pre>
                  <p v-if="stream.path" class="text-xs text-neutral-400 [overflow-wrap:anywhere]">{{ t('Полный вывод: {0}',stream.path) }}</p>
                  <p v-else-if="stream.truncated" class="text-xs text-neutral-400">{{ t('Вывод сокращён') }}</p>
                </div>
              </template>
              <pre v-if="row.fallbackOutput" class="whitespace-pre-wrap font-mono text-xs/5 [overflow-wrap:anywhere]">{{ JSON.stringify(row.tool.output,null,2) }}</pre>
              <p v-else-if="!row.tool.errorText && !row.streams.some(stream=>stream.text || stream.path || stream.truncated)" class="text-xs text-neutral-400">{{ t(row.running ? 'Ожидание вывода…' : 'Нет вывода') }}</p>
              <p v-if="row.tool.state==='output-error'" role="alert" class="whitespace-pre-wrap font-mono text-xs text-red-300 [overflow-wrap:anywhere]">{{ row.tool.errorText }}</p>
            </div>
          </div>
          <template v-else>
            <p class="text-muted">{{ t('Входные данные') }}</p>
            <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-all">{{ JSON.stringify(row.tool.input,null,2) }}</pre>
            <template v-if="row.tool.state==='output-available'">
              <p class="text-muted">{{ t('Результат') }}</p>
              <pre class="max-h-64 overflow-auto whitespace-pre-wrap break-all">{{ JSON.stringify(row.tool.output,null,2) }}</pre>
            </template>
            <p v-if="row.tool.state==='output-error'" role="alert" class="whitespace-pre-wrap break-words">{{ row.tool.errorText }}</p>
          </template>
          <ChatAttachment v-for="(image,index) in row.tool.images" :key="index" :file="image" />
        </div>
      </div>
    </li>
  </ul>
</template>
