// Exercise the installed HTTP server and Socket.IO transport on synthetic data.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { setTimeout as sleep } from 'node:timers/promises'

const [stage, mode, argument, launched, feed] = process.argv.slice(2)
const input = readFileSync(0, 'utf8')
if (stage === 'transactions') {
  reportTransactions(input)
  process.exit(0)
}

const { users, agent } = JSON.parse(input)
const [owner, witness, ...readers] = users
const [recipient] = readers
const onPeer = stage === 'recovery' && mode !== 'setup' || stage === 'pdf' && mode === 'restart'
  || ['remote', 'remote-read', 'webdav', 'domains', 'cache'].includes(stage) && mode === 'events-peer'
const server = onPeer ? 'events-peer' : 'backend'
const api = 'http://' + server + ':8000/api/'
const sockets = []
const notices = [[], [], []]
const refreshes = [0, 0, 0]
const registry = 'dream/events'
const history = registry + '/deliveries'
const crossInstance = ['pause', 'resume', 'propagation'].includes(stage)

async function request(path, body, { actor = owner, method = body ? 'POST' : 'GET', status = 200, binary = false, peer = false } = {}) {
  const multipart = body instanceof FormData
  const headers = { Authorization: 'Bearer ' + actor.token, 'x-editorial-profile-version': '1' }
  if (!multipart) headers['Content-Type'] = 'application/json'
  const response = await fetch((peer ? 'http://events-peer:8000/api/' : api) + path, {
    method, headers, body: multipart ? body : JSON.stringify(body), signal: AbortSignal.timeout(15000),
  })
  const raw = await response.text()
  assert.equal(response.status, status, method + ' ' + path + ' returned ' + response.status + ' ' + raw.slice(0, 130))
  return binary || !raw ? raw : JSON.parse(raw)
}

function connect(actor, index) {
  return new Promise((resolve, reject) => {
    const host = index < 3 ? server : 'events-peer'
    const socket = new WebSocket('ws://' + host + ':8000/socket.io/?EIO=4&transport=websocket')
    sockets.push(socket)
    const timer = setTimeout(() => reject(new Error('Socket handshake timed out')), 8000)
    socket.onerror = () => reject(new Error('Socket connection failed'))
    socket.onmessage = ({ data }) => {
      const events = stage === 'subscriptions' && index === 1 ? [] : ['file.invalidate']
      if (stage === 'refresh') events.push('dream.update')
      if (data.startsWith('0')) socket.send('40' + JSON.stringify({ token: actor.token, events }))
      if (data === '2') socket.send('3')
      if (data.startsWith('44')) reject(new Error('Subscription denied'))
      if (data.startsWith('431')) {
        assert.deepEqual(JSON.parse(data.slice(3)), [actor === owner])
        clearTimeout(timer)
        resolve()
      }
      if (!data.startsWith('42')) return
      const [name, body] = JSON.parse(data.slice(2))
      if (name === 'welcome') {
        if (stage === 'refresh') {
          socket.send('421' + JSON.stringify(['room.display', { room: 'DreamRoom:monitoring' }]))
          return
        }
        clearTimeout(timer)
        resolve()
      } else if (name === 'dream.update' && body.data.scope === 'events') {
        assert.deepEqual(body.data, { scope: 'events' })
        refreshes[index]++
      } else if (name === 'file.invalidate') {
        assert.deepEqual(body, { data: {} })
        notices[index].push(performance.now())
      }
    }
  })
}

async function checkNotices(count) {
  const expected = [count, count, 0]
  if (crossInstance) expected.push(stage === 'resume' ? count : 0, 0)
  for (let n = 0; n < 200 && notices.some((list, i) => list.length < expected[i]); n++) await sleep(10)
  assert.deepEqual(notices.map(list => list.length), expected)
  assert.ok(sockets.every(socket => socket.readyState === WebSocket.OPEN))
}

function rule(key, event, level, action = 'revalidate_files', source = 'project') {
  return { key, event, level, source, enabled: true, actions: [action] }
}

async function publish(rules) {
  const { registry: { revision } } = await request(registry)
  const saved = await request(registry, { revision, rules }, { method: 'PUT' })
  assert.equal(saved.propagation.state, 'active')
  return saved
}

function toggle(key, operation, revision, options) {
  return request(registry + '/rules/' + key + '/' + operation, { revision }, options)
}

function observe(event) {
  return { ...rule(event, event, 'normal'), observe_only: true }
}

async function counts() {
  return Object.fromEntries((await request(registry)).observations.map(o => [o.rule, o.count]))
}

async function command({ task, detail }, fields) {
  return {
    id: task.id, event_id: crypto.randomUUID(), expected_lock_version: (await detail()).lock_version, ...fields,
  }
}

// One synthetic page, with valid cross-reference offsets. No external files.
function syntheticPdf(content = '') {
  let text = '%PDF-1.4\n'
  const entries = ['0000000000 65535 f ']
  const stream = 'BT /F1 9 Tf 10 260 Td (' + content + ') Tj ET\n'
  for (const object of [
    '/Type /Catalog /Pages 2 0 R',
    '/Type /Pages /Kids [3 0 R] /Count 1',
    '/Type /Page /Parent 2 0 R /MediaBox [0 0 600 300]' +
      (content ? ' /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R' : ''),
    ...(content ? ['/Type /Font /Subtype /Type1 /BaseFont /Helvetica',
      '/Length ' + stream.length + ' >>\nstream\n' + stream + 'endstream'] : []),
  ]) {
    entries.push(String(text.length).padStart(10, '0') + ' 00000 n ')
    text += (entries.length - 1) + ' 0 obj\n<< ' + object + (object.endsWith('endstream') ? '' : ' >>') + '\nendobj\n'
  }
  return text + 'xref\n0 ' + entries.length + '\n' + entries.join('\n') + '\ntrailer\n<< /Size ' +
    entries.length + ' /Root 1 0 R >>\nstartxref\n' + text.length + '\n%%EOF\n'
}
const bytes = syntheticPdf()
const pdf = new Blob([bytes], { type: 'application/pdf' })

async function newTask() {
  const project = await request('project/save_project', { label: 'Synthetic ' + crypto.randomUUID() })
  const task = await request('project/create', { project_id: project.id, title: 'Review', event_id: crypto.randomUUID() })
  return { project, task, detail: () => request('project/get', { id: task.id }) }
}

async function uploadFiles(task, version, names, status = 200, body = pdf) {
  const payload = new FormData()
  payload.set('command', JSON.stringify({
    id: task.id, expected_lock_version: version, event_id: crypto.randomUUID(),
  }))
  for (const name of names) payload.append('file', body, name)
  await request('project/' + task.id + '/uploads/attach', payload, { status })
}

async function fixture() {
  const { project, task, detail } = await newTask()
  await uploadFiles(task, (await detail()).lock_version, ['example.pdf'])
  const [file] = (await detail()).attachments
  const path = 'project/' + task.id + '/attachments/' + file.id
  let version = (await request('project/project', { id: project.id })).lock_version
  return {
    task, file, detail,
    async read(actor, status) {
      const result = await request(path, undefined, { actor, status, binary: true })
      if (status === 200) assert.equal(result, bytes)
      if (crossInstance) await request('project/get', { id: task.id }, { actor, status, peer: true })
    },
    async share(count, status = 200, { peer = false, write = false } = {}) {
      const grants = readers.slice(0, count).map(({ id }) => ({ id, kind: 'user', can_write: write }))
      await request('project/share_project', {
        id: project.id, expected_lock_version: version, level: 'private', grants,
      }, { status, peer })
      if (status === 200) version++
    },
  }
}

async function lateCommit() {
  await publish([
    rule('probe.link', 'file.created', 'immediate', 'wake_dream', 'file_share'),
    rule('probe.late', 'file.created', 'normal', 'refresh_dream', 'file_share'),
    rule('probe.multi', 'file.created', 'immediate', 'wake_dream'),
    rule('probe.batch', 'file.created', 'normal', 'refresh_dream'),
  ])
  const file = new FormData()
  file.set('upload', pdf, 'late.pdf')
  await request('file-share/files?agent_id=' + agent, file, { status: 500 })
  const { task, detail } = await newTask()
  const before = await detail()
  await uploadFiles(task, before.lock_version, ['first.pdf', 'second.pdf'], 500)
  const after = await detail()
  assert.equal(after.lock_version, before.lock_version)
  assert.deepEqual(after.attachments, [])
  assert.equal((await request(registry)).direct.launched, 0)
  assert.equal((await request(history)).total, 0)
}

async function rollback() {
  await request(registry, undefined, { actor: witness, status: 403 })
  const upload = 'file-share/files?agent_id=' + agent
  const created = rule('probe.created', 'file.created', 'immediate', 'wake_dream', 'file_share')
  const fault = rule('probe.failure', 'file.created', 'low', 'refresh_dream', 'file_share')
  await publish([created, fault])
  const truncated = await fetch(api + upload, {
    method: 'POST',
    headers: { Authorization: 'Bearer ' + owner.token, 'Content-Type': 'multipart/form-data; boundary=probe' },
    body: '--probe\r\nContent-Disposition: form-data; name="upload"; filename="rejected.pdf"\r\n\r\n%PDF-',
    signal: AbortSignal.timeout(10000),
  })
  assert.equal(truncated.status, 422)
  await truncated.text()
  const file = new FormData()
  file.set('upload', pdf, 'rejected.pdf')
  file.set('unexpected', 'invalid')
  await request(upload, file, { status: 422 })
  file.delete('unexpected')
  await request(upload, file, { status: 500 })
  assert.equal((await request(registry)).direct.launched, 0)
  await publish([created, { ...fault, enabled: false }])
  file.set('upload', pdf, 'accepted.pdf')
  const descriptor = await request(upload, file, { status: 201 })
  const download = 'file-share/files/' + descriptor.entry_name + '/content?agent_id=' + agent
  assert.equal(await request(download, undefined, { binary: true }), bytes)
  await request(download, undefined, { actor: witness, status: 404 })
  assert.equal((await request(registry)).direct.launched, 1)

  const project = await fixture()
  const revoke = rule('probe.revoke', 'share.revoked', 'immediate')
  const failed = rule('probe.failure', 'share.revoked', 'high')
  const shadow = { ...rule('probe.observe', 'share.revoked', 'normal'), observe_only: true }
  await publish([revoke, failed, shadow])
  await project.share(1)
  await project.share(0, 500)
  await project.read(recipient, 200)
  const state = await request(registry)
  assert.equal(state.direct.launched, 1)
  assert.equal(state.observations[0].count, 0)
  assert.equal((await request(history)).total, 0)
  await checkNotices(0)
  await publish([revoke, { ...failed, enabled: false }, shadow])
  await project.share(0)
  await project.read(recipient, 404)
  await checkNotices(1)
  assert.equal((await request(registry)).observations[0].count, 1)
  // Reactivating the broken branch must restore atomicity on a new command.
  await publish([revoke, failed, shadow])
  await project.share(1)
  await project.share(0, 500)
  await project.read(recipient, 200)
  assert.equal((await request(registry)).observations[0].count, 0)
  await checkNotices(1)
  await publish([revoke, { ...failed, enabled: false }, shadow])
  await project.share(0)
  await project.read(recipient, 404)
  await checkNotices(2)
  await deletion(descriptor.entry_name, download, project)
  console.log('Rollback verified for agent uploads, project revocations and logical deletion.')
}

