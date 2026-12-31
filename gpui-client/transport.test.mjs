import test from 'node:test'
import assert from 'node:assert/strict'
import {setImmediate as tick, setTimeout as wait} from 'node:timers/promises'
import {connect} from './web/transport.js'

const id = '545e1ac1-bd3e-4e16-9bfc-686a2b258392'
const base = `/api/chat/sessions/${id}`
const view = {type:'snapshot', session_id:id, revision:1, busy:true, run_id:'run-a',
  messages:[{role:'user',parts:[{type:'text',text:'Hi'}, {type:'dynamic-tool',text:'hidden'}]}],
  live:{current:{text:'Hello'}}, queued:[{text:'Next'}]}

function gateway(t, overrides = {}) {
  const storage = new Map()
  const previous = Object.getOwnPropertyDescriptor(globalThis, 'sessionStorage')
  Object.defineProperty(globalThis, 'sessionStorage', {configurable:true, value:{
    getItem:key=>storage.get(key), setItem:(key,value)=>storage.set(key,value), removeItem:key=>storage.delete(key),
  }})
  t.after(() => {
    if (previous) Object.defineProperty(globalThis, 'sessionStorage', previous)
    else delete globalThis.sessionStorage
  })
  const g = {states:[], requests:[], posts:[], streams:[], storage, view, owner:true,
    session:{id,subagent:false,webhook:null}, ...overrides}
  t.mock.method(globalThis, 'fetch', async (path, options) => {
    g.requests.push({path,options})
    if (path === '/api/profile') return Response.json({owner:g.owner})
    if (path === `${base}/runs/${g.expected}/stop` && options.method === 'POST') return new Response(null,{status:202})
    if (path === base) return Response.json(g.session)
    if (path === `${base}/run`) return Response.json(g.view)
    if (path === `${base}/events`) return new Response(new ReadableStream({start(controller) {
      g.streams.push(controller)
      options.signal.addEventListener('abort', () => controller.error(new Error("aborted")), {once:true})
    }}))
    if (path === '/api/chat/send') {
      const body = JSON.parse(options.body)
      g.posts.push(body)
      if (g.posts.length === 1) throw new TypeError('ack lost')
      return Response.json({request_id:body.request_id,status:'Queued'})
    }
    if (path === `${base}/requests/${g.posts[0]?.request_id}`) {
      return g.saved ? Response.json({request_id:g.posts[0].request_id,status:'Running'}) : new Response(null,{status:404})
    }
    throw new Error(`Unexpected ${path}`)
  })
  g.open = async () => {
    g.client = connect(id, state => g.states.push(state))
    t.after(g.client.close)
    await tick()
  }
  g.push = async patch => {
    const bytes = new TextEncoder().encode(`: heartbeat\r\n\r\ndata: ${JSON.stringify({...view,...patch})}\r\n\r\n`)
    for (const byte of bytes) g.streams.at(-1).enqueue(Uint8Array.of(byte))
    await tick()
  }
  return g
}

test('same origin, complete snapshots, stale frames, refresh and passive close', async t => {
  const g = gateway(t)
  await g.open()
  assert.deepEqual(g.states.at(-1), {stopTarget:undefined,messages:[{user:true,text:'Hi'},{user:false,text:'Hello'},{user:true,text:'Next'}],running:true,error:'',connected:true})
  await g.push({revision:2,live:{current:{text:'Hello 🌍'}}})
  await g.push({revision:1})
  assert.equal(g.states.at(-1).messages[1].text, 'Hello 🌍')
  assert.equal(await g.client.stop(), false)
  g.view = {...view, revision:3, busy:false,live:null,queued:[]}
  await g.client.refresh()
  assert.equal(g.states.at(-1).running,false)
  assert.equal(g.states.at(-1).messages.length,1)
  g.client.close()
  const count = g.states.length
  await tick()
  assert.equal(g.states.length,count)
  for (const {path,options} of g.requests) {
    assert.equal(options.credentials,'same-origin')
    assert.equal(options.mode,'same-origin')
    assert.equal(options.redirect,'error')
    assert.ok(!path.endsWith('/stop'))
  }
})

test('reject selectors, non-owner, webhook, subagent and mismatched session', async t => {
  const g = gateway(t, {owner:false})
  assert.throws(()=>connect('telegram:42',()=>{}))
  await g.open()
  assert.equal(g.requests.length,1)
  g.owner = true
  for (const session of [{id,subagent:true},{id,subagent:false,webhook:{}},{id:'other',subagent:false}]) {
    g.session = session
    await g.client.refresh()
    assert.equal(await g.client.send('test'),false)
  }
  assert.equal(g.streams.length,0)
  assert.equal(g.posts.length,0)
})

test('lost acknowledgement reconciles by request ID without replay', async t => {
  const g = gateway(t,{saved:true})
  await g.open()
  const first = g.client.send('one')
  assert.equal(await g.client.send('one'),false)
  assert.equal(await first,true)
  assert.equal(g.posts.length,1)
  assert.equal(g.storage.size,0)
  assert.equal(g.posts[0].id,id)
  assert.equal(g.posts[0].text,'one')
  assert.match(g.posts[0].request_id,/^[a-f0-9-]{36}$/)
})

test('404 is ambiguous; reload and explicit retry reuse the original operation', async t => {
  const g = gateway(t)
  await g.open()
  assert.equal(await g.client.send('one'),false)
  assert.match(g.states.at(-1).error,/uncertain/)
  g.client.close()
  await g.open()
  assert.equal(await g.client.send('changed'),false)
  assert.equal(g.posts.length,1)
  assert.equal(await g.client.send('one'),true)
  assert.deepEqual(g.posts[1],g.posts[0])
  assert.equal(g.storage.size,0)
})

test('disconnect reloads canonical history and resubscribes without commands', async t => {
  const g = gateway(t)
  await g.open()
  g.streams[0].error(new Error('offline'))
  await tick()
  assert.equal(g.states.at(-1).connected,false)
  g.view = {...view,revision:5,busy:false}
  await wait(600)
  assert.equal(g.streams.length,2)
  assert.equal(g.states.at(-1).connected,true)
  assert.equal(g.states.at(-1).running,false)
  assert.equal(g.posts.length,0)
})

test('owner revocation clears history and prevents further submissions', async t => {
  const g = gateway(t)
  await g.open()
  g.owner = false
  await g.client.refresh()
  assert.deepEqual(g.states.at(-1).messages, [])
  assert.equal(g.states.at(-1).connected, false)
  assert.equal(await g.client.send('one'), false)
  assert.equal(g.posts.length, 0)
})

test('stop only targets the displayed run, never a successor',async t=>{
 const run=crypto.randomUUID()
 const g=gateway(t,{view:{...view,run_id:run}})
 await g.open()
 assert.equal(g.states.at(-1).stopTarget,run)
 g.expected=crypto.randomUUID()
 await g.push({revision:2,run_id:g.expected})
 assert.equal(await g.client.stop(run),false)
 assert.ok(!g.requests.some(r=>r.path.endsWith('/stop')))
 assert.equal(await g.client.stop(g.states.at(-1).stopTarget),true)
})
