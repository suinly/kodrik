<script setup lang="ts">
import {base, messageOf} from '../utils/api'
import {settingsRequest, restartGateway, settingsAreas, type SettingsArea, type ConfigDocument, type GatewayStatus} from '../utils/settings'
import {t} from '../utils/i18n'
import AgentProfilesSettings from './AgentProfilesSettings.vue'
import SkillsSettings from './SkillsSettings.vue'
import ConfigFieldEditor from './ConfigFieldEditor.vue'
import {configSchema,type ConfigValues} from '../utils/configForm'

const props=defineProps<{owner:boolean}>()
const emit=defineEmits<{dirty:[value:boolean]}>()
const document=ref<ConfigDocument|null>(null),values=ref<ConfigValues>({}),revealed=ref(false)
const loading=ref(false),saving=ref(false),restarting=ref(false),confirmRestart=ref(false)
const gateway=ref<GatewayStatus|null>(null)
const error=ref(''),gatewayError=ref(''),notice=ref(''),restartNotice=ref('')
const dirty=computed(()=>document.value!==null && JSON.stringify(values.value)!==JSON.stringify(document.value.values))
const profilesOpened=ref(false),profilesDirty=ref(false)
const skillsOpened=ref(false),skillsDirty=ref(false)
const settingsDirty=computed(()=>dirty.value || profilesDirty.value || skillsDirty.value)
const area=defineModel<SettingsArea>('area',{default:'config'})
watch(area,value=>{
  if(value==='profiles') profilesOpened.value=true
  if(value==='skills') skillsOpened.value=true
},{immediate:true})
const selected=ref('provider'),showKeys=ref(false)
const sections=[
  {id:'provider',label:'Модели',icon:'i-lucide-brain-circuit',description:'Профили моделей и подключения к провайдерам ИИ.',fields:['provider','model']},
  {id:'gateway',label:'Telegram',icon:'i-lucide-send',description:'Боты Telegram и владелец шлюза.',fields:['gateway','owner']},
  {id:'behavior',label:'Поведение',icon:'i-lucide-sliders-horizontal',description:'Общение, инициативные сообщения и работа с контекстом.',fields:['companion','sessions','system_prompt']},
  {id:'associative_memory',label:'Память',icon:'i-lucide-brain-circuit',description:'Настройки ассоциативной памяти и локального сервиса эмбеддингов.',fields:['associative_memory']},
  {id:'research',label:'Поиск',icon:'i-lucide-search',description:'Поисковый сервис и чтение веб-страниц.',fields:['research']},
  {id:'web',label:'Веб-сервер',icon:'i-lucide-globe',description:'Адрес сервера и подключения веб-чата.',fields:['web']},
  {id:'mcp',label:'Интеграции',icon:'i-lucide-plug',description:'Внешние инструменты через серверы MCP.',fields:['mcp']},
]
const currentSection=computed(()=>sections.find(section=>section.id===selected.value)!)
const controller=new AbortController()
watch(settingsDirty,value=>emit('dirty',value),{flush:'sync'})

async function load() {
  if(!props.owner || loading.value || saving.value || restarting.value) return
  if(dirty.value && !window.confirm(t('Отбросить несохранённые изменения конфигурации?'))) return
  loading.value=true;error.value='';notice.value=''
  try {
    document.value=await settingsRequest<ConfigDocument>(base,'config/form','GET',undefined,controller.signal)
    values.value=JSON.parse(JSON.stringify(document.value.values));revealed.value=true
  } catch(reason) {if(!controller.signal.aborted) error.value=messageOf(reason)}
  finally {loading.value=false}
}
async function loadGateway() {
  if(!props.owner) return
  gatewayError.value=''
  try {gateway.value=await settingsRequest<GatewayStatus>(base,'gateway','GET',undefined,controller.signal)}
  catch(reason) {if(!controller.signal.aborted) gatewayError.value=messageOf(reason)}
}
async function save() {
  if(!dirty.value || !document.value || saving.value || restarting.value) return
  saving.value=true;error.value='';notice.value=''
  try {
    document.value=await settingsRequest<ConfigDocument>(base,'config/form','PUT',{values:values.value,revision:document.value.revision},controller.signal)
    values.value=JSON.parse(JSON.stringify(document.value.values));notice.value=t('Конфигурация сохранена. Изменения вступят в силу после перезапуска шлюза.')
  } catch(reason) {if(!controller.signal.aborted) error.value=messageOf(reason)}
  finally {saving.value=false}
}
async function restart() {
  if(!confirmRestart.value || settingsDirty.value || saving.value || restarting.value || !gateway.value?.restart_available) return
  confirmRestart.value=false;restarting.value=true;gatewayError.value='';restartNotice.value=''
  try {
    const result=await restartGateway(gateway.value.instance_id,(method,signal)=>settingsRequest<GatewayStatus>(base,method==='POST'?'gateway/restart':'gateway',method,undefined,signal),{signal:controller.signal})
    if(controller.signal.aborted) return
    restartNotice.value=t(result==='confirmed'?'Перезапуск подтверждён: запущен новый экземпляр шлюза.':'Не удалось подтвердить перезапуск за 60 секунд. Запрос не повторялся. Проверьте процесс и доступ к серверу перед новой попыткой.')
    await loadGateway()
  } catch(reason) {if(!controller.signal.aborted) gatewayError.value=messageOf(reason)}
  finally {restarting.value=false}
}
function beforeUnload(event:BeforeUnloadEvent) {
  if(settingsDirty.value) {event.preventDefault();event.returnValue=''}
}
watch(()=>props.owner,()=>{void loadGateway()},{immediate:true})
onMounted(()=>{window.addEventListener('beforeunload',beforeUnload)})
onBeforeUnmount(()=>{controller.abort();window.removeEventListener('beforeunload',beforeUnload);emit('dirty',false)})
</script>