async function deletion(id, download, source) {
  const path = 'file-share/browser/entry?' + new URLSearchParams({ agent_id: agent, uri: 'file://' + id })
  const remove = status => request(path, undefined, { method: 'DELETE', status })
  const direct = rule('probe.deleted', 'file.deleted', 'immediate', 'wake_dream', 'file_share')
  const reject = rule('probe.failure', 'file.deleted', 'low', 'refresh_dream', 'file_share')
  const before = (await request(registry)).direct.launched
  await publish([direct, reject, { ...observe('file.renamed'), source: 'file_share' }])
  const renamePath = 'file-share/files/' + id + '?agent_id=' + agent
  for (let attempt = 0; attempt < 2; attempt++) {
    const updated = await request(renamePath, { name: 'renamed.pdf' }, { method: 'PATCH' })
    assert.equal(updated.uri, 'file://' + id)
  }
  assert.deepEqual(await counts(), { 'file.renamed': 1 })
  await request(path, undefined, { method: 'DELETE', actor: witness, status: 403 })
  await remove(500)
  assert.equal(await request(download, undefined, { binary: true }), bytes)
  assert.equal((await request(registry)).direct.launched, before)
  await publish([direct])
  await remove(200)
  await remove(404)
  await request(renamePath, { name: 'late.pdf' }, { method: 'PATCH', status: 404 })
  await request(download, undefined, { status: 404 })
  assert.equal((await request(registry)).direct.launched, before + 1)

  await publish(['file.deleted', 'attachment.unlinked', 'file.renamed', 'attachment.linked'].map(observe))
  const target = await newTask()
  await request('project/attach', await command(target, { resource_uri: 'file://' + source.file.id }))
  const [alias] = (await target.detail()).attachments
  assert.notEqual(alias.id, source.file.id)
  const rename = await command(source, { attachment_id: source.file.id, name: 'revised.pdf' })
  await request('project/rename_attachment', rename)
  await request('project/rename_attachment', { ...rename, event_id: crypto.randomUUID(), name: 'stale.pdf' }, { status: 409 })
  await request('project/rename_attachment', await command(source, { attachment_id: source.file.id, name: rename.name }))
  assert.equal((await target.detail()).attachments[0].name, rename.name)
  assert.equal((await source.detail()).attachments[0].name, rename.name)
  await request('project/detach', await command(source, { attachment_id: source.file.id }))
  const changes = { 'file.renamed': 1, 'attachment.linked': 1 }
  assert.deepEqual(await counts(), { ...changes, 'attachment.unlinked': 1, 'file.deleted': 0 })
  const lookup = 'project/attachments/' + source.file.id
  const resolved = await request(lookup)
  assert.equal(resolved.task_id, target.task.id)
  assert.equal(resolved.name, rename.name)
  assert.equal(await request(lookup, undefined, { actor: witness }), null)
  const retained = 'project/' + target.task.id + '/attachments/' + source.file.id
  assert.equal(await request(retained, undefined, { binary: true }), bytes)
  const last = await command(target, { attachment_id: alias.id })
  await request('project/detach', last)
  await request('project/detach', last)
  await request(retained, undefined, { status: 404 })
  assert.equal(await request(lookup), null)
  assert.deepEqual(await counts(), { ...changes, 'attachment.unlinked': 2, 'file.deleted': 1 })
  assert.equal((await request(history)).total, 0)
  await publish([])
  console.log('Two attachments unlinked, one final logical deletion, replay ignored.')
}

async function lifecycle() {
  const attached = 'project.task.attachment_added'
  await publish([{ ...rule(attached, attached, 'normal', 'refresh_dream'), observe_only: true }])
  const source = await fixture()
  assert.equal((await counts())[attached], 1)
  await source.share(1)
  const facts = ['file.access_gained', 'file.access_changed', 'file.access_lost',
    'share.granted', 'share.revoked', 'share.changed']
  await publish(facts.map(observe))
  await source.share(1)
  await source.read(recipient, 200)
  assert.deepEqual(await counts(), Object.fromEntries(facts.map(event => [event, 0])))
  await source.share(0)
  await source.read(recipient, 404)
  assert.deepEqual(await counts(), Object.fromEntries(facts.map(event =>
    [event, Number(['file.access_lost', 'share.revoked'].includes(event))])))

  const previous = (await request(history)).total
  await publish([
    rule('delete.direct', 'file.deleted', 'immediate', 'wake_dream'),
    rule('delete.queued', 'file.deleted', 'high', 'refresh_dream'),
  ])
  const before = (await request(registry)).direct.launched
  const last = await command(source, { attachment_id: source.file.id })
  await request('project/detach', last)
  await source.read(owner, 404)
  await publish([rule('delete.changed', 'file.deleted', 'low', 'refresh_dream')])
  await request('project/detach', last)
  assert.equal((await request(registry)).direct.launched, before + 1)
  assert.equal((await request(history)).total, previous + 1)
  await publish([])
  console.log('Identical grants were silent. Replaying a deletion after a rule change preserved the original admission.')
}

// The shell holds a row lock on the original ruleset while the first
// transaction is admitting its destinations. Only the newer one can commit.
async function commitOrder() {
  const rename = name => request('file-share/files/' + argument + '?agent_id=' + agent, { name }, { method: 'PATCH' })
  const onRename = (key, level, action = 'refresh_dream') => rule(key, 'file.renamed', level, action, 'file_share')
  const counter = { ...onRename('order.observe', 'normal'), observe_only: true }
  if (mode === 'setup') {
    const upload = async name => {
      const file = new FormData()
      file.set('upload', pdf, name)
      return (await request('file-share/files?agent_id=' + agent, file, { status: 201 })).entry_name
    }
    const first = await upload('one.pdf')
    const second = await upload('two.pdf')
    await publish([onRename('order.direct', 'immediate', 'wake_dream'),
      onRename('order.filter', 'immediate', 'wake_dream'), onRename('order.old', 'high'), counter])
    console.log(first, second, (await request(registry)).direct.launched)
    return
  }
  if (mode === 'slow') return rename('last.pdf')
  if (mode === 'fast') {
    await publish([{ ...onRename('order.filter', 'immediate', 'wake_dream'), source: 'project' },
      { ...onRename('order.old', 'high'), source: 'project' }, onRename('order.new', 'low'), counter])
    await rename('first.pdf')
  }
  const { direct, registry: { revision } } = await request(registry)
  assert.equal(direct.launched, Number(launched), 'Retired direct rule must not run on late confirmation')
  assert.deepEqual(await counts(), { 'order.observe': 1 })
  const rows = async () => (await request(history)).items.filter(row => row.rule_key.startsWith('order.'))
  const current = await rows()
  assert.equal(current.length, mode === 'fast' ? 1 : 2)
  assert.ok(current.some(row => row.rule_key === 'order.new' && row.ruleset_id === revision &&
    row.level === 'low' && !row.suspended))
  if (mode === 'fast') return
  assert.ok(current.some(row => row.rule_key === 'order.old' && row.ruleset_id === revision - 1 &&
    row.level === 'high' && row.suspended))
  await rename('again.pdf')
  assert.equal((await rows()).length, 3)
  assert.deepEqual(await counts(), { 'order.observe': 2 })
  await publish([])
  console.log('Reversed commits kept their admitted versions. A late commit did not run a retired action or change new counters.')
}

async function refresh() {
  const monitor = (key, event, level = 'normal') => rule('group.' + key, 'share.' + event, level, 'refresh_dream')
  const rules = [
    monitor('give', 'granted'), monitor('take', 'revoked'),
    rule('group.files', 'share.granted', 'low'), monitor('paused', 'granted', 'high'),
  ]
  const isolated = monitor('single', 'granted')
  const rejected = monitor('rejected', 'revoked')
  if (mode === 'setup') {
    await publish([])
    const first = await fixture()
    const second = await fixture()
    const third = await fixture()
    await publish(rules)
    await first.share(3)
    await first.share(0)
    await second.share(2)
    await publish(rules)
    await second.share(0)
    await publish([isolated])
    await third.share(2)
    // Keep the failed lease in a separate revision, so the last successful
    // grant cannot already satisfy these revocations.
    await publish([rejected])
    await third.share(0)
    await publish([])
    return
  }
  await publish([...rules.map(r => r.key === 'group.paused' ? { ...r, observe_only: true } : r), isolated, rejected])
  let items
  for (let n = 0; n < 150; n++) {
    items = (await request(history)).items.filter(row => row.rule_key.startsWith('group.'))
    if (items.every(row => row.suspended || ['success', 'error'].includes(row.status)) &&
        notices[0].length === 2 && refreshes[2] >= 5) break
    await sleep(200)
  }
  const paused = items.filter(row => row.rule_key === 'group.paused')
  assert.equal(paused.length, 5)
  assert.ok(paused.every(row => row.status === 'pending' && row.suspended && !row.attempts))
  const failed = items.filter(row => row.rule_key === 'group.rejected')
  assert.equal(failed.length, 2)
  assert.ok(failed.every(row => row.status === 'error' && row.attempts === 1 && row.reason === 'action_failed'))
  const done = items.filter(row => !['group.paused', 'group.rejected'].includes(row.rule_key))
  assert.equal(done.length, 17)
  assert.ok(done.every(row => row.status === 'success' && row.attempts === 1))
  const covered = done.filter(row => row.reason === 'coalesced')
  assert.equal(covered.length, 7)
  assert.ok(covered.every(row => ['group.give', 'group.take'].includes(row.rule_key)))
  assert.deepEqual(refreshes, [0, 0, 5], 'Three shared updates and two independent fallback updates')
  assert.deepEqual(notices.map(list => list.length), [2, 0, 0], 'Only the recipient gets file hints')
  await publish([])
  console.log('Monitoring refreshes preserved project, revision, suspension, recipient and failure boundaries.')
}

