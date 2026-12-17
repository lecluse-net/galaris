// Compare the exact multiset of admitted deliveries, including after denied,
// stale and repeated requests. The settings journey leaves Dream paused.
import assert from 'node:assert/strict'
import { createServer } from 'node:net'
import { createInterface } from 'node:readline'
import { setTimeout as sleep } from 'node:timers/promises'

export async function commands(context) {
  const { request, publish, rule, history } = context
  async function watch(sources) {
    const rules = Object.entries(sources).flatMap(([source, names]) =>
      names.map(event => rule('commands.' + event, event, 'normal', 'refresh_dream', source)))
    const revision = (await publish(rules)).revision
    return async (duplicates = {}) => {
      const { items, total } = await request(history + '?page_size=500')
      assert.equal(items.length, total)
      const rows = items.filter(row => row.ruleset_id === revision)
      assert.ok(rows.every(row => row.status === 'pending' && row.attempts === 0 && !row.suspended))
      const actual = rows.map(row => row.event_type).sort()
      assert.deepEqual(actual, rules.flatMap(r => Array(duplicates[r.event] ?? 1).fill(r.event)).sort())
      console.log('Verified command deliveries:', [...new Set(actual)].join(' '))
      return rows
    }
  }
  let failed = false
  for (const journey of [runtimeSettings, agenda, projects, accounts, connections, services, definitions,
    nativeDefinitions, memory, lab, titles, classification, topics, attachments, skills, chat]) {
    try { await journey(context, watch) }
    catch (error) {
      failed = true
      console.error('Failed scenario', journey.name, error)
    }
  }
  await publish([])
  assert.ok(!failed, 'Business command verification failed')
}

async function runtimeSettings({ request, publish, rule, history, witness }) {
  const put = (name, value, options = {}) =>
    request('params/' + name, { value }, { method: 'PUT', ...options })
  const scheduler = 'DREAM_ENABLED'
  const delay = 'WEB_PUSH_DELAY_SECONDS'
  const subject = 'WEB_PUSH_VAPID_SUBJECT'
  const address = 'mailto:service@example.invalid'
  const names = ['dream.enabled', 'dream.disabled', 'settings.push_changed']
  const { revision } = await publish(names.map(event =>
    rule('commands.' + event, event, 'normal', 'refresh_dream', 'params')))
  async function check(expected, paused) {
    let rows
    for (let attempt = 0; attempt < 120; attempt++) {
      const { items } = await request(history)
      rows = items.filter(row => row.ruleset_id === revision)
      assert.deepEqual(rows.map(row => row.event_type).sort(), [...expected].sort())
      assert.ok(!JSON.stringify(rows).includes(address))
      if (paused || rows.every(row => row.status === 'success')) break
      await sleep(100)
    }
    assert.ok(rows.every(row => row.status === (paused ? 'pending' : 'success')
      && row.attempts === (paused ? 0 : 1)))
  }
  try {
    await put(scheduler, 'true', { actor: witness, status: 403 })
    await put(scheduler, 'sometimes', { status: 422 })
    await put(scheduler, 'false')
    await put(delay, '3.0')
    await put(subject, address, { actor: witness, status: 403 })
    await put(subject, 'invalid', { status: 422 })
    await check([], true)
    await put(delay, '5')
    await put(delay, '5.0')
    await put(subject, address)
    await put(subject, ' ' + address + ' ')
    const expected = ['settings.push_changed', 'settings.push_changed']
    await check(expected, true)
    await put(scheduler, 'on')
    await put(scheduler, 'true')
    expected.push('dream.enabled')
    await check(expected, false)
    await put(scheduler, 'false')
    await put(scheduler, 'off')
    const { items } = await request(history)
    const held = items.filter(row => row.ruleset_id === revision && row.event_type === 'dream.disabled')
    assert.equal(held.length, 1)
    assert.equal(held[0].status, 'pending')
    assert.equal(held[0].attempts, 0)
    // Restoring the default re-enables the scheduler and drains the paused branch.
    await put(scheduler, null)
    await check([...expected, 'dream.disabled', 'dream.enabled'], false)
    console.log('Verified command deliveries:', names.join(' '))
  } finally {
    await publish([])
    await put(scheduler, 'false')
  }
}

