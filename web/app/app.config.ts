export default defineAppConfig({
  ui: {
    colors: { primary: 'blue', neutral: 'slate' },
    pageCard: { slots: { root: 'rounded-2xl' } },
    modal: { variants: { fullscreen: { false: { content: 'rounded-2xl' } } } },
  },
})
