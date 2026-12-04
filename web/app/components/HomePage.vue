<script setup lang="ts">
import {language,t} from '../utils/i18n'

const repository = 'https://github.com/suinly/kodrik'
const baseURL = useRuntimeConfig().app.baseURL
const colorMode = useColorMode()
const previewTheme = computed(() => colorMode.value === 'dark' ? 'dark' : 'light')
const previews = [
  {file: 'tui', title: 'Терминальный интерфейс', alt: 'Терминальный интерфейс Кодрика с открытым меню команд.'},
  {file: 'charts', title: 'Страница с графиком и таблицей', alt: 'Страница Кодрика с графиком визитов и бронирований за шесть недель и таблицей под ним.'},
]

const features = [
  {icon: 'i-lucide-panels-top-left', title: 'Дневники и личные страницы', description: 'Помогает вести записи, следить за прогрессом и создавать страницы с таблицами и графиками.'},
  {icon: 'i-lucide-workflow', title: 'Привычные задачи', description: 'Сохраняет удачные способы работы в виде навыков. С помощью вебхуков запускает задачи по событиям в других сервисах.'},
  {icon: 'i-lucide-brain', title: 'Помнит важное', description: 'Запоминает ваши предпочтения и интересы. Обращается к прошлым разговорам, когда нужен контекст.'},
  {icon: 'i-lucide-terminal', title: 'Работает с файлами и кодом', description: 'Читает и редактирует файлы, выполняет команды, помогает писать код. Приглашённые пользователи работают в отдельной песочнице.'},
  {icon: 'i-lucide-search', title: 'Ищет и объясняет', description: 'Помогает найти информацию и разобраться в теме. Для поиска можно подключить SearXNG или DeGoog, а для чтения веб-страниц — Obscura.'},
  {icon: 'i-lucide-scan-text', title: 'Документы и изображения', description: 'Помогает разобраться в документах, извлечь нужные сведения и проанализировать изображения.'},
]
const config = `[gateway]

[provider.openai]
type = "openai"
api_key = "your-key"

[model.smart]
provider = "openai"
model = "your-model"`

function scrollToSection(id: string) {
  // Native hash navigation makes the lightweight Nuxt router repeat the URL prefix.
  window.history.replaceState(window.history.state, '', `#${id}`)
  const section = document.getElementById(id)
  section?.scrollIntoView()
  section?.focus({preventScroll: true})
}

useHead(() => ({
  title: t('Кодрик | Локальный ИИ-агент'),
  meta: [{name: 'description', content: t('Кодрик помогает вести дневники, работать с данными и создавать личные страницы. Помнит ваши предпочтения и хранит историю на вашем компьютере.')}],
}))
</script>

