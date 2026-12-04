<script setup lang="ts">
import {language,t} from '../utils/i18n'

const active = ref(0)
const dialogs = [
  {
    title: ['Личная страница', 'Personal dashboard'],
    icon: 'i-lucide-panels-top-left',
    prompt: ['Собери страницу посещаемости мастерской. Хочу видеть визиты и бронирования по неделям.', 'Build a dashboard for workshop attendance. I want to see visits and bookings by week.'],
    reply: [
      '**Страница «Посещаемость мастерской» готова.** На графике две линии — визиты и бронирования, а под ним таблица по неделям.\n\n| Неделя | Визиты | Бронирования |\n| --- | ---: | ---: |\n| 25 мая | 37 | 24 |\n| 1 июня | 41 | 29 |\n| 8 июня | 48 | 34 |',
      '**The Workshop attendance dashboard is ready.** The chart shows visits and bookings as two lines, with a weekly breakdown below.\n\n| Week | Visits | Bookings |\n| --- | ---: | ---: |\n| May 25 | 37 | 24 |\n| June 1 | 41 | 29 |\n| June 8 | 48 | 34 |',
    ],
  },
  {
    title: ['Напоминание в Telegram', 'Telegram reminder'],
    icon: 'i-lucide-alarm-clock',
    prompt: ['Напомни мне в пятницу в 17:00 в Telegram сверить бронирования на выходные.', 'Remind me on Friday at 5 pm in Telegram to check the weekend bookings.'],
    reply: [
      '**Напоминание запланировано:** в пятницу в 17:00 по Москве.\n\nВ Telegram придёт сообщение: «Сверь бронирования мастерской на выходные». Это разовое напоминание.',
      '**Reminder scheduled:** Friday at 5 pm, Moscow time.\n\nYou’ll get a Telegram message: “Check the workshop bookings for the weekend.” This is a one-time reminder.',
    ],
  },
  {
    title: ['Работа с проектом', 'Working on a project'],
    icon: 'i-lucide-terminal',
    prompt: ['Почему в форме бронирования можно выбрать вчерашнюю дату? Исправь и проверь тестами.', 'Why does the booking form let me pick yesterday? Fix it and run the tests.'],
    reply: [
      'Проверка даты была только в календаре. Если вводить её вручную, форма принимала прошедший день.\n\n**Исправил:** форма теперь проверяет дату при отправке. Добавил тесты для вчерашней, сегодняшней и завтрашней даты.\n\n```text\nbooking.test.ts · 3 passed\n```',
      'Only the calendar was checking the date. If you typed it manually, the form accepted a date in the past.\n\n**Fixed:** the form now validates the date on submit. I added tests for yesterday, today, and tomorrow.\n\n```text\nbooking.test.ts · 3 passed\n```',
    ],
  },
] as const
const lang = computed(() => language.value === 'en' ? 1 : 0)
const dialog = computed(() => dialogs[active.value]!)
</script>

<template>
  <div class="preview-chat">
    <div role="group" :aria-label="t('Диалоги веб-чата')" class="preview-rail">
      <p class="px-2 pt-1 pb-2 text-sm font-semibold text-highlighted">{{ t('Диалоги') }}</p>
      <button v-for="(item,index) in dialogs" :key="index" type="button" class="preview-dialog" :aria-pressed="active === index" @click="active = index">
        <UIcon :name="item.icon" class="size-4 shrink-0" aria-hidden="true" />
        {{ item.title[lang] }}
      </button>
    </div>
    <div class="min-w-0" aria-live="polite">
      <h3 class="border-b border-default px-5 py-3 font-semibold text-highlighted">{{ dialog.title[lang] }}</h3>
      <div class="preview-thread">
        <p class="preview-prompt">{{ dialog.prompt[lang] }}</p>
        <ChatMarkdown :text="dialog.reply[lang]" />
      </div>
    </div>
  </div>
</template>

<style scoped>
.preview-chat { display: grid; margin-block-start: 1.5rem; border: 1px solid var(--ui-border); border-radius: var(--app-radius-panel); background: var(--ui-bg); }
.preview-rail { display: grid; align-content: start; gap: 0.25rem; padding: 0.75rem; border-bottom: 1px solid var(--ui-border); border-start-start-radius: calc(var(--app-radius-panel) - 1px); border-start-end-radius: calc(var(--app-radius-panel) - 1px); background: var(--ui-bg-elevated); }
.preview-dialog { display: flex; align-items: center; gap: 0.625rem; padding: 0.5rem; border-radius: calc(var(--ui-radius) * 1.5); text-align: start; color: var(--ui-text-toned); cursor: pointer; }
.preview-dialog:hover { background: var(--ui-bg-accented); }
.preview-dialog[aria-pressed="true"] { background: var(--ui-bg-accented); font-weight: 600; color: var(--ui-text-highlighted); }
.preview-dialog[aria-pressed="true"] :deep(svg) { color: var(--ui-primary); }
.preview-dialog:focus-visible { outline: 2px solid var(--ui-primary); outline-offset: 2px; }
.preview-thread { min-height: 23rem; padding: 1.25rem; overflow-wrap: anywhere; }
.preview-prompt { width: fit-content; max-width: 90%; margin-inline-start: auto; margin-block-end: 1.5rem; padding: 0.75rem 1rem; border-radius: var(--app-radius-bubble); background: var(--ui-bg-elevated); color: var(--ui-text-highlighted); }
@media (min-width: 48rem) {
  .preview-chat { grid-template-columns: minmax(13rem, 24%) minmax(0, 1fr); }
  .preview-rail { border-bottom: 0; border-inline-end: 1px solid var(--ui-border); border-start-end-radius: 0; border-end-start-radius: calc(var(--app-radius-panel) - 1px); }
  .preview-thread { padding-inline: clamp(1.25rem, 4vw, 3.75rem); }
}
</style>
