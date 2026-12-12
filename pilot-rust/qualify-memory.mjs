import assert from 'node:assert/strict'
import { randomBytes } from 'node:crypto'
import { setTimeout as sleep } from 'node:timers/promises'

const origin = 'http://frontend:8484'
const agent = Number(process.env.PILOT_AGENT_ID)
assert.ok(Number.isInteger(agent) && agent > 0)
const headers = { origin, 'content-type': 'application/json', 'x-editorial-profile-version': '1' }
async function post(path, body) {
  const response = await fetch(origin + '/api/' + path, {
    method: 'POST', headers, body: JSON.stringify(body), signal: AbortSignal.timeout(10000),
  })
  assert.ok(response.ok, path + ' HTTP ' + response.status)
  return response.json()
}
const { access_token: token } = await post('auth/login-json', {
  email: process.env.PILOT_USER, password: process.env.PILOT_PASSWORD,
})
assert.ok(token)
headers.authorization = 'Bearer ' + token

// A fresh synthetic note on every run rules out a stale projection.
const tag = Array.from(randomBytes(10), byte => String.fromCharCode(97 + (byte % 26))).join('')
const text = 'Les astres voyagent ' + tag
const create = content => post('memory/items', {
  owner_agent_id: agent, node_kind: 'memory', media_type: 'text/html',
  payload: { text: '<p>' + content + '</p>' },
})
const { id } = await create(text)
assert.ok(id)
const browse = hybrid => post('memory/browse', {
  agent_id: agent, node_kinds: ['memory'], query: 'celestial orbit', hybrid,
  temporal: { target_at: new Date().toISOString(), lookahead_hours: 0 }, limit: 500,
})
const find = page => page.hits.find(hit => hit.item.id === id)
assert.equal(find(await browse(false)), undefined)
const deadline = Date.now() + 45000
for (;;) {
  const page = await browse(true)
  const match = find(page)
  if (match) {
    assert.equal(page.degradation_reason, null)
    assert.equal(match.excerpt, text)
    console.log('Mémoire via Nginx et Rust, note absente en recherche littérale puis retrouvée en mode hybride.')
    break
  }
  assert.ok(Date.now() < deadline, 'La note est absente du rappel hybride après 45 secondes.')
  await sleep(1000)
}
assert.equal((await create(text)).id, id)
const distinct = await create('Le jardin fleurit ' + tag)
assert.ok(distinct.id && distinct.id !== id)
console.log('Après indexation, le doublon conserve son identifiant et une note distincte est créée.')