async function priorities() {
  const project = await fixture()
  await project.share(1)
  await publish([
    rule('drain.high', 'share.granted', 'high', 'refresh_dream'),
    rule('drain.normal', 'share.revoked', 'normal', 'refresh_dream'),
    rule('drain.low', 'share.changed', 'low', 'refresh_dream'),
  ])
  // The oldest request is low. Leave one place in the last high batch to
  // detect an update that incorrectly absorbs the first normal receipt.
  await project.share(1, 200, { write: true })
  await project.share(0)
  for (let i = 0; i < 30; i++) {
    await project.share(i === 0 ? 99 : 100)
    await project.share(0)
  }
}

async function recovery() {
  const rules = [
    rule('recovery.signal', 'share.revoked', 'high'),
    rule('recovery.monitor', 'share.revoked', 'normal', 'refresh_dream'),
  ]
  const deliveries = async () => (await request(history)).items.filter(row => row.rule_key.startsWith('recovery.'))
  if (mode === 'setup') {
    const source = await fixture()
    await source.share(1)
    await publish(rules)
    await source.share(0)
    await source.read(recipient, 404)
    await publish([])
    const pending = await deliveries()
    assert.equal(pending.length, 2)
    assert.equal(pending[0].occurrence_id, pending[1].occurrence_id)
    assert.ok(pending.every(row => row.status === 'pending' && row.suspended && !row.attempts))
    return
  }
  const retry = (id, actor, status) => request(history + '/' + id + '/retry', {}, { actor, status })
  if (mode === 'resume') {
    await publish(rules)
  } else {
    const rows = await deliveries()
    const failed = rows.find(row => row.status === 'error')
    const success = rows.find(row => row.status === 'success')
    await retry(failed.id, witness, 403)
    await retry(success.id, owner, 409)
    await retry(failed.id, owner, 200)
    await retry(failed.id, owner, 409)
  }
  const expected = mode === 'resume' ? 'error' : 'success'
  for (let attempt = 0; attempt < 100; attempt++) {
    const rows = await deliveries()
    const signal = rows.find(row => row.rule_key === 'recovery.signal')
    const monitor = rows.find(row => row.rule_key === 'recovery.monitor')
    if (signal.status === expected && monitor.status === 'success') {
      assert.equal(signal.attempts, mode === 'resume' ? 1 : 2)
      assert.equal(monitor.attempts, 1)
      await checkNotices(mode === 'resume' ? 0 : 1)
      console.log('Recovery on peer, signal=' + expected + ', monitoring succeeded once.')
      return
    }
    await sleep(200)
  }
  assert.fail('Timed out waiting for recovery on the second server')
}

async function domains() {
  const { types, unavailable, registry: { revision } } = await request(registry)
  const available = types.map(({ event, sources, options }) =>
    [event, sources.join(', '), options.map(o => o.level).join(' ')].join('|'))
  const excluded = Object.entries(unavailable).flatMap(([reason, names]) => names.map(name => name + '||' + reason))
  assert.deepEqual([...available, ...excluded].sort(), launched.split('\n').sort())
  const action = 'refresh_dream'
  const watched = ['created', 'updated', 'title_changed', 'due_date_changed', 'status_changed',
    'progress_changed', 'completed', 'reopened', 'comment_added']
  const rules = watched.map(key => ({ ...rule('domains.' + key, 'project.task.' + key, 'normal', action), observe_only: true }))
  const simulate = registry + '/simulate'
  const blocked = rule('audit.unavailable', 'document.viewed', 'normal', action, 'document')
  await request(simulate, { event: blocked.event, source: blocked.source, draft: { revision, rules: [blocked] } }, { status: 422 })
  const sample = { event: 'project.task.created', source: 'project', draft: { revision, rules } }
  assert.deepEqual((await request(simulate, sample)).actions.map(a => a.rule), ['domains.created'])
  await request(simulate, { ...sample, source: 'connection' }, { status: 422 })
  await request(simulate, { ...sample, connection_id: Number(argument) }, { status: 422 })
  await request(simulate, sample, { actor: witness, status: 403 })
  const reject = rule('domains.reject', 'project.task.updated', 'normal', action)
  const direct = rule('domains.wake', 'project.task.updated', 'immediate', 'wake_dream')
  await publish([reject, direct])
  const item = await newTask()
  const original = await item.detail()
  const edit = await command(item, { title: 'Revised', due_date: '2030-01-03' })
  const before = (await request(registry)).direct.launched
  await request('project/edit', edit, { status: 500 })
  assert.equal((await item.detail()).title, original.title)
  assert.equal((await request(registry)).direct.launched, before)
  const queued = [
    rule('domains.edit', 'project.task.updated', 'normal', action),
    rule('domains.enabled', 'connection.enabled', 'high', action, 'connection'),
    rule('domains.disabled', 'connection.disabled', 'low', action, 'connection'),
  ]
  await publish([...rules, ...queued, direct])
  await request('project/edit', edit)
  await request('project/edit', edit)
  await request('project/edit', await command(item, { title: '  Revised ', due_date: edit.due_date }))
  assert.equal((await request(registry)).direct.launched, before + 1)
  const child = { event_id: crypto.randomUUID(), title: 'Child', project_id: item.project.id, parent_id: item.task.id }
  const task = await request('project/create', child)
  await request('project/create', child)
  const branch = { task, detail: () => request('project/get', { id: task.id }) }
  for (const progress of [100, 100, 25]) {
    await request('project/transition', await command(branch, { progress }))
  }
  await request('project/comment', await command(item, { content: '<p>Reviewed</p>' }))
  const seen = await counts()
  for (const [key, total] of Object.entries({
    created: 1, updated: 1, title_changed: 1, due_date_changed: 1, comment_added: 1,
    completed: 2, reopened: 2, progress_changed: 4, status_changed: 4,
  })) assert.equal(seen['domains.' + key], total, key)
  for (const active of [false, false, true]) {
    await request('connections/' + Number(argument), { active }, { method: 'PATCH' })
  }
  const deadline = Date.now() + 30000
  do {
    const rows = (await request(history)).items.filter(row => row.rule_key.startsWith('domains.'))
    if (rows.length >= queued.length && rows.every(row => row.status === 'success')) {
      assert.deepEqual(rows.map(row => row.event_type).sort(), queued.map(r => r.event).sort())
      await catalogues()
      await membershipChanges()
      await skillChanges()
      await goalCommands()
      await calendarCommands()
      await publish([])
      console.log('Verified domain rollback, replay, rollup and delivery. Matched ' + types.length + ' registered names to the inventory.')
      return
    }
    await sleep(250)
  } while (Date.now() < deadline)
  assert.fail('Timed out waiting for domain events')
}

async function calendarCommands() {
  const events = ['created', 'updated', 'rescheduled', 'location_changed', 'duration_changed', 'deleted']
  const tracked = events.map(name => ({
    ...rule('meeting.' + name, 'calendar.event.' + name, 'normal', 'refresh_dream', 'calendar'), observe_only: true,
  }))
  await publish(tracked)
  const calendar = 'calendars/' + feed + '/events'
  const body = {
    uid: 'synthetic-meeting', summary: 'Synthetic meeting', timezone: 'UTC',
    start: '2030-01-07T09:00:00Z', end: '2030-01-07T10:00:00Z',
  }
  await request(calendar, body, { actor: witness, status: 403 })
  const created = await request(calendar, body, { status: 201 })
  assert.deepEqual(await request(calendar, body, { status: 201 }), created)
  const path = calendar + '/' + created.event_id
  const edit = { start: '2030-01-07T10:00:00Z', end: '2030-01-07T11:00:00Z',
    location: 'Room A', expected_revision: created.revision }
  const moved = await request(path, edit, { method: 'PUT' })
  await request(path, edit, { method: 'PUT', status: 409 })
  assert.equal((await counts())['meeting.duration_changed'], 0)
  const longer = await request(path, { ...edit, end: '2030-01-07T11:30:00Z', expected_revision: moved.revision }, { method: 'PUT' })
  await request(path, { expected_revision: longer.revision }, { method: 'DELETE' })
  const totals = await counts()
  for (const { key } of tracked) assert.equal(totals[key], key === 'meeting.updated' ? 2 : 1, key)
}

