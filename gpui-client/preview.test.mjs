import {test} from 'node:test'
import assert from 'node:assert/strict'
import {createServer} from 'node:http'
import {once} from 'node:events'
import {openPreview} from './preview.mjs'

test('login redirect, owner selection, real WASM reload and guest denial', async t => {
  const id = '12345678-1234-1234-1234-123456789012'
  const row = {id, title:'Example', subagent:false, webhook:null}
  let signedIn = false, owner = true, lists = 0
  const writes = []
  const server = createServer((req,res) => {
    const url = new URL(req.url,'http://localhost')
    const json = data => res.end(JSON.stringify(data))
    if (req.method !== 'GET') writes.push(req.method)
    switch (url.pathname) {
      case '/auth/login':
        signedIn = true
        res.writeHead(303,{Location:url.searchParams.get('return_to')})
        return res.end()
      case '/app/chat': return res.end('Web Chat')
      case '/api/profile':
        res.statusCode = signedIn ? 200 : 401
        return json({owner})
      case '/api/chat/sessions':
        lists++
        return json([row,{...row,id:'-'.repeat(36)},{...row,subagent:true},{...row,webhook:{}}])
      case `/api/chat/sessions/${id}`: return json(row)
      case `/api/chat/sessions/${id}/events`: return
      case `/api/chat/sessions/${id}/run`:
        return json({type:'snapshot',session_id:id,revision:1,busy:false,
          messages:[{role:'assistant',parts:[{type:'text',text:'Loaded'}]}]})
      default: res.writeHead(404); res.end('Not found')
    }
  }).listen(0,'127.0.0.1')
  t.after(()=>server.close())
  await once(server,'listening')
  const origin = `http://127.0.0.1:${server.address().port}`
  const page = await openPreview(origin,true)
  t.after(()=>page.context().browser().close())
  page.setDefaultTimeout(12000)
  await page.getByText('Example',{exact:true}).waitFor()
  assert.equal(await page.locator('a').count(),1)
  await page.locator('a').click()
  for (const reload of [false,true]) {
    if (reload) await page.reload()
    await page.locator('article').getByText('Loaded').waitFor()
    assert.equal(await page.locator('article').innerText(),'Loaded')
  }
  owner = false
  await page.goto(origin+'/__horizon/')
  await page.getByText(/Требуется вход владельца/).waitFor()
  assert.equal(await page.locator('a,article').count(),0)
  assert.equal(lists,1)
  assert.deepEqual(writes,[])
})