<template>
  <UContainer class="home-page">
    <a href="#main" class="sr-only focus:not-sr-only focus:inline-block focus:py-3" @click.exact.prevent="scrollToSection('main')">{{ t('К содержимому') }}</a>
    <header class="flex min-h-20 items-center justify-between gap-4 border-b border-default">
      <KodrikLogo class="h-6 sm:h-7" />
      <nav :aria-label="t('Навигация')" class="flex items-center gap-1 sm:gap-4">
        <a href="#capabilities" class="home-link hidden text-sm sm:inline-flex" @click.exact.prevent="scrollToSection('capabilities')">{{ t('Возможности') }}</a>
        <a href="#installation" class="home-link hidden text-sm sm:inline-flex" @click.exact.prevent="scrollToSection('installation')">{{ t('Установка') }}</a>
        <UButton :to="repository" external icon="i-lucide-github" aria-label="GitHub" title="GitHub" color="neutral" variant="ghost" size="lg" />
        <LanguageSwitch />
        <ThemeSwitch />
      </nav>
    </header>

    <main id="main" tabindex="-1">
      <section aria-labelledby="home-title" class="home-hero">
        <h1 id="home-title">{{ t('Локальный ИИ-агент с открытым кодом') }}</h1>
        <p>{{ t('Кодрик помогает разобраться в вопросе, решить задачу или создать свой инструмент.') }}</p>
        <UButton to="#installation" external :label="t('Установка и настройка')" size="xl" @click.exact.prevent="scrollToSection('installation')" />
      </section>

      <section id="local-first" aria-labelledby="local-first-title" class="home-split">
        <h2 id="local-first-title" class="home-heading">{{ t('Данные на вашем компьютере') }}</h2>
        <dl class="home-facts">
          <div>
            <dt>{{ t('История и память') }}</dt>
            <dd>{{ t('Кодрик сохраняет разговоры, предпочтения и навыки на вашем компьютере.') }}</dd>
          </div>
          <div>
            <dt>{{ t('Модель по вашему выбору') }}</dt>
            <dd>{{ t('Вы сами выбираете модель. Для обработки запросов и вложений Кодрик обращается к её провайдеру.') }}</dd>
          </div>
        </dl>
      </section>

      <section aria-labelledby="interfaces-title" class="home-split home-channels">
        <h2 id="interfaces-title" class="home-heading">{{ t('Продолжайте там, где удобно') }}</h2>
        <div>
          <ul class="flex flex-wrap gap-x-7 gap-y-3" role="list">
            <li class="flex items-center gap-2"><UIcon name="i-lucide-terminal" class="size-5" />{{ t('Терминал') }}</li>
            <li class="flex items-center gap-2"><UIcon name="i-lucide-send" class="size-5" />Telegram</li>
            <li class="flex items-center gap-2"><UIcon name="i-lucide-globe" class="size-5" />{{ t('Браузер') }}</li>
          </ul>
          <p class="mt-3 text-muted">{{ t('Начните с терминала. Позже можно подключить Telegram и веб-интерфейс.') }}</p>
        </div>
      </section>

      <section id="capabilities" tabindex="-1" aria-labelledby="capabilities-title" class="home-section home-split">
        <h2 id="capabilities-title" class="home-heading">{{ t('Помощь в повседневных делах') }}</h2>
        <div class="home-index">
          <article v-for="feature in features" :key="feature.title">
            <UIcon :name="feature.icon" class="mt-0.5 size-5 text-primary" />
            <h3>{{ t(feature.title) }}</h3>
            <p>{{ t(feature.description) }}</p>
          </article>
        </div>
      </section>

      <section id="interface-preview" aria-labelledby="interface-preview-title" class="home-section border-t border-default">
        <h2 id="interface-preview-title" class="home-heading">{{ t('Как выглядит Кодрик') }}</h2>
        <p class="mt-3 text-toned">{{ t('Переключайте диалоги, чтобы увидеть Кодрика в разных задачах. Все данные вымышлены, действия не выполняются.') }}</p>
        <HomeChatPreview />
        <div class="home-previews">
          <figure v-for="preview in previews" :key="preview.file">
            <figcaption class="mb-3 font-medium text-highlighted">{{ t(preview.title) }}</figcaption>
            <img :src="`${baseURL}chat/previews/${preview.file}-${language}-${previewTheme}.webp`" :alt="t(preview.alt)" width="1200" height="750" loading="lazy" decoding="async">
          </figure>
        </div>
      </section>

      <section id="installation" tabindex="-1" aria-labelledby="installation-title" class="home-section border-t border-default">
        <h2 id="installation-title" class="home-heading">{{ t('Как начать пользоваться Кодриком') }}</h2>
        <p class="mt-4 max-w-2xl leading-relaxed text-muted">{{ t('Понадобится API-ключ модели с поддержкой OpenAI Responses API и вызова инструментов.') }}</p>

        <ul class="home-platforms" role="list">
          <li>
            <h3>macOS</h3>
            <p>macOS 14+, Apple Silicon. {{ t('Установка через Homebrew.') }}</p>
          </li>
          <li>
            <h3>Linux</h3>
            <p>{{ t('Пакеты для x86_64 и ARM64 требуют glibc 2.39 или новее. Если в релизе нет пакета, можно собрать Кодрик из исходников.') }}</p>
            <a :href="`${repository}/blob/main/docs/linux.md`" class="home-link">{{ t('Установка на Linux') }}</a>
          </li>
          <li>
            <h3>Windows</h3>
            <p>{{ t('Для x64 и ARM64: установщик для PowerShell 5.1 или новее либо готовый ZIP из релиза. Права администратора не нужны.') }}</p>
            <a :href="`${repository}/blob/main/docs/windows.md#install-a-ready-made-windows-zip`" class="home-link">{{ t('Установка на Windows') }}</a>
          </li>
        </ul>

        <h3 class="mt-8">{{ t('Быстрый старт на macOS') }}</h3>
        <ol class="home-steps" role="list">
          <li>
            <div>
              <h3>{{ t('Установите Кодрик') }}</h3>
            </div>
            <pre class="home-code"><code>brew install suinly/tap/kodrik
install -d -m 700 ~/.kodrik</code></pre>
          </li>
          <li>
            <div>
              <h3>{{ t('Подключите модель') }}</h3>
              <p>{{ t('Создайте файл ~/.kodrik/config.toml с настройками модели. Замените your-model на её название, а your-key на свой API-ключ.') }}</p>
            </div>
            <pre class="home-code"><code>{{ config }}</code></pre>
          </li>
          <li>
            <div>
              <h3>{{ t('Запустите Кодрик') }}</h3>
              <p>{{ t('Защитите файл с API-ключом и запустите Кодрик в терминале.') }}</p>
            </div>
            <pre class="home-code"><code>chmod 600 ~/.kodrik/config.toml
kodrik</code></pre>
          </li>
        </ol>
        <a :href="`${repository}/blob/main/docs/getting-started.md`" class="home-link mt-8 inline-flex font-medium">{{ t('Подробная инструкция') }}</a>
      </section>
    </main>

    <footer class="flex flex-col gap-5 border-t border-default py-8 text-sm sm:flex-row sm:items-center sm:justify-between">
      <p class="text-muted">{{ t('Кодрик. Личный помощник на вашем компьютере.') }}</p>
      <nav :aria-label="t('Ресурсы проекта')" class="flex gap-6">
        <a :href="repository" class="home-link inline-flex">GitHub</a>
        <a :href="`${repository}/blob/main/docs/index.md`" class="home-link">{{ t('Документация') }}</a>
      </nav>
    </footer>
  </UContainer>
