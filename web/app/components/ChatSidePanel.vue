<script setup lang="ts">
defineProps<{id:string;title:string;subtitle?:string;closeLabel:string;overlay?:boolean}>()
const emit=defineEmits<{close:[]}>()
const aside=useTemplateRef('aside')
defineExpose({focusClose:()=>aside.value?.querySelector('button')?.focus()})
</script>

<template>
  <USlideover v-if="overlay" :open="true" :title="title"
    @update:open="open=>{if(!open) emit('close')}">
    <template #close>
      <UButton icon="i-lucide-x" :aria-label="closeLabel" color="neutral" variant="ghost" size="sm" />
    </template>
    <template #body><slot /></template>
  </USlideover>
  <aside v-else :id="id" ref="aside" :aria-label="title"
    class="flex w-[clamp(18rem,30vw,30rem)] shrink-0 flex-col border-s border-default bg-default"
    @keydown.esc.stop="emit('close')">
    <header class="flex shrink-0 items-start gap-2 border-b border-default px-4 py-3">
      <div class="min-w-0 flex-1">
        <h2 class="text-sm font-semibold text-highlighted">{{ title }}</h2>
        <p v-if="subtitle" class="mt-0.5 truncate text-xs text-muted" :title="subtitle">{{ subtitle }}</p>
      </div>
      <UButton icon="i-lucide-x" :aria-label="closeLabel" color="neutral" variant="ghost" size="sm" @click="emit('close')" />
    </header>
    <div class="min-h-0 flex-1 overflow-y-auto overscroll-contain px-4 py-4 [overflow-wrap:anywhere]">
      <slot />
    </div>
  </aside>
</template>
