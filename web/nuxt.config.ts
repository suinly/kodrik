export default defineNuxtConfig({
  compatibilityDate: '2026-10-20',
  ssr: false,
  devtools: { enabled: false },
  modules: ['@nuxt/ui', '@nuxtjs/mdc'],
  css: ['katex/dist/katex.min.css', '~/assets/css/main.css'],
  vite: {
    build: {
      // The chat CSP permits same-origin fonts, not data URLs.
      assetsInlineLimit: filePath => /\.(woff2?|ttf|otf)$/i.test(filePath) ? false : undefined,
    },
  },
  app: {
    // Auth and chat share the base prefix; compiled assets stay under /chat/.
    baseURL: '/__kodrik_chat__/',
    buildAssetsDir: 'chat/_nuxt/',
    head: {
      title: 'Kodrik', htmlAttrs: { lang: 'en' },
      viewport: 'width=device-width, initial-scale=1, viewport-fit=cover, interactive-widget=resizes-content',
      meta: [
        { name: 'theme-color', content: '#23273a' },
        { name: 'mobile-web-app-capable', content: 'yes' },
        { name: 'apple-mobile-web-app-capable', content: 'yes' },
        { name: 'apple-mobile-web-app-title', content: 'Kodrik' },
        { name: 'apple-mobile-web-app-status-bar-style', content: 'default' },
      ],
    },
  },
  ui: { fonts: false },
  icon: { provider: 'none', clientBundle: { scan: true, icons: ['lucide:sliders-horizontal', 'lucide:users-round', 'lucide:book-open', 'lucide:server'] } },
  mdc: { highlight: false },
  nitro: { output: { publicDir: 'dist' } },
})