async function connections({ request, publish, rule, engine, agent, witness }, watch) {
  const check = await watch({ connection: ['connection.created', 'connection.updated',
    'connection.parameters_updated', 'connection.parameter_set'] })
  const input = { agent_id: agent, service_id: engine, params: { login: 'synthetic' } }
  await request('connections', input, { actor: witness, status: 403 })
  const created = await request('connections', input, { status: 201 })
  const path = 'connections/' + created.id
  const saved = await request(path, { active: !created.active }, { method: 'PATCH' })
  assert.equal(saved.active, !created.active)
  await request(path, { active: saved.active }, { method: 'PATCH' })
  await request(path, { params: input.params }, { method: 'PATCH' })
  const patch = { method: 'PATCH' }
  const login = path + '/params/login'
  const value = { param_value: 'revised-login' }
  await request(login, value, { ...patch, actor: witness, status: 403 })
  const repeated = await Promise.all([request(login, value, patch), request(login, value, patch)])
  assert.deepEqual(repeated[0], repeated[1])
  assert.equal(repeated[0].param_value, value.param_value)
  await request(path + '/params', {
    connection_id: created.id, param_name: 'login', ...value,
  }, { status: 201 })
  const password = 'synthetic-connection-secret'
  const batch = { login: 'batch-login', password }
  for (const secret of [password, password, '********']) {
    const result = await request(path + '/params/bulk', {
      connection_id: created.id, params: { ...batch, password: secret },
    }, { status: 201 })
    assert.equal(result.find(row => row.param_name === 'password').param_value, null)
    assert.ok(!JSON.stringify(result).includes(password))
  }
  const replacement = { ...batch, password: 'synthetic-replacement' }
  for (const params of [batch, replacement, replacement]) await request(path, { params }, patch)
  const rows = await check({ 'connection.updated': 2, 'connection.parameters_updated': 2 })
  for (const secret of [batch.login, password, replacement.password]) {
    assert.ok(!JSON.stringify(rows).includes(secret))
  }
  await publish([rule('commands.reject', 'connection.parameter_set', 'normal', 'refresh_dream', 'connection')])
  await request(login, value, { ...patch, status: 500 })
  assert.equal((await request(login)).param_value, batch.login)
  const deleted = await watch({ connection: ['connection.parameter_removed', 'connection.deleted'] })
  const remove = { method: 'DELETE', status: 204 }
  await request(login, undefined, remove)
  await request(login, undefined, { ...remove, status: 404 })
  await request(path, undefined, remove)
  await deleted()
}

async function services({ request, witness }, watch) {
  const check = await watch({ services: ['service.created', 'service.updated', 'service.global_parameters_changed'] })
  const input = {
    code: 'synthetic-replay', label: 'Synthetic account', description: 'Initial description',
    connection_schema: { params: { login: { type: 'string' }, password: { type: 'password' } } },
  }
  const item = await request('services', input, { status: 201 })
  const path = 'services/' + item.id
  const edit = { description: 'Updated description' }
  await request(path, edit, { method: 'PUT', actor: witness, status: 403 })
  for (let i = 0; i < 2; i++) {
    assert.equal((await request(path, edit, { method: 'PUT' })).description, edit.description)
  }
  const globals = path + '/global-params'
  const save = (params, options = {}) => request(globals, { params }, { method: 'PUT', ...options })
  const password = 'synthetic-service-secret'
  await save({ password: { value: password } }, { actor: witness, status: 403 })
  await save({ password: { value: '********' } }, { status: 422 })
  for (const [value, forced] of [[password, false], [password, false], ['********', false],
    ['********', true], [password, true]]) {
    const saved = await save({ password: { value, forced } })
    assert.deepEqual(saved.params.password, { value: null, configured: true, secret: true, forced })
  }
  for (let i = 0; i < 2; i++) {
    const cleared = await save({ password: { clear: true } })
    assert.equal(cleared.params.password.configured, false)
  }
  const rows = await check({ 'service.global_parameters_changed': 3 })
  assert.ok(!JSON.stringify(rows).includes(password))
}

