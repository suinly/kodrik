// Run via test-gateway.py --unified. Only the ephemeral fixture token crosses stdin.
import {createRequire} from 'node:module'
import {readFileSync} from 'node:fs'
import assert from 'node:assert/strict'
const {chromium,webkit}=createRequire(new URL('../web/package.json',import.meta.url))('playwright')
const [origin,port]=process.argv.slice(2)
assert.match(origin,/^http:\/\/127\.0\.0\.1:\d+$/)
assert.match(port,/^\d+$/)
const token=readFileSync(0,'utf8')
const hosted=process.argv.includes('--hosted')
const url=origin+(hosted?'/horizon':'/?horizon=unified')
const browser=process.argv.includes('--webkit')?await webkit.launch():await chromium.launch({channel:'chrome'})
try {
  const page=await browser.newPage({viewport:{width:375,height:760}})
  page.setDefaultTimeout(12000)
  const errors=[]
  page.on('pageerror',e=>errors.push(e.message))
  let posts=0
  if(hosted){
    await page.goto(url)
    assert.equal(new URL(page.url()).pathname,'/auth/login')
    await page.context().addCookies([{url:origin,name:'kodrik_web_session',value:token,httpOnly:true}])
    page.on('request',req=>{if(req.url().endsWith('/horizon/messages'))posts++})
  }else await page.route('**/*',async route=>{
    const req=route.request(), url=new URL(req.url())
    if(url.origin!==origin) return route.abort()
    if(url.pathname==='/app/chat') return route.fulfill({contentType:'text/html',body:'Legacy destination'})
    if(url.pathname==='/horizon.js') return route.fulfill({path:new URL('./target/site/horizon.js',import.meta.url).pathname,contentType:'text/javascript'})
    if(!/^\/api\/chat\/horizon(\/(feed|messages|read))?$/.test(url.pathname)) return route.continue()
    if(url.pathname.endsWith('/messages')) posts++
    url.port=port
    const response=await route.fetch({url:url.href,headers:{...req.headers(),cookie:`kodrik_web_session=${token}`,origin},maxRedirects:0})
    if(!response.ok()) errors.push(`${url.pathname}: ${response.status()}`)
    await route.fulfill({response})
  })
  await page.goto(url)
  await page.getByText('Включить Горизонт').click()
  const msg=page.locator('#msg'), text='Synthetic Horizon greeting'
  await msg.fill(text)
  const ack=page.waitForResponse(r=>r.url().endsWith('/horizon/messages'))
  await msg.press('Enter')
  const response=await ack; assert.ok(response.ok(),String(response.status()))
  await page.reload()
  const feed=page.locator('article')
  await feed.getByText(/Synthetic local response/).first().waitFor()
  // The text node precedes the reply controls; compare the entire conversation.
  const messages=await feed.locator(':scope > [role="group"]').evaluateAll(rows=>
    rows.map(row=>row.firstChild.textContent.trim()))
  assert.deepEqual(messages,[text,'Synthetic local response for Horizon streaming and reconnect testing.'])
  const click=name=>page.getByRole('button',{name,exact:true}).click()
  await click('Действия с перепиской')
  await click('Отключить Горизонт')
  await click('Отключить и вернуться в чат')
  await page.waitForURL(origin+'/app/chat',{waitUntil:'commit'})
  await page.goto(url)
  await page.getByText('Включить Горизонт').click()
  await feed.getByText(/Synthetic local response/).first().waitFor()
  assert.equal(await feed.locator(':scope > [role="group"]').count(),2)
  assert.equal(posts,1)
  assert.deepEqual(errors,[])
  console.log('Unified Gateway: enrollment, reload, single send, single answer, isolated history, disable and re-enable OK')
} finally { await browser.close() }
