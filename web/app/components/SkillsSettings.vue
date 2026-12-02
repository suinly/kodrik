<script setup lang="ts">
import {base,messageOf} from '../utils/api'
import {settingsRequest,StaleSkillsError} from '../utils/settings'
import {t} from '../utils/i18n'

type SkillsDocument = {skills:{name:string;description:string}[];selected:string[]|null;revision:string}
const props=defineProps<{disabled:boolean}>()
const emit=defineEmits<{dirty:[value:boolean]}>()
const path='config/skills'
const controller=new AbortController()
const state=shallowRef<{document:SkillsDocument;all:boolean;names:Set<string>}|null>(null)
const loading=ref(false),saving=ref(false),stale=ref(false),error=ref(''),saved=ref(false)
const busy=computed(()=>loading.value || saving.value || props.disabled)
const dirty=computed(()=>{
  if(!state.value) return false
  const {document,all,names}=state.value
  const baseline=document.selected
  if(all || baseline===null) return all!==(baseline===null)
  return baseline.length!==names.size || baseline.some(name=>!names.has(name))
})
const unavailable=computed(()=>{
  if(!state.value || state.value.all) return []
  const available=new Set(state.value.document.skills.map(skill=>skill.name))
  return [...state.value.names].filter(name=>!available.has(name))
})
watch(dirty,value=>emit('dirty',value),{flush:'sync'})

function apply(document:SkillsDocument) {
  state.value={document,all:document.selected===null,names:new Set(document.selected ?? document.skills.map(skill=>skill.name))}
  stale.value=false
}
async function load() {
  if(loading.value || saving.value || dirty.value && !window.confirm(t('Отбросить несохранённые изменения навыков?'))) return
  loading.value=true;error.value='';saved.value=false
  try {
    const document=await settingsRequest<SkillsDocument>(base,path,'GET',undefined,controller.signal)
    if(!controller.signal.aborted) apply(document)
  } catch(reason) {if(!controller.signal.aborted) error.value=messageOf(reason)}
  finally {loading.value=false}
}
function setAll(all:boolean) {
  if(!state.value || busy.value) return
  state.value={...state.value,all};saved.value=false
}
function toggleSkill(name:string) {
  if(!state.value || state.value.all || busy.value) return
  const names=new Set(state.value.names)
  if(!names.delete(name)) names.add(name)
  state.value={...state.value,names};saved.value=false
}
async function save() {
  if(!state.value || !dirty.value || busy.value || stale.value) return
  const {document,all,names}=state.value
  const body={selected:all?null:[...names],revision:document.revision}
  saving.value=true;error.value='';saved.value=false
  try {
    const updated=await settingsRequest<SkillsDocument>(base,path,'PUT',body,controller.signal)
    if(!controller.signal.aborted) {apply(updated);saved.value=true}
  } catch(reason) {
    if(!controller.signal.aborted) {
      if(reason instanceof StaleSkillsError) stale.value=true
      else error.value=messageOf(reason)
    }
  } finally {saving.value=false}
}
onMounted(load)
onBeforeUnmount(()=>controller.abort())
</script>

<template>
  <div class="space-y-4" :aria-busy="loading || saving">
    <UButton :label="t(state?'Загрузить с сервера':'Повторить загрузку')" color="neutral" variant="ghost" :loading="loading" :disabled="busy" @click="load" />
    <p v-if="loading" role="status" class="text-sm text-muted">{{ t('Загрузка навыков…') }}</p>
    <p v-if="error" role="alert" class="text-sm text-error">{{ error }}</p>
    <p v-if="stale" role="alert" class="text-sm text-warning">{{ t('Навыки изменились на сервере. Ваши правки остались в форме. Загрузите актуальную версию перед сохранением.') }}</p>
    <form v-if="state" class="space-y-4" @submit.prevent="save">
      <label class="flex items-start gap-2 text-sm font-medium text-highlighted">
        <input type="checkbox" :checked="state.all" :disabled="busy" class="mt-1 shrink-0 accent-primary" @change="setAll(!state.all)" />
        {{ t('Использовать все навыки, включая новые') }}
      </label>
      <p v-if="!state.all" class="text-sm text-muted">{{ t('Вручную выберите нужные навыки. Если ничего не выбрано, навыки отключены.') }}</p>
      <fieldset :disabled="busy || state.all" class="min-w-0 space-y-2">
        <legend class="mb-2 text-sm font-semibold text-highlighted">{{ t('Доступные навыки') }}</legend>
        <p v-if="!state.document.skills.length" class="text-sm text-muted">{{ t('Нет доступных навыков.') }}</p>
        <label v-for="skill in state.document.skills" :key="skill.name" class="flex items-start gap-2 rounded-md border border-default p-3 text-sm">
          <input type="checkbox" :checked="state.all || state.names.has(skill.name)" :aria-label="skill.name" class="mt-1 shrink-0 accent-primary" @change="toggleSkill(skill.name)" />
          <span class="min-w-0 wrap-anywhere">
            <span class="block font-medium text-highlighted">{{ skill.name }}</span>
            <span v-if="skill.description" class="block text-muted">{{ skill.description }}</span>
          </span>
        </label>
      </fieldset>
      <div v-if="unavailable.length" class="space-y-2">
        <h3 class="text-sm font-semibold text-highlighted">{{ t('Недоступные навыки') }}</h3>
        <p class="text-sm text-muted">{{ t('Эти навыки останутся в списке, пока вы их не удалите.') }}</p>
        <ul class="space-y-2">
          <li v-for="name in unavailable" :key="name" class="flex flex-wrap items-center justify-between gap-2 rounded-md border border-default p-3 text-sm">
            <span class="min-w-0 wrap-anywhere">{{ name }}</span>
            <UButton :label="t('Удалить {0}',name)" color="neutral" variant="soft" size="sm" :disabled="busy" @click="toggleSkill(name)" />
          </li>
        </ul>
      </div>
      <footer class="sticky bottom-0 z-10 space-y-3 rounded-lg border border-default bg-default p-3 shadow-sm sm:p-4">
        <div class="flex flex-wrap items-center justify-between gap-3">
          <span role="status" class="text-sm" :class="dirty?'font-medium text-highlighted':'text-muted'">{{ t(dirty?'Есть несохранённые изменения.':'Нет несохранённых изменений.') }}</span>
          <UButton type="submit" :label="t('Сохранить навыки')" :loading="saving" :disabled="!dirty || busy || stale" />
        </div>
        <p v-if="saved" role="status" class="text-sm text-success">{{ t('Навыки сохранены. Изменения действуют для новых сессий.') }}</p>
      </footer>
    </form>
  </div>
</template>