async function chat({ request, agent, witness, publish, rule }, watch) {
  const check = await watch({ chat: ['chat.room.created', 'chat.room.renamed', 'chat.room.updated',
    'chat.room.muted', 'chat.room.unmuted', 'chat.room.archived', 'chat.room.unarchived'] })
  const payload = { agent_id: agent, label: 'Synthetic review' }
  await request('chat/rooms', payload, { actor: witness, status: 403 })
  const room = await request('chat/rooms', payload, { status: 201 })
  const path = 'chat/rooms/' + room.id
  const patch = { method: 'PATCH' }
  const preferences = { label: 'Private synthetic conversation', show_last_message: false }
  await request(path, preferences, { ...patch, actor: witness, status: 403 })
  await request(path, { ...preferences, label: ' ' }, { ...patch, status: 422 })
  await request(path, { label: room.label, show_last_message: true }, patch)
  const updated = await Promise.all([request(path, preferences, patch), request(path, preferences, patch)])
  for (const result of updated) {
    assert.equal(result.label, preferences.label)
    assert.equal(result.show_last_message, false)
  }
  for (const active of [true, true, false, false]) {
    await request(path + '/mute', { muted: active })
    const saved = await request(path + '/archive', { archived: active }, patch)
    assert.equal(saved.archived, active)
    assert.equal(saved.muted, active)
  }
  const rows = await check()
  assert.ok(!JSON.stringify(rows).includes(preferences.label))
  await publish([rule('commands.reject', 'chat.room.muted', 'normal', 'refresh_dream', 'chat')])
  await request(path + '/mute', { muted: true }, { status: 500 })
  assert.equal((await request(path)).muted, false)
}

async function attachments({ request, owner, publish, rule }, watch) {
  const page = await request('documents', { owner_kind: 'user', owner_id: owner.id,
    title: 'Synthetic attachment' }, { status: 201 })
  const path = 'documents/' + page.id + '/attachments'
  const file = new FormData()
  file.set('file', new Blob(['Synthetic notes.'], { type: 'text/plain' }), 'notes.txt')
  await publish([rule('commands.reject', 'document.attachment_added', 'normal', 'refresh_dream', 'document')])
  await request(path, file, { status: 500 })
  assert.deepEqual(await request(path), [])
  const check = await watch({ document: ['document.attachment_added', 'document.attachment_removed'] })
  const attachment = await request(path, file, { status: 201 })
  assert.deepEqual((await request(path)).map(row => row.id), [attachment.id])
  const address = path + '/' + attachment.id
  await request(address, undefined, { method: 'DELETE', status: 204 })
  await request(address, undefined, { method: 'DELETE', status: 404 })
  assert.deepEqual(await request(path), [])
  await check()
}

async function skills({ request, agent, witness }, watch) {
  const check = await watch({ skill: [
    'skill.imported', 'skill.enabled', 'skill.disabled', 'skill.category_changed',
    'skill.category.permission_changed', 'skill.rescan_completed',
  ] })
  const upload = new FormData()
  upload.set('file', new Blob(['---\nname: synthetic-probe\ndescription: Synthetic upload\n---\n']), 'SKILL.md')
  const { skill, created } = await request('skills/import', upload)
  assert.equal(created, true)
  await request('skills/import', upload, { status: 409 })
  const path = 'skills/' + skill.id
  const put = { method: 'PUT' }
  let current = skill
  for (const enabled of [!skill.enabled, !skill.enabled, skill.enabled]) {
    current = await request(path + '/enabled', { enabled, expected_revision: current.revision }, put)
    assert.equal(current.enabled, enabled)
  }
  const { category } = await request('skills/categories', { label: 'Synthetic probe' }, { status: 201 })
  for (let i = 0; i < 2; i++) {
    await request(path + '/category', { category_id: category.id }, put)
    await request('skills/categories/' + category.id + '/authorization/agents/' + agent, { state: 'disabled' }, put)
  }
  await request('skills/rescan', {}, { actor: witness, status: 403 })
  await request('skills/rescan', {})
  await check()
}

