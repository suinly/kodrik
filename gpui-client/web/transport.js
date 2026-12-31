// The preview accepts only explicit canonical web IDs, never legacy channel selectors.
export const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/
const stopError = 'Не удалось остановить ответ.'
const uncertain = 'Delivery uncertain. Retry the original text to check its request ID.'

export async function request(path, options = {}) {
  const response = await fetch(path, {
    mode: 'same-origin', credentials: 'same-origin', redirect: 'error', cache: 'no-store',
    signal: AbortSignal.timeout(15000), ...options,
  })
  if (!response.ok) throw Object.assign(new Error(`Gateway returned HTTP ${response.status}`), {status: response.status})
  return response
}

async function json(path, signal) {
  const response = await request(path, signal ? {signal: AbortSignal.any([signal, AbortSignal.timeout(15000)])} : {})
  return response.json()
}

export async function listPreviewSessions() {
  const profile = await json('/api/profile')
  if (profile.owner !== true) throw Object.assign(new Error('Owner required'), {status:403})
  const sessions = await json('/api/chat/sessions?limit=100')
  return sessions.filter(row => typeof row.id === 'string' && uuid.test(row.id) && row.subagent === false && row.webhook == null)
}

function project(view) {
  const rows = []
  function add(user, text) {
    if (typeof text === 'string' && text.trim()) rows.push({user, text})
  }
  for (const {role, parts} of view.messages) {
    if (role === 'user' || role === 'assistant') {
      add(role === 'user', parts.filter(p => p.type === 'text').map(p => p.text).join('\n\n'))
    }
  }
  add(false, view.live?.current?.text)
  for (const item of view.queued ?? []) add(true, item.text)
  return rows
}

export async function watch(path, parent, apply, headers = {}) {
  // The gateway sends a keepalive every 10 seconds, even on idle sessions.
  const idle = new AbortController()
  const signal = AbortSignal.any([parent, idle.signal])
  let timer
  function heartbeat() {
    clearTimeout(timer)
    timer = setTimeout(() => idle.abort(new Error('Stream timed out')), 35000)
  }
  heartbeat()
  try { await readEvents(path, signal, apply, heartbeat, headers) }
  finally { clearTimeout(timer) }
}

async function readEvents(path, signal, apply, heartbeat, headers) {
  const response = await request(path, {signal, headers: {...headers, Accept: 'text/event-stream'}})
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader()
  let buffer = ''
  try {
    while (!signal.aborted) {
      const {value, done} = await reader.read()
      if (done) throw new Error('Stream disconnected')
      heartbeat()
      buffer += value
      const frames = buffer.split(/\r?\n\r?\n/)
      buffer = frames.pop()
      for (const frame of frames) {
        const data = frame.split(/\r?\n/).filter(s => s.startsWith('data:')).map(s => s.slice(5)).join('\n')
        if (data) apply(JSON.parse(data))
      }
    }
  } finally {
    await reader.cancel().catch(() => {})
  }
}

