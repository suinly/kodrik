<script setup lang="ts">
import type {CommandApproval} from '../utils/api'
import {language,t} from '../utils/i18n'
import {commandAuditReason,commandApprovalDetails} from '../utils/command-audit'

const props=defineProps<{approvals:CommandApproval[];deciding:Set<string>;problems:Record<string,string>;disabled:boolean}>()
const emit=defineEmits<{decide:[id:string,approve:boolean];refresh:[]}>()
const reviewed=ref(new Map<string,string>())
const rows=computed(()=>props.approvals.map(approval=>({approval,details:commandApprovalDetails(approval),description:language.value==='ru'?approval.description_ru:approval.description})))
watch(rows,current=>{
  for(const [id,details] of reviewed.value) {
    if(!current.some(row=>row.approval.id===id && row.details===details)) reviewed.value.delete(id)
  }
},{flush:'sync'})

function summary(approval:CommandApproval,description?:string) {
  const reason=commandAuditReason(approval)
  if(!description || !reason) return description || reason
  return description+(/[.!?…]$/.test(description)?' ':'. ')+reason
}

function allow(id:string,details:string) {
  if(props.disabled || props.deciding.has(id) || details.length>4000 && reviewed.value.get(id)!==details) return
  emit('decide',id,true)
}
</script>

<template>
  <section :aria-label="t('Подтверждение действий')" class="min-w-0 overflow-hidden rounded-lg border border-default border-s-2 border-s-warning bg-default">
    <p role="status" class="px-4 pt-3 text-xs font-semibold text-warning">{{ t('Требуется разрешение') }}</p>
    <ul class="min-w-0 divide-y divide-default">
      <li v-for="{approval,details,description} in rows" :key="approval.id" :data-testid="`command-approval-${approval.id}`" class="min-w-0 space-y-3 px-4 py-3 text-sm">
        <p class="font-medium text-highlighted whitespace-pre-wrap [overflow-wrap:anywhere]">{{ summary(approval,description) }}</p>
        <div class="min-w-0 space-y-1.5">
          <p class="text-xs font-medium text-muted">{{ t('Точный вызов') }}</p>
          <pre tabindex="0" :aria-label="t('Точный вызов')" class="max-h-48 max-w-full overflow-auto overscroll-contain rounded-md border border-default bg-elevated/50 p-2.5 font-mono text-xs leading-relaxed whitespace-pre"><code>{{ details }}</code></pre>
        </div>
        <UCheckbox v-if="details.length>4000" :model-value="reviewed.get(approval.id)===details" :label="t('Я просмотрел полный вызов инструмента')"
          :disabled="disabled || deciding.has(approval.id)" @update:model-value="value=>{if(value) reviewed.set(approval.id,details);else reviewed.delete(approval.id)}" />
        <div class="flex flex-wrap gap-2 border-t border-default pt-3">
          <UButton :label="t('Разрешить один раз')" color="neutral" variant="outline" :disabled="disabled || deciding.has(approval.id) || details.length>4000 && reviewed.get(approval.id)!==details" :loading="deciding.has(approval.id)" @click="allow(approval.id,details)" />
          <UButton :label="t('Отклонить')" color="neutral" variant="ghost" :disabled="disabled || deciding.has(approval.id)" @click="emit('decide',approval.id,false)" />
        </div>
        <template v-if="problems[approval.id]">
          <p role="alert" class="text-error [overflow-wrap:anywhere]">{{ problems[approval.id] }}</p>
          <UButton :label="t('Обновить историю')" color="neutral" variant="link" size="sm" class="px-0" @click="emit('refresh')" />
        </template>
      </li>
    </ul>
  </section>
</template>
