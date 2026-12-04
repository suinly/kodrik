<script setup lang="ts">
import type {CommandAuditMode} from '../utils/api'
import {t} from '../utils/i18n'

const props=defineProps<{mode:CommandAuditMode;disabled?:boolean;loading?:boolean;profile?:boolean;compactMobile?:boolean}>()
const emit=defineEmits<{select:[mode:CommandAuditMode]}>()
const commandAuditModes = [
  {value:'trusted',label:'Разрешать всё',icon:'i-lucide-shield-off',description:'Инструменты выполняются без проверки и подтверждения.'},
  {value:'review',label:'Проверка ИИ',icon:'i-lucide-shield-check',description:'Разрешено безопасное чтение и обычные локальные правки в рамках задачи. Доступ к секретам и рискованные или неясные действия требуют подтверждения.'},
  {value:'ask',label:'Спрашивать всегда',icon:'i-lucide-hand',description:'Каждый вызов инструмента требует вашего разрешения. ИИ только описывает действие.'},
  {value:'read_only',label:'Только чтение',icon:'i-lucide-lock',description:'Разрешено только безопасное чтение. Запись и рискованные или неясные чтения блокируются без запроса подтверждения. Для записи смените режим.'},
] as const
const current=computed(()=>commandAuditModes.find(item=>item.value===props.mode) ?? commandAuditModes[1])
const items=computed(()=>commandAuditModes.map(item=>({
  label:t(item.label),description:t(item.description),icon:item.icon,type:'checkbox' as const,checked:props.mode===item.value,
  onSelect:()=>emit('select',item.value),
})))
</script>

<template>
  <UDropdownMenu :items="items" :disabled="disabled" :content="{align:'end'}" :ui="{content:'w-72 max-w-[calc(100vw-1rem)]',itemDescription:'whitespace-normal'}">
    <UButton :icon="current.icon" :label="t(current.label)" :aria-label="t(profile ? 'Режим новых диалогов: {0}' : 'Проверка инструментов: {0}',t(current.label))"
      :disabled="disabled" :loading="loading" :class="{'max-sm:justify-center':compactMobile}" :ui="compactMobile ? {label:'hidden sm:inline',trailingIcon:'hidden sm:block'} : undefined" trailing-icon="i-lucide-chevron-down" color="neutral" variant="ghost" size="sm" />
  </UDropdownMenu>
</template>
