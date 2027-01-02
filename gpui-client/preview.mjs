import {createRequire} from 'node:module'
import {readFile} from 'node:fs/promises'
import {fileURLToPath,pathToFileURL} from 'node:url'
import {gzipSync} from 'node:zlib'
const {chromium} = createRequire(new URL('../web/package.json',import.meta.url))('playwright')
const site = new URL('./target/site/',import.meta.url)

export async function openPreview(origin, headless=false) {
  const url = new URL(origin)
  if (origin !== url.origin || !(url.protocol === 'https:' || (url.protocol === 'http:' && url.hostname === '127.0.0.1'))) {
    throw Error('Expected an HTTPS gateway origin or loopback HTTP')
  }
  const base = origin + '/__horizon/'
  // The uncompressed debug module can close Chrome's DevTools connection.
  const wasm = gzipSync(await readFile(new URL('app_bg.wasm',site)),{level:1})
  const browser = await chromium.launch({channel:'chrome',headless})
  try {
    const page = await browser.newPage({serviceWorkers:'block',viewport:null})
    await page.route(base+'**',route => {
      const u = new URL(route.request().url())
      const file = u.pathname.slice('/__horizon/'.length)
      if (file === 'app_bg.wasm') return route.fulfill({body:wasm,contentType:'application/octet-stream',headers:{'X-Horizon-Gzip':'1'}})
      if (!file && !['1','unified'].includes(u.searchParams.get('horizon'))) {
        return route.fulfill({path:fileURLToPath(new URL('./picker.html',import.meta.url))})
      }
      if (!['','start.js','transport.js','horizon.js','marked.js','syntax.js','i18n.js','app.js','IBMPlexSans-Regular.ttf',
        'MedeoMonoVariable-Italic.woff2','MedeoMonoVariable.woff2','MedeoSansVariable-Italic.woff2','MedeoSansVariable.woff2','OFL.txt','apple-touch-icon.png','logo-dark.svg','logo.svg'].includes(file)) return route.abort()
      return route.fulfill({path:fileURLToPath(new URL(file || 'index.html',site))})
    })
    // Playwright does not intercept the second hop of a login redirect.
    page.on('framenavigated',frame => {
      if (frame === page.mainFrame() && frame.url() === origin+'/app/chat?horizon_login=1') {
        page.goto(base,{waitUntil:'domcontentloaded'}).catch(()=>{})
      }
    })
    await page.goto(base,{waitUntil:'commit'})
    return page
  } catch (error) {
    await browser.close()
    throw error
  }
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const page = await openPreview(process.argv[2])
  page.on('close',()=>page.context().browser().close())
}