async function goalCommands() {
  const changes = ['created', 'updated', 'deleted', 'paused', 'resumed', 'completed', 'run_requested', 'cadence_changed', 'referrer_changed']
  await publish(changes.map(change => {
    const key = 'goal.' + change
    return { ...rule(key, key, 'normal', 'refresh_dream', 'goal'), observe_only: true }
  }))
  const referrer = async actor => {
    const options = await request('goals/referrers/messenger?agent_id=' + agent + '&q=user%3A' + actor.id)
    const [{ connection_id, user_id, display_name }] = options
    return { type: 'MESSENGER', connection_id, user_id, display_name }
  }
  let goal = await request('goals', {
    title: 'Synthetic goal', description: '<p>Review the synthetic inventory.</p>',
    agent_id: agent, active: false, cycle_delay_seconds: 600, referrer: await referrer(owner),
  }, { status: 201 })
  const path = 'goals/' + goal.id
  const initialRevision = goal.revision
  const edit = { cycle_delay_seconds: 900, referrer: await referrer(witness) }
  for (let i = 0; i < 2; i++) {
    const revision = goal.revision
    goal = await request(path, { ...edit, expected_revision: goal.revision }, { method: 'PUT' })
    assert.equal(goal.revision, revision + 1)
  }
  await request(path + '/resume', { expected_revision: 1 }, { status: 409 })
  for (const action of ['resume', 'run-now', 'run-now', 'pause', 'pause', 'complete']) {
    const previous = goal
    goal = await request(path + '/' + action, { expected_revision: goal.revision })
    if (action === 'run-now' && previous.manual_run_requested_at) assert.equal(goal.revision, previous.revision)
  }
  assert.equal(goal.status, 'COMPLETED')
  await request(path + '/pause', { expected_revision: goal.revision }, { status: 409 })
  await request(path, undefined, { method: 'DELETE', status: 204 })
  await request(path, undefined, { method: 'DELETE', status: 404 })
  const totals = await counts()
  for (const change of changes) {
    assert.equal(totals['goal.' + change], change === 'updated' ? goal.revision - initialRevision : 1, change)
  }
}

async function catalogues() {
  const sources = { role: 'authorize', 'skill.category': 'skill', 'goal.category': 'goal', folder: 'document', 'project.config': 'project' }
  const watched = []
  for (const [prefix, source] of Object.entries(sources)) {
    const changes = ['created', 'updated']
    if (prefix !== 'project.config') changes.push('deleted')
    if (prefix === 'folder') changes.push('renamed', 'moved')
    for (const change of changes) {
      const key = prefix + '.' + change
      watched.push({ ...rule(key, key, 'normal', 'refresh_dream', source), observe_only: true })
    }
  }
  await publish(watched)
  const config = 'project/configure'
  const item = { catalog: 'categories', code: 'SYNTHETIC', label: 'Synthetic category' }
  await request(config, item, { actor: witness, status: 403 })
  const saved = await request(config, item)
  const update = { ...item, id: saved.id, label: 'Updated category' }
  await request(config, update)
  await request(config, update)
  await request(config, item, { status: 409 })
  const roles = 'authorize/roles'
  const role = { code: 'synthetic-probe-' + crypto.randomUUID() }
  await request(roles, role, { actor: witness, status: 403 })
  const created = await request(roles, role, { status: 201 })
  await request(roles + '/' + created.id, { display_name: 'Synthetic reviewer' }, { method: 'PUT' })
  await request(roles + '/' + created.id, undefined, { method: 'DELETE', status: 204 })
  const categories = 'goals/categories'
  const goal = await request(categories, { label: 'Synthetic goal category' }, { status: 201 })
  await request(categories + '/' + goal.id, { label: 'Updated goal category' }, { method: 'PUT' })
  await request(categories + '/' + goal.id, undefined, { method: 'DELETE', status: 204 })
  const skills = 'skills/categories'
  const { category } = await request(skills, { label: 'Synthetic category' }, { status: 201 })
  await request(skills + '/' + category.id, { label: 'Updated category' }, { method: 'PUT' })
  await request(skills + '/' + category.id, undefined, { method: 'DELETE' })
  const tags = 'documents/tags'
  const parent = await request(tags, { name: 'Synthetic folder' })
  const child = await request(tags, { name: 'A second folder' })
  const move = { name: 'Nested', parent_id: parent.id }
  await request(tags + '/' + child.id, move, { method: 'PUT' })
  await request(tags + '/' + child.id, move, { method: 'PUT' })
  const remove = { method: 'DELETE' }
  assert.equal((await request(tags + '/' + parent.id, undefined, remove)).deleted, false)
  assert.equal((await counts())['folder.deleted'], 0)
  assert.equal((await request(tags + '/' + parent.id + '?confirmed=true', undefined, remove)).deleted, true)
  const totals = await counts()
  for (const { key } of watched) assert.equal(totals[key], key === 'folder.created' ? 2 : 1, key)
}

async function membershipChanges() {
  const { access_token: token } = await request('auth/login-json', {
    email: 'event-probe-1@example.invalid', password: 'Synthetic-E23!',
  })
  const actor = { token }
  const expected = {
    'team.user_joined': 2, 'team.user_left': 1,
    'agent.team_joined': 2, 'agent.team_left': 2, 'agent.updated': 2,
    'role.assigned': 1, 'role.unassigned': 1,
    'role.default_changed': 2, 'role.privileges_changed': 2,
  }
  await publish(Object.keys(expected).map(key => {
    const source = key.startsWith('role.') ? 'authorize' : key.split('.')[0]
    return { ...rule(key, key, 'normal', 'refresh_dream', source), observe_only: true }
  }))
  const team = await request('teams', { name: 'Synthetic team', manager_user_id: owner.id }, { actor, status: 201 })
  const humans = 'teams/' + team.id + '/humans/'
  const agents = 'agents/teams/' + team.id + '/members/' + agent
  await request(humans + owner.id, { present: false }, { actor, method: 'PUT', status: 409 })
  await request(agents, { present: true }, { actor: witness, method: 'PUT', status: 403 })
  for (const path of [humans + witness.id, agents]) {
    for (const present of [true, true, false, false]) {
      await request(path, { present }, { actor, method: 'PUT', status: 204 })
    }
  }
  for (const team_ids of [[team.id, team.id], [team.id], [], []]) {
    const saved = await request('agents/' + agent, { team_ids }, { method: 'PUT' })
    assert.deepEqual(saved.team_ids, [...new Set(team_ids)])
  }
  const remove = { method: 'DELETE', status: 204 }
  await request('teams/' + team.id, undefined, remove)
  const role = await request('authorize/roles', { code: 'probe-' + crypto.randomUUID() }, { status: 201 })
  const path = 'authorize/roles/' + role.id
  const privileges = await request('authorize/privileges')
  const privilege_ids = [privileges.find(p => p.code === 'FILE_ACCESS').id]
  for (const method of ['POST', 'POST', 'DELETE', 'DELETE']) {
    await request(path + '/privileges', { privilege_ids }, { method })
  }
  const assignments = 'authorize/assignments/'
  const original = (await request('authorize/users/' + witness.id + '/assignments')).find(a => a.is_default)
  const added = await request('authorize/assignments', { user_id: witness.id, role_id: role.id }, { status: 201 })
  for (const id of [added.id, added.id, original.id]) {
    await request(assignments + id + '/default', undefined, { actor, method: 'PUT' })
  }
  await request(assignments + added.id, undefined, remove)
  await request(path, undefined, remove)
  const totals = await counts()
  assert.deepEqual(Object.fromEntries(Object.keys(expected).map(key => [key, totals[key]])), expected)
}

async function skillChanges() {
  const keys = ['created', 'updated', 'permission_changed', 'deleted']
  const observeSkill = key => ({ ...rule('skill.' + key, 'skill.' + key, 'normal', 'refresh_dream', 'skill'), observe_only: true })
  const input = { code: 'probe-' + crypto.randomUUID(), label: 'Synthetic skill' }
  await publish([rule('domains.reject', 'skill.created', 'normal', 'refresh_dream', 'skill')])
  await request('skills', input, { status: 500 })
  // Both the catalogue and its package must be reusable after admission fails.
  await publish(keys.map(observeSkill))
  const created = await request('skills', input, { status: 201 })
  const path = 'skills/' + created.id
  await request(path, { label: 'Updated synthetic skill' }, { method: 'PUT' })
  for (const state of ['default', 'disabled', 'disabled', 'default']) {
    await request(path + '/authorization/agents/' + agent, { state }, { method: 'PUT' })
  }
  await request(path, undefined, { method: 'DELETE' })
  const totals = await counts()
  for (const key of keys) assert.equal(totals['skill.' + key], key === 'permission_changed' ? 2 : 1, key)
}

async function remoteFiles() {
  const { id } = await request('connections', {
    agent_id: agent, service_id: Number(argument),
    params: { login: 'writer', password: 'synthetic-writer-password' },
  }, { status: 201 })
  const observed = 'file.observed'
  const moved = 'file.external_move_confirmed'
  const renamed = 'file.folder.renamed'
  const events = [observed, moved, renamed, 'file.external_deletion_confirmed', 'file.folder.deleted']
  const rules = events.map(event => ({
    ...rule('remote.' + event, event, 'high', 'refresh_dream', 'file_index'), connection_id: id,
  }))
  rules.push({ ...rule('remote.wake', renamed, 'immediate', 'wake_dream', 'file_index'), connection_id: id })
  await publish(rules)
  const initial = await request(registry)
  const endpoint = (operation, path) => 'file-share/browser/' + operation + '?' +
    new URLSearchParams({ agent_id: agent, uri: 'event-storage://' + path })
  const rename = (path, name, status = 200) => request(endpoint('entry', path), { name }, { method: 'PATCH', status })
  async function delivered(expected) {
    const deadline = Date.now() + 30000
    do {
      const { items } = await request(history)
      const rows = items.filter(row => row.rule_key.startsWith('remote.'))
      if (rows.length >= expected.length && rows.every(row => row.status === 'success')) {
        assert.deepEqual(rows.map(row => row.event_type).sort(), [...expected].sort())
        assert.ok(rows.every(row => row.attempts === 1 && row.source === 'file_index'))
        return
      }
      await sleep(250)
    } while (Date.now() < deadline)
    assert.fail('Timed out waiting for Samba events ' + expected.join(', '))
  }
  const listing = await request(endpoint('entries', 'Inbox/'))
  assert.deepEqual(listing.entries.map(entry => entry.name), ['Report.txt'])
  await delivered([observed])
  const file = await rename('Inbox/Report.txt', 'Final.txt')
  assert.equal(file.uri, 'event-storage://Inbox/Final.txt')
  await delivered([observed, moved])
  await rename('Inbox/', 'Occupied', 409)
  const folder = await rename('Inbox/', 'Archive')
  assert.equal(folder.uri, 'event-storage://Archive/')
  await delivered([observed, moved, renamed])
  const current = await request(endpoint('info', 'Archive/Final.txt'))
  assert.equal(current.size, 14)
  const { direct } = await request(registry)
  assert.equal(direct.launched - initial.direct.launched, 1)
  assert.equal(direct.failed, initial.direct.failed)
  await traversal(id)
  await publish([])
}