async function classification({ request, owner }, watch) {
  const check = await watch({ document: [
    'document.created', 'document.icon_changed', 'document.tag_added', 'document.tag_removed',
    'document.folder_changed', 'document.parent_changed', 'folder.icon_changed',
  ] })
  const create = title => request('documents', { owner_kind: 'user', owner_id: owner.id, title }, { status: 201 })
  const parent = await create('Synthetic collection')
  const child = await create('Synthetic page')
  const path = 'documents/' + child.id
  const name = 'Synthetic archive'
  const folder = await request('documents/tags', { name })
  const put = { method: 'PUT' }
  for (let i = 0; i < 2; i++) {
    await request('documents/tags/' + folder.id, { name, icon: 'folder:green' }, put)
    await request(path + '/icon', { icon: 'emoji:1F680' }, put)
    await request(path + '/tags', { tag_id: folder.id }, { ...put, status: 204 })
  }
  await request(path + '/parent', { parent_document_id: parent.id }, { ...put, status: 204 })
  await request('documents/' + parent.id + '/parent', { parent_document_id: child.id }, { ...put, status: 422 })
  await check({ 'document.created': 2, 'document.folder_changed': 2 })
}

async function topics({ request, owner, witness, publish, rule }, watch) {
  const create = title => request('documents', { owner_kind: 'user', owner_id: owner.id, title }, { status: 201 })
  const first = await create('Synthetic classified notes')
  const second = await create('Synthetic classified letter')
  const topic = title => request('topics', { title }, { status: 201 })
  const source = await topic('Synthetic source topic')
  const target = await topic('Synthetic target topic')
  const path = 'topics/resources/document/' + first.id
  const put = { method: 'PUT' }
  const assign = { expected_topic_id: null, topic_id: source.id, expected_lock_version: first.lock_version }
  await publish([rule('commands.reject', 'topic.item_added', 'normal', 'refresh_dream', 'topic')])
  await request(path, assign, { ...put, status: 500 })
  const check = await watch({
    document: ['document.topic_changed', 'document.topic_removed'],
    topic: ['topic.item_added', 'topic.item_removed'],
  })
  await request(path, assign, { ...put, actor: witness, status: 403 })
  const attached = await request(path, assign, put)
  await request(path, assign, { ...put, status: 409 })
  const repeated = await request(path, { ...assign, expected_topic_id: source.id,
    expected_lock_version: attached.lock_version }, put)
  const batch = 'topics/documents/classification-batch'
  const a = { id: first.id, expected_topic_id: source.id, topic_id: target.id,
    expected_lock_version: repeated.lock_version }
  const b = { id: second.id, expected_topic_id: null, topic_id: target.id,
    expected_lock_version: second.lock_version }
  await request(batch, { documents: [a, { ...b, expected_topic_id: source.id }] }, { status: 409 })
  await request(batch, { documents: [a, b] }, { status: 204 })
  const remove = ({ id, expected_lock_version }) => ({ id, expected_topic_id: target.id, topic_id: null,
    expected_lock_version: expected_lock_version + 1 })
  await request(batch, { documents: [remove(a), remove(b)] }, { status: 204 })
  await check({ 'document.topic_changed': 3, 'document.topic_removed': 2, 'topic.item_added': 3, 'topic.item_removed': 3 })
}

async function titles({ request, witness }, watch) {
  const check = await watch({ agent: ['agent.title.created', 'agent.title.updated', 'agent.title.deleted'] })
  const payload = { label: 'Synthetic reviewer', gender: 'F' }
  await request('agents/titles', payload, { actor: witness, status: 403 })
  const title = await request('agents/titles', payload, { status: 201 })
  const address = 'agents/titles/' + title.id
  const next = { ...payload, label: 'Synthetic editor' }
  assert.equal((await request(address, next, { method: 'PUT' })).label, next.label)
  await request(address, undefined, { method: 'DELETE', status: 204 })
  await request(address, undefined, { method: 'DELETE', status: 404 })
  await check()
}