</template>

<style scoped>
/* Hallmark · v2.0.0 · redesign: full · genre: modern-minimal · brand: Kodrik/Medeo · shape: index-first · signature: oversized typeset product description */
/* Critique: the original split hero hid what the product is; promote the plain description and let the hands-on examples stand on their own. */
:global(html:has(.home-page)), :global(body:has(.home-page)) { overflow-x: clip; }
.home-page { --home-gap: clamp(1.5rem, 3.8vw, 3rem); max-width: 77rem; }
.home-hero {
  display: grid;
  justify-items: start;
  align-content: center;
  min-block-size: clamp(31rem, 73svh, 42rem);
  padding: clamp(3rem, 8vw, 7rem) 0;
}
.home-hero h1 {
  min-width: 0;
  max-width: 15ch;
  overflow-wrap: break-word;
  font-size: clamp(2.9rem, 8.6vw, 7.4rem);
  line-height: 0.94;
  font-weight: 650;
  letter-spacing: -0.07em;
  text-wrap: balance;
  color: var(--ui-text-highlighted);
}
.home-hero p {
  max-width: 46ch;
  margin-block: 1.6rem 1.8rem;
  font-size: clamp(1rem, 1.6vw, 1.25rem);
  color: var(--ui-text-toned);
}
.home-split { display: grid; align-items: start; gap: var(--home-gap); border-top: 1px solid var(--ui-border); padding-block: 2rem; }
.home-facts { display: grid; gap: 1.25rem var(--home-gap); }
.home-page :is(dt, h3) { font-size: 1.125rem; font-weight: 600; color: var(--ui-text-highlighted); }
.home-facts dd, .home-index p, .home-steps p { margin-block-start: 0.375rem; color: var(--ui-text-toned); }
.home-section { padding-block: clamp(3.25rem, 7vw, 6rem); scroll-margin-top: 2rem; }
.home-heading { min-width: 0; max-width: 20ch; overflow-wrap: break-word; font-size: clamp(1.8rem, 3.5vw, 3.3rem); line-height: 1.05; font-weight: 650; letter-spacing: -0.045em; color: var(--ui-text-highlighted); }
.home-split:not(.home-section) .home-heading { font-size: clamp(1.45rem, 2.45vw, 2.2rem); }
.home-channels :deep(li svg), .home-channels :deep(li .iconify) { color: var(--ui-primary); }
.home-index article { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0 0.9rem; padding-block: 1rem; border-bottom: 1px solid var(--ui-border); }
.home-index article:first-child { padding-block-start: 0; }
.home-index p { grid-column: 2; }
.home-previews { display: grid; gap: var(--home-gap); margin-block-start: 2rem; }
.home-previews img { display: block; width: 100%; height: auto; border: 1px solid var(--ui-border); border-radius: var(--app-radius-bubble); }
.home-platforms { display: grid; gap: 1.25rem var(--home-gap); margin-block-start: 2rem; }
.home-platforms li { min-width: 0; border-top: 1px solid var(--ui-border); padding-block-start: 0.875rem; }
.home-platforms p { margin-block: 0.375rem 0.5rem; color: var(--ui-text-toned); }
.home-platforms .home-link { text-decoration: underline; }
.home-steps { margin-block-start: 1rem; counter-reset: home-step; }
.home-steps li { counter-increment: home-step; display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 0.65rem 1rem; align-items: start; border-top: 1px solid var(--ui-border); padding-block: 1rem; }
.home-steps li::before { content: counter(home-step, decimal-leading-zero); font-variant-numeric: tabular-nums; color: var(--ui-primary); }
.home-code { grid-column: 2; min-width: 0; overflow-x: auto; border-radius: calc(var(--ui-radius) * 2); padding: 1rem; background: var(--ui-bg-muted); color: var(--ui-text-highlighted); font-size: 0.8125rem; line-height: 1.7; }
.home-link { color: var(--ui-text-toned); text-underline-offset: 0.2em; }
.home-link:hover { color: var(--ui-primary); text-decoration: underline; }
.home-page :deep(:is(a, button, input, select):focus-visible) { outline: 2px solid var(--ui-primary); outline-offset: 3px; }
.home-page :deep(:is(a, button):active) { transform: translateY(1px); }
.home-page :deep(:is(button, input, select):disabled) { cursor: not-allowed; }
@media (min-width: 48rem) {
  .home-previews { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .home-platforms { grid-template-columns: repeat(3, minmax(0, 1fr)); }
  .home-split { grid-template-columns: minmax(0, 1fr) minmax(0, 1.65fr); }
  .home-facts { grid-template-columns: repeat(2, minmax(0, 1fr)); }
  .home-steps li { grid-template-columns: auto minmax(0, 1fr) minmax(0, 1.65fr); column-gap: var(--home-gap); }
  .home-code { grid-column: 3; }
}
</style>