// Only the external Nextcloud server is replaced. Exercise the actual DAV
// transport, URI encoding, Dream scheduler, projection and account filter.
async function webdav() {
  const tree = '/remote.php/dav/files/writer/Tree'
  const auth = 'Basic ' + Buffer.from('writer:synthetic-writer-password').toString('base64')
  let partial = false
  const response = path => `<d:response><d:href>${path}</d:href><d:propstat><d:prop>
    <d:resourcetype>${path.endsWith('/') ? '<d:collection/>' : ''}</d:resourcetype>
    <d:getcontentlength>8</d:getcontentlength><d:getetag>"1"</d:getetag></d:prop>
    <d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>`
  const dav = createServer((req, res) => {
    if (req.method !== 'PROPFIND' || req.headers.depth !== '1' || req.headers.authorization !== auth)
      return res.writeHead(403).end()
    const children = req.url === tree ? ['Nested/', 'Root.txt']
      : req.url === tree + '/Nested' ? (partial ? [] : ['Child%20file.txt']) : null
    if (!children) return res.writeHead(404).end()
    const rows = ['', ...children].map(name => response(req.url + '/' + name)).join('')
    res.writeHead(207, { 'Content-Type': 'application/xml' }).end('<d:multistatus xmlns:d="DAV:">' + rows + '</d:multistatus>')
  })
  await new Promise(resolve => dav.listen(8080, '0.0.0.0', resolve))
  try {
    const { id } = await request('connections', {
      agent_id: agent, service_id: Number(argument),
      params: { login: 'writer', password: 'synthetic-writer-password', 'services.fileindexing': 'recursive' },
    }, { status: 201 })
    const events = ['file.observed', 'file.external_deletion_confirmed','file.index.started','file.index.completed']
    await publish(events.map(event => ({
      ...rule('dav.' + event, event, 'high', 'refresh_dream', 'file_index'), connection_id: id,
    })))
    for (const scanned of [3, 2]) {
      const run = await request('file-share/indexing', { agent_id: agent, root_uri: 'event-dav://Tree/', max_depth: 4 })
      const done = await terminal(run, 'success')
      assert.equal(done.scanned, scanned)
      assert.equal(done.directories, 2)
      partial = true
    }
    for (let attempt = 0; attempt < 120; attempt++) {
      const { items } = await request(history)
      const rows = items.filter(row => row.rule_key.startsWith('dav.'))
      if (rows.length >= 6 && rows.every(row => row.status === 'success')) {
        assert.deepEqual(rows.map(row => row.event_type).sort(), [events[0],events[2],events[3]].flatMap(e => [e,e]).sort())
        await publish([])
        return
      }
      await sleep(250)
    }
    assert.fail('WebDAV event delivery stalled')
  } finally { dav.close() }
}

async function terminal(run, status) {
  const deadline = Date.now() + 90000
  let row
  do {
    const { runs } = await request('file-share/indexing?agent_id=' + agent)
    row = runs.find(r => r.id === run.id)
    if (!['queued', 'running', 'retry'].includes(row.status)) {
      assert.equal(row.status, status, JSON.stringify(row))
      return row
    }
    await sleep(250)
  } while (Date.now() < deadline)
  assert.fail('Traversal stalled: ' + JSON.stringify(row))
}

async function diagnostics() {
  const path = registry + '/diagnostics'
  const read = query => request(path + query)
  const start = performance.now()
  const report = await read('?page_size=500')
  const elapsed = Math.round(performance.now() - start)
  const branch = key => report.items.find(row => row.rule_key === key).metrics
  for (const table of ['deliveries', 'occurrences', 'rulesets', 'instances']) {
    assert.ok(report.storage_bytes[table] > 0)
  }
  assert.ok(Number.isInteger(report.duplicates_local) && report.duplicates_local >= 0)
  if (['before', 'backlog', 'drained'].includes(mode)) {
    const result = { diagnostics: mode, http_ms: elapsed, storage_bytes: report.storage_bytes, branches: {} }
    if (mode !== 'before') {
      for (const [level, total, signals] of [['high', 2999, 6], ['normal', 3000, 6], ['low', 1, 1]]) {
        const metrics = branch('drain.' + level)
        const done = mode === 'drained'
        assert.equal(metrics.total, total)
        assert.equal(metrics.ready, done ? 0 : total)
        assert.equal(metrics.finished_24h, done ? total : 0)
        assert.equal(metrics.completed_5m, done ? total : 0)
        assert.equal(metrics.coalesced_24h, done ? total - signals : 0)
        assert.equal(metrics.lease_expirations + metrics.errors + metrics.retried + metrics.skipped_24h, 0)
        if (done) {
          assert.ok(metrics.p50_ms > 0 && metrics.p50_ms <= metrics.p95_ms)
          assert.equal(metrics.oldest_ready_seconds, null)
        } else {
          assert.equal(metrics.p95_ms, null)
          assert.ok(Number.isInteger(metrics.oldest_ready_seconds))
        }
        result.branches[level] = metrics
      }
    }
    console.log(JSON.stringify(result))
    return
  }
  assert.equal(branch('admin.failed').lease_expirations, 1)
  assert.equal(branch('admin.sibling').lease_expirations, 0)
  assert.equal(branch('admin.sibling').errors, 1)
  if (mode === 'restored') {
    assert.equal(branch('admin.failed').retried, 1)
    assert.equal(branch('admin.failed').finished_24h, 1)
    assert.equal(branch('admin.failed').errors, 0)
    assert.ok(branch('admin.failed').p50_ms > 0)
    console.log('Verified lease count and completed retry in restored diagnostics.')
    return
  }
  for (const query of ['?page=0', '?page_size=25', '?page=9223372036854775807']) {
    await request(path + query, undefined, { status: 422 })
  }
  const defaults = await read('')
  assert.equal(defaults.page_size, 50)
  assert.equal(report.total, 14)
  const first = await read('?page_size=10')
  const last = await read('?page_size=10&page=2')
  assert.equal(first.items.length, 10)
  assert.deepEqual([...first.items, ...last.items], report.items)
  assert.deepEqual(last.queue, report.queue)
  assert.equal(report.queue.low.p95_ms, null)
  assert.equal(report.queue.high.p50_ms, 1600)
  assert.equal(report.queue.high.p95_ms, 10000)
  assert.equal(report.queue.high.finished_24h, 31)
  assert.equal(report.queue.high.completed_5m, 28)
  assert.deepEqual(branch('sample.window'), {
    total: 21, ready: 0, scheduled: 0, suspended: 0, oldest_ready_seconds: null,
    running: 0, errors: 0, retried: 1, lease_expirations: 2, completed_5m: 17,
    finished_24h: 20, skipped_24h: 3, coalesced_24h: 2, p50_ms: 1000, p95_ms: 1900,
  })
  console.log('Verified exact 24-hour percentiles, time windows, branch pagination and storage totals.')
}

async function expiredLease() {
  const transitions = ['lease_expired', 'recovered', 'claimed', 'started', 'retry_scheduled', 'failed']
    .map(name => 'dream.run.' + name)
  if (mode === 'setup') {
    await publish(transitions.map(key => rule('expiry.' + key, key, 'normal', 'refresh_dream', 'dream')))
    return
  }
  // The initial lease died before any worker entered it. Each later attempt
  // confirms its own reservation and entry, including the one ending in error.
  const expected = transitions.slice(0, 5)
  if (mode === 'terminal') expected.push(transitions[2], transitions[3], transitions[5])
  const deadline = Date.now() + 30000
  do {
    const rows = (await request(history)).items.filter(row => row.rule_key.startsWith('expiry.'))
    if (rows.length >= expected.length && rows.every(row => row.status === 'success')) {
      assert.deepEqual(rows.map(row => row.event_type).reverse(), expected)
      assert.ok(rows.every(row => row.attempts === 1))
      const id = rows[0].dream_receipt_id
      assert.ok(id && rows.every(row => row.dream_receipt_id === id))
      assert.equal(new Set(rows.map(row => row.occurrence_id)).size, expected.length)
      const receipt = await request('dream/receipts/' + id)
      assert.equal(receipt.id, id)
      assert.equal(receipt.status, mode === 'retry' ? 'retry' : 'error')
      assert.equal(receipt.attempts, mode === 'retry' ? 2 : 3)
      await request('dream/receipts/' + id, undefined, { actor: witness, status: 403 })
      if (mode === 'terminal') {
        await publish([])
        // The source failed, but all monitoring actions succeeded. Retiring
        // the rules must preserve the complete trace across the three attempts.
        const path = 'dream/events/trace?receipt_id=' + id
        const trace = await request(path)
        assert.equal(trace.total, expected.length)
        assert.deepEqual(trace.items.map(row => row.id), rows.map(row => row.id))
        for (const row of trace.items) {
          assert.deepEqual(row.original, { source: 'dream', actions: ['refresh_dream'], connection_id: null })
        }
        assert.equal((await request(path + '&errors_only=true')).total, 0)
        console.log('Verified Dream lease recovery, retry, exhaustion and the retained trace after rule removal.')
      }
      return
    }
    await sleep(250)
  } while (Date.now() < deadline)
  assert.fail('Timed out waiting for lease recovery deliveries at ' + mode)
}