async function memory({ request, agent, witness }, watch) {
  const check = await watch({
    memory: ['memory.item.created', 'memory.item.updated', 'memory.item.forgotten'],
    dream: ['dream.manual_requested', 'dream.run.started', 'dream.run.claimed'],
  })
  const path = 'memory/items'
  const input = { owner_agent_id: agent, media_type: 'text/html', node_kind: 'memory',
    payload: { text: '<p>Review the synthetic agenda.</p>' } }
  const created = await request(path, input, { status: 201 })
  assert.equal((await request(path, input, { status: 201 })).id, created.id)
  const address = path + '/' + created.id + '?actor_agent_id=' + agent
  const put = { method: 'PUT' }
  const change = { expected_revision: created.revision, payload: { text: '<p>Review the revised agenda.</p>' } }
  const updated = await request(address, change, put)
  await request(address, change, { ...put, status: 409 })
  const same = await request(address, { ...change, expected_revision: updated.revision }, put)
  assert.equal(same.revision, updated.revision)
  const action = 'dream/memory/' + created.id + '/actions/'
  const findings = action + 'findings?agent_id=' + agent
  await request(findings, undefined, { method: 'POST', actor: witness, status: 403 })
  await request(action + 'structure?agent_id=' + agent, undefined, { method: 'POST', status: 422 })
  const receipt = await request(findings, undefined, { method: 'POST' })
  assert.equal((await request(address, undefined, { method: 'DELETE' })).memory_id, created.id)
  const rows = await check({ 'dream.run.started': 0, 'dream.run.claimed': 0 })
  const manual = rows.find(row => row.event_type === 'dream.manual_requested')
  assert.equal(manual.dream_receipt_id, receipt.receipt_id)
  const detail = 'dream/receipts/' + manual.dream_receipt_id
  await request(detail, undefined, { actor: witness, status: 403 })
  const stored = await request(detail)
  assert.equal(stored.mechanism_key, 'manual.memory.findings')
  assert.equal(stored.status, 'success')
  const trace = 'dream/events/trace?receipt_id=' + receipt.receipt_id
  await request(trace, undefined, { actor: witness, status: 403 })
  const related = await request(trace)
  assert.equal(related.total, 1)
  assert.equal(related.items[0].id, manual.id)
  assert.deepEqual(related.items[0].original, { source: 'dream', actions: ['refresh_dream'], connection_id: null })
  assert.ok(!JSON.stringify(related).includes(created.id))
  const errors = await request(trace + '&errors_only=true')
  assert.equal(errors.total, 0)
  await request(trace + '&occurrence_id=' + manual.occurrence_id, undefined, { status: 422 })
}

async function lab({ request }, watch) {
  const check = await watch({ lab: [
    'lab.dataset_created', 'lab.dataset_updated', 'lab.dataset_deleted',
    'lab.case_added', 'lab.case_updated', 'lab.case_removed',
  ] })
  const root = 'evaluation/dispatcher/'
  const created = await request(root + 'datasets', { name: 'Example' }, { status: 201 })
  const path = root + 'datasets/' + created.id
  const patch = { method: 'PATCH' }
  const change = { name: 'Revised example', revision: created.revision }
  const updated = await request(path, change, patch)
  await request(path, change, { ...patch, status: 409 })
  const same = await request(path, { ...change, revision: updated.revision }, patch)
  assert.equal(same.revision, updated.revision)
  const item = await request(path + '/cases', { name: 'Example request' }, { status: 201 })
  const address = root + 'cases/' + item.id
  const payload = { revision: item.revision, input_data: { variable_value: 'Synthetic request' },
    expected_output: { route: 'PLAN', effort: 'standard' } }
  await request(address, payload, patch)
  await request(address, payload, { ...patch, status: 409 })
  const remove = { method: 'DELETE', status: 204 }
  await request(address, undefined, remove)
  await request(path, undefined, remove)
  await check()
}