export function connect(sessionId, onState) {
  if (typeof sessionId !== 'string' || !uuid.test(sessionId)) throw new TypeError('Expected an explicit web session UUID')
  const base = `/api/chat/sessions/${sessionId}`
  const key = `horizon:pending:${sessionId}`
  let storageError = false
  let pending, observer, timer, closed = false, sending = false, delay = 500
  let target, stopping
  let messages = [], connected = false, running = false, revision = -1
  let transportError = '', actionError = '', runError = ''
  try {
    pending = JSON.parse(globalThis.sessionStorage?.getItem(key) ?? 'null')
  } catch { storageError = true; actionError = 'Cannot read pending request' }

  function emit() {
    if (!closed) onState({stopTarget: connected && target !== stopping ? target : undefined, messages: messages.map(m => ({...m})), running, connected,
      error: transportError || actionError || (pending && !sending ? uncertain : '') || runError})
  }

  function denied(error) {
    if (![401, 403, 404].includes(error.status)) return false
    observer?.abort()
    clearTimeout(timer)
    messages = []
    running = connected = false
    transportError = 'Sign in as the owner and check the web session ID.'
    emit()
    return true
  }

  // Every subscription starts with a full snapshot. Never append deltas or resume
  // a paused work queue merely because the HTTP observer disconnected.
  async function refresh() {
    if (closed) return
    clearTimeout(timer)
    observer?.abort()
    observer = new AbortController()
    const {signal} = observer
    function apply(view) {
      if (signal.aborted) return
      if (view.type !== 'snapshot' || view.session_id !== sessionId || !Number.isSafeInteger(view.revision)) {
        throw new Error('Invalid session snapshot')
      }
      if (view.revision < revision) return
      messages = project(view)
      revision = view.revision
      running = view.busy === true
      const next = running && !view.cancel_requested && uuid.test(view.run_id) ? view.run_id : undefined
      if (target !== next && actionError === stopError) actionError = ''
      target = next
      runError = String(view.blocked_reason || view.phase?.Failed?.reason || '')
      connected = true
      transportError = ''
      emit()
    }
    function failed(error) {
      if (signal.aborted || denied(error)) return
      connected = false
      transportError = `${error.message}. Reconnecting…`
      timer = setTimeout(refresh, delay)
      delay = Math.min(delay * 2, 15000)
      emit()
    }
    try {
      const profile = await json('/api/profile', signal)
      if (signal.aborted) return
      if (profile.owner !== true) return denied({status: 403})
      const session = await json(base, signal)
      if (signal.aborted) return
      if (session.id !== sessionId || session.subagent !== false || session.webhook != null) return denied({status: 403})
      apply(await json(`${base}/run`, signal))
      if (!signal.aborted) void watch(`${base}/events`, signal, view => {
        apply(view)
        delay = 500
      }).catch(failed)
    } catch (error) { failed(error) }
  }

  function confirm(record) {
    if (record.request_id !== pending.id || !['Queued','Running','Done','Cancelled','Unanswered'].includes(record.status)) {
      throw new Error('Invalid acknowledgement')
    }
    globalThis.sessionStorage?.removeItem(key)
    pending = null
    actionError = record.blocked_reason || (['Cancelled','Unanswered'].includes(record.status) ? record.status : '')
    return true
  }

  async function check() {
    try { return confirm(await json(`${base}/requests/${pending.id}`)) }
    catch (error) {
      if (error.status === 404) return false // Not proof of rejection: admission may still be in flight.
      throw error
    }
  }

  async function send(text) {
    if (closed || storageError || sending || typeof text !== 'string' || !text.trim()) return false
    if (!connected) { actionError = 'Reconnect before sending.'; emit(); return false }
    sending = true
    actionError = ''
    try {
      // Keep only an ID and digest across tab reloads, not the user's draft.
      const bytes = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))
      const digest = Array.from(new Uint8Array(bytes)).join('.')
      if (closed) return false
      if (pending) {
        if (!uuid.test(pending.id) || pending.digest !== digest) throw new Error(uncertain)
        if (await check()) return true
      }
      if (closed || !connected) return false
      const retry = !!pending
      pending ??= {id: crypto.randomUUID(), digest}
      globalThis.sessionStorage?.setItem(key, JSON.stringify(pending))
      // Observer refresh/close must not abort an already submitted operation.
      try {
        const response = await request('/api/chat/send', {
          method: 'POST', headers: {'Content-Type': 'application/json'},
          body: JSON.stringify({id: sessionId, request_id: pending.id, text}),
        })
        return confirm(await response.json())
      } catch (error) {
        if ([400,401,403,404,409,413,429].includes(error.status)) {
          if (!retry) {
            globalThis.sessionStorage?.removeItem(key)
            pending = null
          }
          throw error
        }
        return !closed && await check()
      }
    } catch (error) {
      if (!denied(error)) actionError = pending ? uncertain : error.message
      return false
    } finally {
      sending = false
      emit()
      if (connected && !pending) void refresh()
    }
  }

  async function stop(id) {
    if (!id || closed || !connected || id !== target || stopping) return false
    stopping = id
    emit()
    try {
      await request(`${base}/runs/${id}/stop`, {method:'POST'})
      return true
    } catch (error) {
      if (id === target && error.status !== 409) actionError = stopError
      return false
    } finally {
      stopping = undefined
      await refresh()
    }
  }

  function close() {
    closed = true
    clearTimeout(timer)
    observer?.abort()
  }

  void refresh()
  return {send, stop, close, refresh}
}