async function traversal(id) {
  const url = 'file-share/indexing'
  const root = 'event-storage://Tree/'
  const start = (root_uri, max_depth, max_entries) => request(url, { agent_id: agent, root_uri, max_depth, max_entries })
  await request('connections/' + id, { params: {
    login: 'writer', password: 'synthetic-writer-password', 'services.fileindexing': 'recursive',
  } }, { method: 'PATCH' })
  const kinds = ['started', 'completed', 'failed', 'cancelled']
  const progress = ['claimed', 'started', 'applied', 'succeeded', 'failed'].map(kind => ({
    ...rule('run.' + kind, 'dream.run.' + kind, 'normal', 'refresh_dream', 'dream'), observe_only: true,
  }))
  const refresh = rule('run.monitor', 'dream.run.succeeded', 'normal', 'refresh_dream', 'dream')
  await publish([...kinds.map(kind => ({
    ...rule('traverse.' + kind, 'file.index.' + kind, 'high', 'refresh_dream', 'file_index'), connection_id: id,
  })), ...progress, refresh])
  const run = await start(root, 4)
  assert.equal(run.status, 'queued')
  const done = await terminal(run, 'success')
  assert.equal(done.scanned, 3)
  assert.equal(done.directories, 2)
  const limited = await terminal(await start(root, 0), 'partial')
  assert.equal(limited.error_type, 'DepthLimit')
  assert.equal(limited.directories, 1)
  const missing = await terminal(await start('event-storage://Missing/', 4), 'error')
  assert.equal(missing.attempts, 1)
  const large = 'event-storage://Many/'
  const capped = await terminal(await start(large, 4, 1), 'partial')
  assert.equal(capped.scanned, 1)
  assert.equal(capped.error_type, 'EntryLimit')
  const paged = await terminal(await start(large, 4, 501), 'success')
  assert.equal(paged.scanned, 501)
  assert.equal(paged.directories, 1)
  const rejected = await terminal(await start('event-storage://Rejected/', 4), 'error')
  assert.equal(rejected.scanned, 0)
  const expected = ['started', 'completed', 'started', 'started', 'failed',
    'started', 'started', 'completed', 'started', 'failed']
  for (let attempt = 0; attempt < 120; attempt++) {
    const { items } = await request(history)
    const rows = items.filter(row => row.rule_key.startsWith('traverse.')).reverse()
    const monitoring = items.filter(row => row.rule_key === refresh.key)
    if (rows.length >= expected.length && rows.every(row => row.status === 'success')
        && monitoring.length && monitoring.every(row => row.status === 'success')) {
      assert.deepEqual(rows.map(row => row.event_type), expected.map(kind => 'file.index.' + kind))
      const totals = await counts()
      // The scheduler also delivered all of the above notifications. None
      // may count as another independent run or schedule itself again.
      assert.equal(totals['run.applied'], totals['run.succeeded'])
      assert.equal(totals['run.claimed'], totals['run.started'])
      assert.equal(totals['run.claimed'], totals['run.succeeded'] + totals['run.failed'])
      assert.ok(totals['run.failed'] >= 1)
      assert.ok(totals['run.succeeded'] >= 4)
      assert.equal(monitoring.length, totals['run.succeeded'])
      assert.ok(monitoring.every(row => row.dream_receipt_id))
      assert.ok(rows.every(row => row.dream_receipt_id === null))
      const receipt = await request('dream/receipts/' + monitoring[0].dream_receipt_id)
      assert.equal(receipt.status, 'success')
      return
    }
    await sleep(250)
  }
  assert.fail('Traversal events did not complete')
}

// The Samba fixture stays paused between the claim and the user action.
async function remoteRead() {
  const url = 'file-share/indexing'
  const root_uri = 'event-storage://Late/'
  if (argument === 'begin') {
    await publish(['started', 'completed', 'failed', 'cancelled'].map(kind =>
      rule('late.' + kind, 'file.index.' + kind, 'high', 'refresh_dream', 'file_index')))
    const run = await request(url, { agent_id: agent, root_uri })
    const deadline = Date.now() + 30000
    do {
      const { runs } = await request(url + '?agent_id=' + agent)
      const row = runs.find(r => r.id === run.id)
      if (row.status === 'running') return
      assert.equal(row.status, 'queued')
      await sleep(200)
    } while (Date.now() < deadline)
    assert.fail('Timed out waiting for the remote read')
  }
  const { runs } = await request(url + '?agent_id=' + agent)
  const run = runs.find(r => r.root_uri === root_uri && r.status === 'running')
  assert.ok(run)
  if (argument === 'cancel') {
    const cancel = url + '/' + run.id + '/cancel?agent_id=' + agent
    await request(cancel, {})
    await request(cancel, {})
  } else {
    assert.equal(argument, 'replace')
    await request('connections/' + Number(launched), { params: {
      login: 'writer', password: 'synthetic-writer-password', 'services.fileindexing': 'known_uris',
    } }, { method: 'PATCH' })
  }
}

async function pdfPilot() {
  const normal = { ...rule('pdf.content', 'file.access_gained', 'normal'), actions: ['classify_pdf', 'summarize_pdf'] }
  const low = rule('pdf.preview', 'file.access_gained', 'low', 'thumbnail_pdf')
  const ready = rule('derivative.ready', 'file.index.derivative_ready', 'low', 'refresh_dream', 'file_share')
  const rules = [rule('pdf.open', 'file.access_gained', 'immediate'), rule('pdf.close', 'file.access_lost', 'immediate'),
    normal, low, rule('pdf.cached', normal.event, 'normal', 'classify_pdf'), ready]
  const publications = async () => (await request(history)).items.filter(d => d.rule_key === ready.key)
  const content = 'Orchard irrigation saves water. Irrigation protects orchard trees. Orchard trials continue.'
  const path = ({ task, file }) => 'project/' + task + '/attachments/' + file
  const inspect = (item, actor = recipient, status = 200) =>
    request(path(item) + '/insights', undefined, { actor, status })
  async function share(item, grant) {
    const { lock_version } = await request('project/project', { id: item.project })
    await request('project/share_project', {
      id: item.project, expected_lock_version: lock_version, level: 'private',
      grants: grant ? [
        { kind: 'user', id: recipient.id, can_write: false },
        { kind: 'agent', id: agent, can_write: false },
      ] : [],
    })
  }
  const deliveries = async () => (await request(history)).items.filter(d => d.rule_key.startsWith('pdf.'))
  if (mode === 'setup') {
    await publish([])
    const fixtures = []
    for (const media of ['application/pdf', 'application/pdf', 'text/plain']) {
      const { project, task, detail } = await newTask()
      const data = media === 'text/plain' ? content : syntheticPdf(content)
      await uploadFiles(task, (await detail()).lock_version, ['orchard.pdf'], 200, new Blob([data], { type: media }))
      const [file] = (await detail()).attachments
      fixtures.push({ project: project.id, task: task.id, file: file.id })
    }
    const { registry: { revision }, types } = await request(registry)
    const options = types.find(t => t.event === normal.event).options
    assert.ok(options.find(o => o.level === 'normal').actions.includes('classify_pdf'))
    assert.ok(options.find(o => o.level === 'low').actions.includes('thumbnail_pdf'))
    await request(registry, { revision, rules: [{ ...normal, level: 'immediate' }] }, { method: 'PUT', status: 422 })
    await request(registry, { revision, rules: [{ ...normal, event: 'file.access_lost' }] }, { method: 'PUT', status: 422 })
    for (const [media_type, recipient_kind, expected] of [
      ['application/pdf', 'user', ['revalidate_files', ...normal.actions, 'thumbnail_pdf', 'classify_pdf']],
      ['text/plain', 'user', ['revalidate_files']], ['application/pdf', 'agent', []],
    ]) {
      const sim = await request(registry + '/simulate', {
        draft: { revision, rules }, event: normal.event, source: 'project', media_type, recipient_kind,
      })
      assert.deepEqual(sim.actions.map(a => a.action), expected)
    }
    const saved = await publish(rules)
    for (const item of fixtures) {
      await inspect(item, recipient, 404)
      await share(item, true)
      await inspect(item, witness, 404)
      assert.deepEqual(await inspect(item), {})
    }
    await checkNotices(3)
    const initial = await deliveries()
    assert.equal(initial.length, 8)
    assert.equal(new Set(initial.map(d => d.occurrence_id)).size, 2)
    assert.ok(initial.every(d => d.status === 'pending' && !d.attempts && d.level === (d.rule_key === low.key ? 'low' : 'normal')))
    await toggle(low.key, 'suspend', saved.revision)
    console.log(JSON.stringify({ fixtures, ids: initial.map(d => d.id).sort() }))
    return
  }
  if (mode === 'resume') {
    const { registry: { revision } } = await request(registry)
    await toggle(low.key, 'resume', revision)
    return
  }
  const { fixtures: [kept, revoked, other], ids } = JSON.parse(argument)
  let rows
  for (let n = 0; n < 120; n++) {
    rows = await deliveries()
    if (mode === 'failure' ? rows.filter(r => r.status === 'retry').length === 2 && rows.filter(r => r.status === 'success').length === 4 :
        rows.every(r => ['success', 'skipped'].includes(r.status))) break
    await sleep(150)
  }
  assert.deepEqual(rows.map(d => d.id).sort(), ids)
  const group = action => rows.filter(d => d.action === action)
  assert.ok(group('classify_pdf').every(r => r.status === 'success' && r.attempts === 1))
  if (mode === 'failure') {
    const confirmed = await publications()
    assert.equal(confirmed.length, 2)
    assert.ok(confirmed.every(row => row.status === 'pending' && !row.attempts && !row.suspended))
    assert.ok(group('thumbnail_pdf').every(r => r.suspended && !r.attempts))
    assert.ok(group('summarize_pdf').every(r => r.status === 'retry' && r.attempts === 1))
    for (const item of [kept, revoked]) {
      const result = await inspect(item)
      assert.deepEqual(Object.keys(result), ['classification'])
      assert.equal(result.classification.keywords[0], 'orchard')
    }
    await share(revoked, false)
    await checkNotices(1)
    await request(path(revoked), undefined, { actor: recipient, status: 404 })
    await inspect(revoked, recipient, 404)
    return
  }
  for (const action of ['summarize_pdf', 'thumbnail_pdf']) {
    assert.deepEqual(group(action).map(d => d.status).sort(), ['skipped', 'success'])
    assert.ok(group(action).every(d => d.attempts === (action === 'summarize_pdf' ? 2 : 1)))
    assert.equal(group(action).find(d => d.status === 'skipped').reason, 'access_lost')
  }
  const result = await inspect(kept)
  assert.equal(result.summary.excerpts.map(s => s.text).join(' '), content)
  assert.deepEqual(result.summary.excerpts.map(s => s.page), [1, 1, 1])
  assert.equal(result.thumbnail.media_type, 'image/webp')
  const thumbnail = Buffer.from(result.thumbnail.base64, 'base64')
  assert.equal(thumbnail.toString('ascii', 8, 12), 'WEBP')
  if (mode === 'recovered') {
    for (let attempt = 0; attempt < 120; attempt++) {
      if ((await publications()).filter(row => ['success', 'skipped'].includes(row.status)).length === 4) break
      await sleep(200)
    }
    const preview = item => 'file-share/browser/thumbnail?agent_id=' + agent + '&uri=' + encodeURIComponent('file://' + item.file)
    const response = await fetch(api + preview(kept), {
      headers: { Authorization: 'Bearer ' + owner.token }, signal: AbortSignal.timeout(15000),
    })
    assert.equal(response.status, 200)
    assert.equal(response.headers.get('content-type'), 'image/webp')
    assert.deepEqual(Buffer.from(await response.arrayBuffer()), thumbnail)
    await request(preview(kept), undefined, { actor: witness, status: 404 })
    await request(preview(revoked), undefined, { status: 404 })
  }
  const confirmed = await publications()
  assert.equal(confirmed.length, 4)
  assert.equal(new Set(confirmed.map(row => row.occurrence_id)).size, 4)
  assert.equal(confirmed.filter(row => row.status === 'success').length, 2)
  assert.deepEqual(confirmed.filter(row => row.status === 'skipped').map(row => row.reason).sort(),
    ['access_lost', 'source_changed'])
  assert.equal(result.classification, undefined)
  await inspect(kept, witness, 404)
  await inspect(revoked, recipient, 404)
  assert.deepEqual(Object.keys(await inspect(revoked, owner)), ['classification'])
  assert.deepEqual(await inspect(other), {})
  await checkNotices(0)
  if (mode !== 'restart') await publish([])
  console.log('PDF ' + mode + ' verified independent retries, scoped results and revocation.')
}