// This peer exists only on the internal test network. Keep the synthetic
// invitation in memory and never include it in a test report.
async function accounts({ request }, watch) {
  const check = await watch({ user: [
    'user.created', 'user.updated', 'user.activated', 'user.deactivated', 'user.deleted',
    'user.avatar_changed', 'user.avatar_removed', 'user.preferences_changed',
    'invitation.created', 'invitation.accepted',
  ] })
  const { access_token } = await request('auth/login-json', {
    email: 'event-probe-1@example.invalid', password: 'Synthetic-E23!',
  })
  const actor = { token: access_token }
  const avatar = new FormData()
  const pixel = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAusB9Y9Z05sAAAAASUVORK5CYII=', 'base64')
  avatar.set('file', new Blob([pixel], { type: 'image/png' }), 'pixel.png')
  assert.ok((await request('auth/me/avatar', avatar, { actor })).avatar_url)
  for (let i = 0; i < 2; i++) {
    assert.equal((await request('auth/me/avatar', undefined, { actor, method: 'DELETE' })).avatar_url, null)
  }
  const messages = []
  const smtp = createServer(socket => {
    socket.setTimeout(10000, () => socket.destroy())
    socket.write('220 synthetic ready\r\n')
    let data
    createInterface({ input: socket, crlfDelay: Infinity }).on('line', line => {
      if (data && line !== '.') return data.push(line)
      if (data) {
        messages.push(Buffer.from(data.slice(data.indexOf('') + 1).join(''), 'base64').toString())
        data = undefined
      } else if (line === 'DATA') {
        data = []
        return socket.write('354 send message\r\n')
      } else if (line === 'QUIT') return socket.end('221 bye\r\n')
      socket.write('250 OK\r\n')
    })
  })
  await new Promise((resolve, reject) => smtp.once('error', reject).listen(2525, resolve))
  const invitation = { email: 'invited@example.invalid', language: 'en', invite: true }
  let user
  try {
    user = await request('auth/users', invitation, { actor, status: 201 })
    assert.equal(user.invitation_sent, true)
    assert.equal(messages.length, 1)
  } finally { smtp.close() }
  const token = messages[0].match(/invitation#([a-zA-Z0-9_-]{43})/)?.[1]
  assert.ok(token)
  const password = 'Synthetic-invite-54!'
  const accept = { token, password, password_confirmation: password }
  await request('auth/invitations/accept', accept, { status: 204 })
  await request('auth/invitations/accept', accept, { status: 400 })
  const path = 'auth/users/' + user.id
  for (const is_active of [false, true]) {
    const saved = await request(path, { is_active, language: 'fr' }, { actor, method: 'PUT' })
    assert.equal(saved.is_active, is_active)
  }
  await request(path, undefined, { actor, method: 'DELETE', status: 204 })
  await check({ 'user.updated': 2 })
}

async function agenda({ request, calendar, witness, agent }, watch) {
  const check = await watch({ calendar: [
    'calendar.disabled', 'calendar.enabled', 'calendar.updated', 'calendar.deleted',
    'calendar.event.recurrence_changed', 'calendar.occurrence.excluded',
    'calendar.action.created', 'calendar.action.updated',
  ] })
  const feed = 'calendars/' + calendar
  const put = { method: 'PUT' }
  await request(feed, { active: false }, { ...put, actor: witness, status: 403 })
  for (const active of [false, false, true]) {
    const saved = await request(feed, { active }, put)
    assert.equal(saved.active, active)
  }
  const event = await request(feed + '/events', {
    uid: 'synthetic-schedule', summary: 'Synthetic review', timezone: 'UTC',
    start: '2031-01-03T08:00:00Z', end: '2031-01-03T09:00:00Z',
  }, { status: 201 })
  const path = feed + '/events/' + event.event_id
  const action = { request_key: crypto.randomUUID(), instructions: 'Review the synthetic agenda.', active: false }
  const saved = await request(path + '/actions', action, { status: 201 })
  assert.deepEqual(await request(path + '/actions', action, { status: 201 }), saved)
  const changed = { instructions: 'Updated synthetic review.', active: false, expected_revision: saved.revision }
  await request(path + '/actions/' + saved.id, changed, put)
  await request(path + '/actions/' + saved.id, changed, { ...put, status: 409 })
  const repeated = await request(path, { rrule: 'FREQ=DAILY;COUNT=3', expected_revision: event.revision }, put)
  const query = 'calendars/events?' + new URLSearchParams({ agent_id: agent, calendar_ids: calendar,
    start: '2031-01-01T00:00:00Z', end: '2031-01-07T00:00:00Z' })
  const { items } = await request(query)
  assert.equal(items.length, 3)
  await request(path, { scope: 'occurrence', recurrence_key: items[1].recurrence_key,
    expected_revision: repeated.revision }, { method: 'DELETE' })
  const cancelled = (await request(query)).items.filter(item => item.status === 'CANCELLED')
  assert.deepEqual(cancelled.map(item => item.recurrence_key), [items[1].recurrence_key])
  await request(feed, undefined, { method: 'DELETE', status: 204 })
  await check({ 'calendar.updated': 2 })
}

async function definitions({ request, engine, agent, witness }, watch) {
  const check = await watch({ process: ['process.definition.created', 'process.definition.updated'] })
  const path = 'processes/definitions'
  const link = { agent_id: agent, service_id: engine, engine_process_id: 'synthetic-order',
    label: 'Synthetic order review' }
  await request(path, link, { actor: witness, status: 403 })
  const saved = await request(path, link, { status: 201 })
  const address = path + '/' + saved.id
  const next = { label: 'Updated review' }
  const updated = await request(address, next, { method: 'PUT' })
  assert.equal(updated.label, next.label)
  assert.deepEqual(await request(address, next, { method: 'PUT' }), updated)
  await check()
}

async function nativeDefinitions({ request, publish, rule, agent, witness }, watch) {
  const collection = 'processes/internal/definitions'
  const code = 'synthetic-order-review'
  const path = collection + '/' + code
  const graph = title => ({
    nodes: [{ id: 's', kind: 'start', title }, { id: 'e', kind: 'end' }],
    flows: [{ id: 'sequence', source: 's', target: 'e' }],
  })
  const initial = { agent_id: agent, code, title: 'Order review', graph: graph('Receive') }
  await publish([rule('commands.reject', 'process.definition.created', 'normal', 'refresh_dream', 'process')])
  await request(collection, initial, { status: 500 })
  // The rejected admission must release the code and roll back the initial revision.
  const check = await watch({ process: [
    'process.definition.created', 'process.definition.updated', 'process.definition.revised',
    'process.definition.revision_restored', 'process.definition.archived',
    'process.definition.restored', 'process.definition.owner_changed',
  ] })
  const saved = await request(collection, initial, { status: 201 })
  assert.equal(saved.revision, 1)
  await request(collection, initial, { status: 422 })
  const edit = { title: 'Updated order review', graph: graph('Accept'), expected_revision: 1 }
  await request(path, edit, { method: 'PUT', actor: witness, status: 403 })
  assert.equal((await request(path, edit, { method: 'PUT' })).revision, 2)
  await request(path, edit, { method: 'PUT', status: 409 })
  const repeat = await request(path, { ...edit, expected_revision: 2 }, { method: 'PUT' })
  assert.equal(repeat.revision, 2)
  const restore = revision => request(path + '/restore', { revision: 1, expected_revision: revision })
  assert.equal((await restore(2)).revision, 3)
  assert.equal((await restore(3)).revision, 3)
  for (const archived of [true, true, false, false]) {
    const result = await request(path + '/archive?archived=' + archived, undefined, { method: 'POST' })
    assert.equal(result.archived, archived)
  }
  const transfer = expected_lock_version => request(path + '/owner',
    { kind: 'agent', id: agent, expected_lock_version }, { method: 'PATCH' })
  const moved = await transfer((await request(path)).lock_version)
  assert.equal(moved.owner.kind, 'agent')
  assert.equal((await transfer(moved.lock_version)).lock_version, moved.lock_version)
  assert.equal((await request(path)).xml, saved.xml)
  await check({ 'process.definition.revised': 2 })
}

async function projects({ request, command, fixture, witness, work }, watch) {
  const project = (action, data, options) => request('project/' + action, data, options)
  const check = await watch({
    project: ['project.created', 'project.updated', 'project.deleted', 'project.selected',
      'share.policy_changed', 'project.config.reordered', ...[
        'description_changed', 'priority_changed', 'category_changed', 'tracker_changed', 'project_changed',
        'relation_added', 'relation_removed', 'topic_added', 'topic_removed', 'work_linked', 'time_logged',
        'attachment_removed', 'attachment_renamed', 'parent_changed', 'archived', 'unarchived', 'owner_changed',
      ].map(kind => 'project.task.' + kind)],
    topic: ['topic.created', 'topic.updated', 'topic.deleted'],
  })
  const item = await fixture()
  const first = (await item.detail()).project_id
  const second = await project('save_project', { label: 'Destination' })
  const spare = await project('save_project', { label: 'Spare' })
  const version = async id => ({ id, expected_lock_version: (await project('project', { id })).lock_version })
  await project('select_project', { id: first }, { actor: witness, status: 404 })
  for (let i = 0; i < 2; i++) await project('select_project', { id: first })
  for (let i = 0; i < 2; i++) await project('save_project', { ...await version(first), label: 'Source' })
  const sharing = { ...await version(first), level: 'public', can_write: false, grants: [] }
  await project('share_project', sharing)
  await project('share_project', sharing, { status: 409 })
  await project('delete_project', await version(first), { status: 409 })
  await project('delete_project', await version(spare.id))

  const add = (catalog, code) => project('configure', { catalog, code, label: code })
  const category = await add('categories', 'SYNTHETIC')
  const tracker = await add('trackers', 'SYNTHETIC')
  const ids = (await project('catalog', {})).trackers.map(row => row.id)
  const order = { catalog: 'trackers', expected: ids, from: ids.indexOf(tracker.id), to: 0 }
  assert.ok(order.from > 0)
  await project('reorder', order)
  await project('reorder', order, { status: 409 })
  const apply = async (action, data) => {
    const payload = await command(item, data)
    await project(action, payload)
    await project(action, payload)
  }
  const fields = { project_id: second.id, description: '<p>Revised delivery</p>', priority: 'HIGH',
    category_id: category.id, tracker_id: tracker.id }
  await apply('edit', fields)
  await apply('edit', fields)
  const task = await item.detail()
  for (const [key, value] of Object.entries(fields)) assert.equal(task[key], value, key)
  const other = await project('create', { project_id: second.id, title: 'Review', event_id: crypto.randomUUID() })
  const link = { target_id: other.id, relation_type: 'RELATED' }
  await apply('link', link)
  await apply('unlink', link)
  await apply('time', { spent_on: '2026-01-03', duration_minutes: 20 })
  await apply('work', { work_id: work })
  const topic = await request('topics', { title: 'Synthetic topic' }, { status: 201 })
  const path = 'topics/' + topic.id
  const change = { title: 'New topic title', revision: topic.revision }
  const updated = await request(path, change, { method: 'PUT' })
  await request(path, change, { method: 'PUT', status: 409 })
  const same = await request(path, { ...change, revision: updated.revision }, { method: 'PUT' })
  assert.equal(same.revision, updated.revision)
  await apply('topic', { topic_id: topic.id })
  await apply('untopic', { topic_id: topic.id })
  await request(path, undefined, { method: 'DELETE', status: 204 })
  await apply('rename_attachment', { attachment_id: item.file.id, name: 'revision.pdf' })
  await apply('detach', { attachment_id: item.file.id })
  const parent_id = other.id
  const { preview_token } = await project('preview', { id: task.id, parent_id })
  await apply('move', { parent_id, preview_token })
  for (const archived of [true, true, false]) await apply('archive', { archived })
  await apply('transfer', { owner_user_id: witness.id })
  await check({ 'project.created': 3 })
}
