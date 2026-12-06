<script setup lang="ts">
import type {Subagent} from '../utils/api'
import {locale,t} from '../utils/i18n'
defineProps<{agent:Subagent}>()
const numberFormat=computed(()=>new Intl.NumberFormat(locale.value))
const tokens=(value:number|null)=>value===null?'—':numberFormat.value.format(value)
const usd=computed(()=>new Intl.NumberFormat(locale.value,{style:'currency',currency:'USD',maximumFractionDigits:6}))
const cost=(value:NonNullable<Subagent['cost']>)=>value.total_usd>0 && value.total_usd<0.000001
  ? `<${usd.value.format(0.000001)}` : `${value.partial?'≥':''}${usd.value.format(value.total_usd)}`
</script>

<template>
  <div class="space-y-2 rounded-md bg-elevated/50 px-3 py-2.5 text-sm [overflow-wrap:anywhere]">
    <p v-if="agent.task" class="whitespace-pre-wrap text-muted">{{ agent.task }}</p>
    <ChatMarkdown v-if="agent.result" :text="agent.result" />
    <p v-if="agent.status==='running'" class="text-muted">{{ t('Результат появится после завершения задачи.') }}</p>
    <p v-if="agent.status==='interrupted'" class="text-warning">{{ t('Запуск прерван. Проверьте результат и дайте новое указание в чате.') }}</p>
    <p v-if="agent.status==='stopped'" class="text-muted">{{ t('Уже выполненные действия не отменяются.') }}</p>
    <p v-if="agent.error && agent.status!=='stopped'" class="whitespace-pre-wrap text-muted">{{ agent.error }}</p>
    <div v-if="agent.model || agent.profile_name || agent.token_usage || agent.cost" class="space-y-1 border-t border-default pt-2 text-xs text-muted tabular-nums">
      <div v-if="agent.model || agent.profile_name" class="flex flex-wrap gap-x-3 gap-y-1">
        <span v-if="agent.model">{{ t('Модель: {0}',agent.model) }}</span>
        <span v-if="agent.profile_name">{{ t('Профиль: {0}',agent.profile_name) }}</span>
      </div>
      <p v-if="agent.token_usage" data-testid="child-token-usage">{{ t('Токены: {0} · Ответы модели: {1}',`${agent.token_usage.partial && agent.token_usage.total_tokens!==null?'≥':''}${tokens(agent.token_usage.total_tokens)}`,tokens(agent.token_usage.requests)) }}</p>
      <p v-if="agent.token_usage">{{ t('Входящие: {0} · Исходящие: {1} · Из кэша: {2}',tokens(agent.token_usage.input_tokens),tokens(agent.token_usage.output_tokens),tokens(agent.token_usage.cached_tokens)) }}</p>
      <p v-if="agent.cost || agent.token_usage?.requests" data-testid="child-cost">{{ t('Стоимость: {0}',agent.cost ? cost(agent.cost) : t('Нет данных')) }}</p>
    </div>
  </div>
</template>