async function subscriptions() {
  await publish([rule('subscribe', 'share.granted', 'immediate')])
  const project = await fixture()
  await project.share(1)
  for (let n = 0; n < 100 && !notices[0].length; n++) await sleep(10)
  await project.read(recipient, 200)
  assert.deepEqual(notices.map(list => list.length), [1, 0, 0], 'Only subscribed sessions may receive hints')
}

async function pause() {
  const project = await fixture()
  const rules = [
    rule('probe.gained', 'file.access_gained', 'low'),
    rule('probe.revoke', 'share.revoked', 'immediate'),
    rule('probe.failure', 'share.revoked', 'high'),
    rule('probe.normal', 'share.revoked', 'normal', 'refresh_dream'),
    rule('probe.low', 'share.revoked', 'low', 'refresh_dream'),
  ]
  const saved = await publish(rules)
  await project.share(1)
  await project.read(recipient, 200)
  await project.share(0)
  await project.read(recipient, 404)
  await checkNotices(1)
  const { queue, items, total } = await request(history)
  assert.equal(total, 4)
  assert.deepEqual([queue.high.total, queue.normal.total, queue.low.total], [1, 1, 2])
  const { direct } = await request(registry)
  assert.ok(direct.samples > 0 && direct.samples <= 1024)
  assert.ok(direct.p95_us >= direct.p50_us && direct.p50_us >= 0)
  assert.deepEqual([queue.high.ready, queue.normal.ready, queue.low.ready], [1, 1, 2])
  assert.ok(items.every(item => item.status === 'pending' && item.attempts === 0))
  assert.equal(new Set(items.filter(item => item.event_type === 'share.revoked').map(item => item.occurrence_id)).size, 1)
  const key = 'probe.failure'
  await toggle(key, 'suspend', saved.revision, { actor: witness, status: 403 })
  await toggle('missing', 'resume', saved.revision, { status: 404 })
  const stopped = await toggle(key, 'suspend', saved.revision, { peer: true })
  assert.equal(stopped.revision, saved.revision + 1)
  assert.deepEqual(stopped.propagation, { state: 'active', instances: 2, pending: 0 })
  const paused = (await request(history)).items
  assert.deepEqual(paused.filter(row => row.suspended).map(row => row.rule_key), [key])
  assert.ok(paused.every(row => row.attempts === 0))
  assert.deepEqual((await request(registry)).registry.rules,
    rules.map(r => r.key === key ? { ...r, enabled: false } : r))
  assert.deepEqual(await toggle(key, 'suspend', stopped.revision), stopped)
  await toggle(key, 'resume', saved.revision, { status: 409 })
  await toggle(key, 'resume', stopped.revision, { actor: witness, status: 403 })
  const resumed = await toggle(key, 'resume', stopped.revision)
  assert.equal(resumed.revision, stopped.revision + 1)
  assert.deepEqual((await request(registry, undefined, { peer: true })).registry.rules, rules)
  const restored = (await request(history)).items
  assert.deepEqual(restored.map(row => row.id), items.map(row => row.id))
  assert.ok(restored.every(row => !row.suspended && !row.attempts && row.ruleset_id === saved.revision))
  await publish(rules.map(r => ({ ...r, observe_only: true })))
  assert.ok((await request(history)).items.every(item => item.suspended))
}

async function resume() {
  const { registry: { rules }, direct, observations } = await request(registry)
  assert.equal(observations.length, rules.length)
  assert.ok(observations.every(o => o.count === 0), 'Projection synchronization must not generate facts')
  await sleep(1400)
  assert.ok((await request(history)).items.every(item => item.suspended && item.attempts === 0))
  await publish(rules.map(r => ({ ...r, observe_only: false })))
  let items
  for (let retry = 0; retry < 100; retry++) {
    items = (await request(history)).items
    if (items.every(item => ['success', 'skipped'].includes(item.status))) break
    await sleep(200)
  }
  assert.equal(items.length, 4)
  for (const item of items) {
    assert.equal(item.attempts, 1)
    if (item.event_type === 'file.access_gained') {
      assert.equal(item.status, 'skipped')
      assert.equal(item.reason, 'access_lost')
    } else assert.equal(item.status, 'success')
  }
  assert.deepEqual((await request(registry)).direct, direct)
  await checkNotices(1)
  console.log('One direct signal, three independent queued actions, stale access skipped, no replay or witness disclosure.')
}

// The very first mutation after acknowledgement must already use the rule.
async function propagation() {
  await publish([])
  const project = await fixture()
  await project.share(1)
  const { registry: previous } = await request(registry, undefined, { peer: true })
  const saved = await publish([rule('propagate', 'share.changed', 'immediate')])
  assert.deepEqual(saved.propagation, { state: 'active', instances: 2, pending: 0 })
  const start = performance.now()
  await request(registry, previous, { method: 'PUT', status: 409, peer: true })
  await project.share(1, 200, { peer: true, write: true })
  for (let n = 0; n < 200 && !notices[3].length; n++) await sleep(10)
  assert.deepEqual(notices.map(list => list.length), [0, 0, 0, 1, 0])
  const current = await request(registry, undefined, { peer: true })
  assert.equal(current.registry.revision, previous.revision + 1)
  assert.equal(current.direct.launched, 1)
  const latency = notices[3][0] - start
  console.log(JSON.stringify({ peer_first_signal_ms: Math.round(latency), changes: 1 }))
  assert.ok(latency < 2000, 'An idle, connected peer should not wait for the ten-second fallback poll')
}

async function laggingPeer() {
  const { registry: { revision, rules } } = await request(registry)
  assert.equal(rules[0].key, 'propagate')
  if (mode === 'suspend') {
    const saved = await toggle('propagate', 'suspend', revision, { status: 202 })
    assert.equal(saved.revision, revision + 1)
    assert.deepEqual(saved.propagation, { state: 'pending', instances: 2, pending: 1 })
    const current = await request(registry)
    assert.equal(current.registry.rules[0].enabled, false)
    assert.deepEqual(current.propagation, saved.propagation)
    return
  }
  // Only ask the publisher. A GET on the peer would refresh it on demand.
  let state
  for (let i = 0; i < 120; i++) {
    state = await request(registry)
    if (state.propagation.state === 'active') break
    await sleep(100)
  }
  assert.deepEqual(state.propagation, { state: 'active', instances: 2, pending: 0 })
  assert.equal(state.registry.revision, revision)
  const project = await fixture()
  await project.share(1)
  await project.share(1, 200, { peer: true, write: true })
  const peer = await request(registry, undefined, { peer: true })
  assert.equal(peer.direct.launched, 1, 'The suspended direct rule must not run again')
  assert.equal(peer.registry.revision, revision)
  console.log('A stalled peer kept suspension pending until it installed the new revision.')
}

async function lease() {
  const { registry: { revision }, propagation } = await request(registry)
  if (mode === 'fail') {
    // The peer can commit a change, but its own acknowledgement is rejected.
    const saved = await toggle('propagate', 'resume', revision, { peer: true, status: 202 })
    assert.equal(saved.revision, revision + 1)
    assert.equal(saved.propagation.state, 'unknown')
    const current = await request(registry)
    assert.equal(current.registry.revision, saved.revision)
    assert.equal(current.registry.rules[0].enabled, true)
    assert.deepEqual(current.propagation, { state: 'pending', instances: 2, pending: 1 })
    return
  }
  const project = await fixture()
  await project.share(1)
  if (mode === 'expired') {
    assert.deepEqual(propagation, { state: 'active', instances: 1, pending: 0 })
    await project.share(1, 503, { peer: true, write: true })
    // The rejected edit did not advance the version, even though its rule was direct.
    await project.share(1, 200, { write: true })
    await checkNotices(1)
    await toggle('propagate', 'suspend', revision)
    return
  }
  const peer = await request(registry, undefined, { peer: true })
  assert.deepEqual(peer.propagation, { state: 'active', instances: 2, pending: 0 })
  assert.equal(peer.registry.rules[0].enabled, false)
  await project.share(1, 200, { peer: true, write: true })
  assert.equal((await request(registry, undefined, { peer: true })).direct.launched, peer.direct.launched)
  console.log('An expired producer rolled back the edit and resumed on the latest suspended rule.')
}