<template>
  <section :aria-label="t('Настройки')" class="mx-auto w-full max-w-7xl p-4 sm:p-6 xl:p-8">
    <p v-if="!owner" role="alert" class="text-sm text-error">{{ t('Настройки доступны только владельцу.') }}</p>
    <template v-else>
      <div class="space-y-5">
          <label class="block lg:hidden">
            <span class="mb-1.5 block text-sm font-medium text-muted">{{ t('Раздел настроек') }}</span>
            <span class="relative block">
              <UIcon :name="settingsAreas.find(item=>item.id===area)?.icon ?? settingsAreas[0].icon" class="pointer-events-none absolute start-3 top-1/2 size-4 -translate-y-1/2 text-muted" />
              <select v-model="area" :aria-label="t('Раздел настроек')" class="settings-control w-full rounded-md border border-default bg-default py-2.5 pe-3 ps-9 text-highlighted">
                <option v-for="item in settingsAreas" :key="item.id" :value="item.id">{{ t(item.label) }}</option>
              </select>
            </span>
          </label>
        <div class="min-w-0 rounded-xl border border-default bg-default p-4 sm:p-6 xl:p-8">
          <section v-show="area==='profiles'" class="space-y-4" :aria-label="t('Профили агентов')">
            <header class="settings-heading">
              <h2>{{ t('Профили агентов') }}</h2>
              <p>{{ t('Настройте инструкции, модель, навыки и инструменты для лёгких агентов.') }}</p>
            </header>
            <AgentProfilesSettings v-if="profilesOpened" @dirty="profilesDirty=$event" />
          </section>
          <section v-show="area==='skills'" class="space-y-4" :aria-label="t('Навыки')">
            <header class="settings-heading">
              <h2>{{ t('Навыки') }}</h2>
              <p>{{ t('Выберите навыки для новых сессий. Перезапуск не требуется.') }}</p>
            </header>
            <SkillsSettings v-if="skillsOpened" :disabled="restarting" @dirty="skillsDirty=$event" />
          </section>
          <section v-show="area==='config'" class="space-y-4" :aria-label="t('Конфигурация шлюза')">
            <header class="settings-heading">
              <h2>{{ t('Конфигурация шлюза') }}</h2>
              <p>{{ t('Все настройки доступны в форме, включая необязательные поля. Значения по умолчанию загружаются с сервера. Изменения применяются после перезапуска.') }}</p>
            </header>
            <details class="text-sm text-muted">
              <summary class="cursor-pointer">{{ t('Хранение и безопасность') }}</summary>
              <div class="mt-3 space-y-2">
                <p>{{ t('Конфигурация загружается только по запросу. Пароли, токены и заголовки скрыты. Значения не сохраняются в хранилище браузера.') }}</p>
                <p>{{ t('При сохранении TOML переформатируется, комментарии не сохраняются. Исходник остаётся в config.toml.bak.') }}</p>
              </div>
            </details>
            <div class="flex flex-wrap gap-2">
              <UButton v-if="!revealed" :label="t('Показать полную конфигурацию')" icon="i-lucide-eye" :loading="loading" :disabled="restarting" @click="document?revealed=true:load()" />
              <UButton v-else :label="t('Скрыть конфигурацию')" icon="i-lucide-eye-off" color="neutral" variant="soft" @click="revealed=false" />
              <UButton v-if="document" :label="t('Загрузить с сервера')" color="neutral" variant="ghost" :loading="loading" :disabled="saving || restarting" @click="load" />
            </div>
            <UCheckbox v-if="revealed" v-model="showKeys" :label="t('Показывать ключи конфигурации')" />
            <form v-if="revealed && document" class="space-y-6" novalidate @submit.prevent="save">
              <div class="grid items-start gap-6 xl:grid-cols-[10rem_minmax(0,1fr)]">
                <nav :aria-label="t('Разделы настроек')" class="space-y-1 xl:sticky xl:top-4">
                  <label class="block xl:hidden">
                    <span class="mb-2 block text-sm text-muted">{{ t('Разделы настроек') }}</span>
                    <select v-model="selected" :aria-label="t('Разделы настроек')" class="settings-control w-full rounded-md border border-default bg-default p-3">
                      <option v-for="section in sections" :key="section.id" :value="section.id">{{ t(section.label) }}</option>
                    </select>
                  </label>
                  <button v-for="section in sections" :key="section.id" type="button" :aria-current="selected===section.id?'page':undefined" class="settings-control hidden w-full items-center gap-2 rounded-md px-3 py-2.5 text-start text-sm xl:flex" :class="selected===section.id?'bg-elevated font-semibold text-highlighted':'text-muted hover:bg-elevated hover:text-highlighted'" @click="selected=section.id">
                    <UIcon :name="section.icon" class="size-4 shrink-0" />
                    {{ t(section.label) }}
                  </button>
                </nav>
                <section class="min-w-0 space-y-6" :aria-label="t(currentSection.label)">
                  <header class="space-y-2">
                    <h3 class="flex items-center gap-2 text-xl font-semibold text-highlighted"><UIcon :name="currentSection.icon" class="size-5 shrink-0 text-muted" />{{ t(currentSection.label) }}</h3>
                    <p class="text-sm leading-relaxed text-muted">{{ t(currentSection.description) }}</p>
                  </header>
                  <ConfigFieldEditor v-for="key in currentSection.fields" :key="key" :model-value="values[key]" :schema="configSchema.fields![key]!" :path="key" :show-keys="showKeys" :disabled="saving || restarting || loading" @update:model-value="values[key]=$event" />
                </section>
              </div>
              <footer class="sticky bottom-0 z-10 space-y-3 rounded-lg border border-default bg-default p-3 shadow-sm sm:p-4">
                <div class="flex flex-wrap items-center justify-between gap-3">
                  <span role="status" class="text-sm" :class="dirty?'font-medium text-highlighted':'text-muted'">{{ t(dirty?'Есть несохранённые изменения.':'Нет несохранённых изменений.') }}</span>
                  <UButton type="submit" :label="t('Сохранить конфигурацию')" :loading="saving" :disabled="!dirty || restarting || loading" />
                </div>
                <p v-if="error" role="alert" class="text-sm text-error">{{ error }}</p>
                <p v-if="notice" role="status" class="text-sm text-success">{{ notice }}</p>
              </footer>
            </form>
            <p v-if="error && !revealed" role="alert" class="text-sm text-error">{{ error }}</p>
          </section>
          <section v-show="area==='gateway'" :aria-label="t('Перезапуск шлюза')" class="space-y-4">
            <header class="settings-heading">
              <h2>{{ t('Шлюз') }}</h2>
              <p v-if="gateway" class="tabular-nums">{{ t('Процесс: {0}',gateway.pid) }}</p>
            </header>
            <h3 class="font-semibold text-highlighted">{{ t('Перезапуск шлюза') }}</h3>
            <p class="max-w-prose text-sm leading-relaxed text-muted">{{ t('Активные сессии будут приостановлены. Изменение владельца или веб-настроек может лишить вас доступа к этому интерфейсу.') }}</p>
            <p v-if="gateway && !gateway.restart_available" class="text-sm text-warning">{{ t('Перезапуск недоступен для этого способа запуска. Перезапустите шлюз вручную.') }}</p>
            <p v-if="settingsDirty" class="text-sm text-warning">{{ t('Сохраните или отбросьте изменения перед перезапуском.') }}</p>
            <UButton :label="t('Перезапустить шлюз')" icon="i-lucide-refresh-cw" color="warning" variant="soft" :loading="restarting" :disabled="!gateway?.restart_available || settingsDirty || saving || loading" @click="confirmRestart=true" />
            <p v-if="restarting" role="status" class="text-sm text-muted">{{ t('Ожидаю новый экземпляр шлюза, до 60 секунд…') }}</p>
            <p v-if="restartNotice" role="status" class="text-sm text-muted">{{ restartNotice }}</p>
            <p v-if="gatewayError" role="alert" class="text-sm text-error">{{ gatewayError }}</p>
            <UButton v-if="gatewayError" :label="t('Обновить состояние')" color="neutral" variant="ghost" :disabled="restarting" @click="loadGateway" />
          </section>
        </div>
      </div>
      <UModal v-model:open="confirmRestart" :title="t('Перезапустить шлюз?')">
        <template #body><p class="text-sm text-muted">{{ t('Активные сессии будут приостановлены. Изменение владельца или веб-настроек может лишить вас доступа к этому интерфейсу.') }}</p></template>
        <template #footer>
          <UButton :label="t('Отмена')" color="neutral" variant="ghost" @click="confirmRestart=false" />
          <UButton :label="t('Подтвердить перезапуск')" color="warning" :disabled="settingsDirty || saving" @click="restart" />
        </template>
      </UModal>
    </template>
  </section>
</template>

<style scoped>
@reference "../assets/css/main.css";
.settings-heading { @apply space-y-2 border-b border-default pb-5; }
.settings-heading h2 { @apply break-words text-2xl font-semibold leading-tight text-highlighted sm:text-3xl; }
.settings-heading p { @apply max-w-prose text-sm leading-relaxed text-muted; }
.settings-control:focus-visible { outline: 2px solid var(--ui-primary); outline-offset: 2px; }
</style>
