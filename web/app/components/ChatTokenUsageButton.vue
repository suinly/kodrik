<script setup lang="ts">
import {locale,t} from '../utils/i18n'
import type {SessionCost,TokenUsage} from '../utils/api'
import {formatCost,tokenUsageSummary} from '../utils/token-usage'
const props=defineProps<{usage?:TokenUsage|null;cost?:SessionCost;context?:number|null;limit?:number|null;open?:boolean}>()
const emit=defineEmits<{toggle:[trigger:HTMLElement]}>()
const summary=computed(()=>tokenUsageSummary(props.usage,props.context,props.limit))
const compact=(value:number|null|undefined)=>value==null?'—':new Intl.NumberFormat(locale.value,{notation:'compact',maximumFractionDigits:1}).format(value)
const costTotal=computed(()=>props.cost ? formatCost(props.cost,locale.value) : '')
</script>

<template>
  <UButton data-testid="token-usage" color="neutral" variant="ghost" size="sm" :aria-label="t(cost ? 'Токены и стоимость' : 'Статистика токенов')" :aria-expanded="open" @click="emit('toggle', $event.currentTarget as HTMLElement)" class="gap-1 tabular-nums whitespace-nowrap">
    <UIcon name="i-lucide-chart-no-axes-column" class="size-4 shrink-0" />
    <span>{{ summary.partial && summary.total!=null?'≥':'' }}{{ compact(summary.total) }}</span>
    <span class="text-dimmed">·</span>
    <span class="text-muted">{{ summary.percent!=null?`${summary.percent}%`:compact(summary.context) }}</span>
    <template v-if="cost">
      <span class="text-dimmed">·</span>
      <span>{{ costTotal }}</span>
    </template>
  </UButton>
</template>