async function slots() {
  const wake = (key, event) => rule(key, 'dream.' + event, 'immediate', 'wake_dream', 'dream')
  const slot = wake('open', 'slot_available')
  const signals = [slot, wake('candidate', 'candidate_ready'), wake('retry', 'retry_due')]
  if (mode === 'setup') {
    const { registry: { revision }, types } = await request(registry)
    for (const signal of signals) {
      const { options } = types.find(type => type.event === signal.event)
      assert.deepEqual(options, [{ level: 'immediate', actions: ['wake_dream'] }])
    }
    await request(registry, { revision, rules: [{ ...slot, level: 'low' }] }, { method: 'PUT', status: 422 })
    await publish([{ ...slot, key: 'wake' }, ...signals.map(r => ({ ...r, observe_only: true })),
      rule('slot.queue', 'share.granted', 'normal', 'refresh_dream')])
    return
  }
  const states = {
    opened: [true, 1, 0, 0, []],
    blocked: [false, 1, 1, 0, ['pending']],
    released: [true, 2, 1, 0, ['success']],
    failure: [true, 2, 2, 0, ['retry', 'success']],
    recovered: [true, 2, 2, 1, ['success', 'success']],
  }
  if (['blocked', 'failure'].includes(mode)) await (await fixture()).share(1)
  let observed, rows
  for (let n = 0; n < 100; n++) {
    const { slot_available, observations } = await request(registry)
    const totals = Object.fromEntries(observations.map(r => [r.rule, r.count]))
    rows = (await request(history)).items.filter(row => row.rule_key === 'slot.queue')
    observed = [slot_available, totals.open, totals.candidate, totals.retry, rows.map(row => row.status)]
    if (JSON.stringify(observed) === JSON.stringify(states[mode])) break
    await sleep(150)
  }
  assert.deepEqual(observed, states[mode])
  if (mode === 'blocked') assert.equal(rows[0].attempts, 0)
  if (mode === 'recovered') {
    assert.deepEqual(rows.map(row => row.attempts), [2, 1])
    await publish([])
    console.log('One opening per idle transition, two admissions and one timed retry.')
  }
}

function stats(values) {
  const sorted = values.toSorted((a, b) => a - b)
  const at = p => Number(sorted[Math.ceil(sorted.length * p) - 1].toFixed(2))
  return { p50: at(0.5), p95: at(0.95) }
}

// PostgreSQL's default prefix gives the backend PID and statement start in UTC.
// Count top-level requests in the sharing transaction, excluding other workers.
function reportTransactions(log) {
  const samples = new Map()
  const sessions = new Map()
  let group
  for (const line of log.split('\n')) {
    const marker = line.match(/SELECT 'event_probe_(baseline|observe|immediate|access|deferred|backlog|draining)_(1|100)'/)
    if (marker) {
      group = []
      samples.set(marker[1] + '_' + marker[2], group)
      continue
    }
    if (!group) continue
    const row = line.match(/^(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d+) UTC \[(\d+)\].*(?:statement|execute [^:]+): (.*)$/)
    if (!row) continue
    const [, time, pid, sql] = row
    if (sql === 'BEGIN') sessions.set(pid, { start: Date.parse(time + 'Z'), calls: 0, ruleReads: 0 })
    const tx = sessions.get(pid)
    if (!tx) continue
    tx.calls++
    if (/\bdream_event_rulesets\b/i.test(sql)) tx.ruleReads++
    if (sql.startsWith('UPDATE projects SET updated_at=')) tx.share = true
    if (sql === 'COMMIT' || sql === 'ROLLBACK') {
      if (tx.share && sql === 'COMMIT') {
        assert.equal(tx.ruleReads, 0, 'Routing a project change must use the installed registry')
        group.push({ ms: Date.parse(time + 'Z') - tx.start, calls: tx.calls })
      }
      sessions.delete(pid)
    }
  }
  assert.equal(samples.size, 14)
  for (const [key, values] of samples) {
    assert.equal(values.length, 20, key + ' transactions: ' + values.length)
    const [mode, size] = key.split('_')
    const calls = values.map(v => v.calls)
    const baseline = samples.get('baseline_' + size)
    assert.deepEqual(calls, baseline.map(v => v.calls + (mixed(mode) ? 1 : 0)))
    console.log(JSON.stringify({ mode, recipients: Number(size), transaction_ms: stats(values.map(v => v.ms)),
      sql_grant: calls[0], sql_revoke: calls[1] }))
  }
}

function mixed(mode) {
  return ['deferred', 'backlog', 'draining'].includes(mode)
}

async function measure(n) {
  // Keep the mixed registry live from the first admission to the end of
  // recovery. Retiring a rule between claim and apply interrupts that lease.
  const continuing = mode === 'backlog' || mode === 'draining'
  if (!continuing) await publish([])
  const project = await fixture()
  const routes = ['granted', 'revoked'].map(event => rule(event, 'share.' + event, 'immediate'))
  // Use distinct rule keys per cohort and an effect distinct from the direct file
  // signal so that draining older actions cannot skew the socket timings.
  const delayed = routes.map(r => rule(r.key + '.queue.' + n, r.event, 'normal', 'refresh_dream'))
  const rules = {
    baseline: [], observe: [...routes, ...delayed].map(r => ({ ...r, observe_only: true })),
    immediate: routes,
    access: ['gained', 'lost'].map(event => rule(event, 'file.access_' + event, 'immediate')),
  }
  if (!continuing) await publish(mixed(mode) ? [...routes, ...delayed] : rules[mode])
  const initial = await request(registry)
  const previous = await request(history)
  const outstanding = q => q.normal.ready + q.normal.running
  const before = outstanding(previous.queue)
  if (mode === 'backlog') assert.equal(before, 20 * n)
  else if (mode === 'draining') assert.ok(before > 0)
  else assert.equal(before, 0)
  const samples = []
  const signals = []
  const live = mode === 'immediate' || mode === 'access' || mixed(mode)
  for (let i = 0; i < 20; i++) {
    // Same spacing across modes, outside HTTP timings. Include two Dream
    // polls and keep the final 200 access checks within the normal HTTP quota.
    await sleep(n === 100 ? 1000 : 100)
    const granting = i % 2 === 0
    const start = performance.now()
    await project.share(granting ? n : 0)
    samples.push(performance.now() - start)
    if (live) {
      await checkNotices(i + 1)
      signals.push(Math.max(notices[0][i], notices[1][i]) - start)
    }
    // Sample one reader after each command, then exercise the last complete
    // grant/revoke pair for every recipient. Keep reads outside HTTP timings.
    const subjects = i >= 18 ? readers.slice(0, n) : [recipient]
    for (let offset = 0; offset < subjects.length; offset += 4) {
      await Promise.all(subjects.slice(offset, offset + 4).map(actor => project.read(actor, granting ? 200 : 404)))
    }
  }
  await project.read(witness, 404)
  await checkNotices(live ? 20 : 0)
  const state = await request(registry)
  assert.equal(state.direct.failed, 0)
  assert.equal(state.direct.launched - initial.direct.launched, live ? n * 20 : 0)
  assert.deepEqual(state.observations.map(row => row.count), mode === 'observe' ? Array(4).fill(n * 10) : [])
  const { total, queue } = await request(history)
  const queued = total - previous.total
  assert.equal(queued, mixed(mode) ? 20 * n : 0)
  const completed = before + queued - outstanding(queue)
  if (mode === 'draining') {
    assert.ok(completed > 0, 'No queue progress during the recovery measurement')
    if (n === 100) assert.ok(completed > queued, 'Recovery must reduce the existing backlog under load')
  } else assert.equal(completed, 0)
  console.log(JSON.stringify({ mode, recipients: n, commands: samples.length, http_ms: stats(samples),
    signal_ms: live ? stats(signals) : null, denied: 9 + n, queued, initial_ready_or_running: before, completed }))
}

try {
  const actors = stage === 'refresh' ? [recipient, witness, owner] : [recipient, recipient, witness]
  if (crossInstance) {
    notices.push([], [])
    actors.push(recipient, witness)
  }
  await Promise.all(actors.map(connect))
  if (stage === 'commands') {
    const { commands } = await import('./events-commands.mjs')
    await commands({ request, publish, rule, history, agent, owner, witness, fixture, command,
      work: mode, calendar: argument, engine: Number(launched) })
  } else if (stage === 'diagnostics') {
    await diagnostics()
  } else if (stage === 'admin') {
    await request(registry, undefined, { actor: witness, status: 403 })
    await request(history, undefined, { actor: witness, status: 403 })
    await request(registry + '/diagnostics', undefined, { actor: witness, status: 403 })
    const item = await fixture()
    await publish(['admin.failed', 'admin.sibling'].map(key => rule(key, 'share.granted', 'normal', 'refresh_dream')))
    await item.share(1)
  } else if (stage === 'cache' && argument === 'setup') {
    await publish([rule('cache.active', 'project.task.created', 'immediate', 'wake_dream')])
  } else if (stage === 'cache') {
    const first = await request(registry)
    for (let i = 1; i < 10; i++) {
      const current = await request(registry)
      assert.deepEqual(current.registry, first.registry)
      assert.deepEqual(current.types, first.types)
    }
  } else if (stage === 'expired') await expiredLease()
  else if (stage === 'remote') await remoteFiles()
  else if (stage === 'webdav') await webdav()
  else if (stage === 'remote-read') await remoteRead()
  else if (stage === 'domains') await domains()
  else if (stage === 'late') await lateCommit()
  else if (stage === 'rollback') await rollback()
  else if (stage === 'pause') await pause()
  else if (stage === 'resume') await resume()
  else if (stage === 'propagation') await propagation()
  else if (stage === 'lag') await laggingPeer()
  else if (stage === 'lease') await lease()
  else if (stage === 'slots') await slots()
  else if (stage === 'pdf') await pdfPilot()
  else if (stage === 'subscriptions') await subscriptions()
  else if (stage === 'lifecycle') await lifecycle()
  else if (stage === 'order') await commitOrder()
  else if (stage === 'recovery') await recovery()
  else if (stage === 'refresh') await refresh()
  else if (stage === 'priorities') await priorities()
  else if (stage === 'measure') await measure(Number(argument))
  else assert.fail('Unknown probe stage')
} finally {
  for (const socket of sockets) socket.close()
}
