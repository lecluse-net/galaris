import { seedAccount } from '../account.mjs'
import { randomUUID } from 'node:crypto'
import { once } from 'node:events'
import { createServer } from 'node:http'
import { test, expect } from '@playwright/test'
import { collectPageErrors } from '../page-errors.mjs'
import { createDocument } from '../documents.mjs'

// Exercise the assembled shell and real APIs: a domain must not fetch its
// neighbour's administrative catalogue merely to display existing records.
const cases = [
  ['AGENT_ACCESS', '/agent'], ['AGENT_EDIT', '/agent'],
  ['WORK_PURGE', '/params/logs'], ['LLM_CALL_PURGE', '/params/logs'], ['INCIDENT_PURGE', '/params/logs'],
  ['CHAT_ACCESS', '/chat'], ['CHAT_SEND', '/chat', ['CHAT_ACCESS']], ['CHAT_MANAGE', '/chat', ['CHAT_ACCESS']],
  ['CHAT_CALL', '/chat', ['CHAT_ACCESS']], ['CHAT_IMPERSONATE', '/chat', ['CHAT_ACCESS']],
  ...[
    ['CONTACT', '/memory/contacts'], ['MEMORY', '/memory'],
    ['DOCUMENT', '/documents'], ['FILE', '/files'],
    ['GOAL', '/goal'], ['GOAL_CONFIG', '/goal'], ['SKILL', '/skill'],
    ['TOPIC', '/topic'], ['WORK', '/work?tab=work'],
    ['LLM_PROVIDER', '/llm?tab=providers'], ['LLM_MODEL', '/llm?tab=models'],
    ['LLM_PROFILE', '/llm?tab=profiles'], ['SERVICE', '/services?tab=tools'],
    ['CONNECTION', '/services?tab=connections'], ['MAIL', '/connection/mail'],
    ['CALENDAR', '/connection/calendars'],
  ].flatMap(([prefix, path]) => ['ACCESS', 'EDIT'].map(suffix => [`${prefix}_${suffix}`, path])),
  // DbAdmin upgrades legacy Dataset roles to the corresponding Document privilege.
  ['DATASET_READ', '/dataset', ['DOCUMENT_ACCESS']], ['DATASET_EDIT', '/dataset', ['DOCUMENT_EDIT']],
  ['PROCESS_READ', '/process'], ['PROCESS_EDIT', '/process'],
  ['FILE_INDEX_ACCESS', '/params/files'], ['FILE_INDEX_RUN', '/params/files'],
  ['CONVERSATION_ACCESS', '/work?tab=conversations'], ['CONVERSATION_CONTROL', '/work?tab=conversations'],
  ['VOICE_HISTORY_ACCESS', '/work?tab=voice'], ['VOICE_HISTORY_CONTROL', '/work?tab=voice'],
  ['LLM_CALL_ACCESS', '/work?tab=llm'], ['LLM_CALL_CONTROL', '/work?tab=llm'],
  ['PERMISSION_ACCESS', '/permissions'], ['PERMISSION_DECIDE', '/permissions'],
  ['DASHBOARD_ACCESS', '/dashboard'],
  ...[
    ['PARAMS', 'system'], ['LANGUAGE_CONFIG', 'language'], ['MESSAGING_CONFIG', 'messaging'],
    ['MEMORY_CONFIG', 'memory'], ['VOICE_CONFIG', 'voice'], ['AUDIO_CONFIG', 'audio'],
    ['PROCESS_CONFIG', 'processes'], ['WORK_CONFIG', 'work_items'], ['SEARCH_CONFIG', 'search'],
    ['JANUS_CONFIG', 'janus'], ['INSTRUCTION_CONFIG', 'instructions'], ['LOG_CONFIG', 'logs'],
    ['HARNESS_CONFIG', 'harnesses'],
  ].flatMap(([prefix, slug]) => ['ACCESS', 'EDIT'].map(suffix => [`${prefix}_${suffix}`, `/params/${slug}`])),
  ['DREAM_CONFIG_ACCESS', '/params/dream'], ['DREAM_EDIT', '/params/dream'],
  ['DREAM_ACCESS', '/dream', ['AGENT_MANAGE_ALL']],
  ['BROWSER_CONFIG_ACCESS', '/browser/settings'], ['BROWSER_CONFIG_EDIT', '/browser/settings'],
  ['DOCUMENT_ADMIN', '/documents'], ['DATASET_ADMIN', '/dataset', ['DOCUMENT_ADMIN']], ['MEMORY_ADMIN', '/memory'],
  ['PROCESS_ADMIN', '/process'], ['SKILL_ASSIGN', '/skill'], ['PERMISSION_REVOKE', '/permissions'],
  ['INCIDENT_ACCESS', '/incident'], ['INCIDENT_EDIT', '/incident'],
  ...['READ_USER', 'CREATE_USER', 'UPDATE_USER', 'DELETE_USER',
    'READ_ROLE', 'MANAGE_ROLE', 'READ_PRIVILEGE', 'MANAGE_PRIVILEGE', 'READ_ASSIGNMENT', 'MANAGE_ASSIGNMENT',
  ].map(code => [code, '/users']),
  ['TEAM_ACCESS', '/team'], ['TEAM_EDIT', '/users?tab=teams', ['TEAM_ACCESS']], ['TEAM_MEMBERS_EDIT', '/users?tab=teams', ['TEAM_ACCESS']],
  ...[
    ['EVALUATION', 'ai-evaluations'], ['PROCESS_EVALUATION', 'processes'],
    ['DISPATCHER_EVALUATION', 'dispatcher'], ['PLANNER_EVALUATION', 'planner'],
    ['TOPIC_CLASSIFICATION_EVALUATION', 'topic-detection'], ['MEMORY_EXTRACTION_EVALUATION', 'memory-extraction'],
    ['OUTCOME_REFLECTION_EVALUATION', 'learning'], ['GOAL_TRACKING_EVALUATION', 'goal-tracking'],
    ['WORK_EXECUTOR_EVALUATION', 'work-executor'], ['CONVERSATION_EXECUTOR_EVALUATION', 'conversation-executor'],
    ['VOICE_EXECUTOR_EVALUATION', 'voice-executor'],
  ].flatMap(([prefix, slug]) => ['ACCESS', 'EDIT'].map(suffix => [`${prefix}_${suffix}`, `/lab/${slug}`])),
]

let roleSession
let documentReference
// The seeded providers point to the browser container. Only their upstream
// model list is synthetic. The application still handles discovery and RBAC.
let restoreDefaultProvider
const modelName = 'Synthetic discovery model'
const provider = createServer((request, response) => {
  if (request.method !== 'GET' || request.url !== '/v1/models') return response.writeHead(404).end()
  response.writeHead(200, { 'Content-Type': 'application/json' })
  response.end(JSON.stringify({ data: [{ id: 'synthetic-dispatch', name: modelName }] }))
})
const roles = new Map()
const checked = async response => {
  expect(response.ok(), await response.text()).toBeTruthy()
  return response.json()
}

test.beforeAll(async ({ request, playwright, baseURL }) => {
  const fixture = await seedAccount()
  const session = await checked(await request.post('/api/auth/login-json', { data: { email: fixture.email, password: fixture.password } }))
  const headers = { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
  const suffix = randomUUID()
  const credentials = { email: `synthetic-domains-${suffix}@example.com`, password: 'Synthetic-domains-123!' }
  const user = await checked(await request.post('/api/auth/users', { headers, data: { ...credentials, language: 'en' } }))
  const catalogue = await checked(await request.get('/api/authorize/privileges', { headers }))
  for (const [code, , extra = []] of cases) {
    const privilege = catalogue.find(item => item.code === code)
    expect(privilege, code).toBeTruthy()
    const role = await checked(await request.post('/api/authorize/roles', { headers, data: { code: `domain-${suffix}-${code}` } }))
    await checked(await request.post(`/api/authorize/roles/${role.id}/privileges`, { headers, data: { privilege_ids: [privilege.id, ...extra.map(code => catalogue.find(item => item.code === code).id)] } }))
    await checked(await request.post('/api/authorize/assignments', { headers, data: { user_id: user.id, role_id: role.id, is_default: roles.size === 0 } }))
    roles.set(code, role.id)
  }
  const owner = await checked(await request.get(`/api/agents/${fixture.agent_id}`, { headers }))
  const agent = await checked(await request.post('/api/agents', { headers, data: { user_id: user.id, title_id: owner.title_id,
    code: `domain-${suffix}`, first_name: 'Synthetic', last_name: 'Domain operator' } }))
  // Memory can contain document references even when this role cannot use Documents.
  const document = await checked(await createDocument(request, { headers, data: {
    owner_agent_id: agent.id, title: `Synthetic domain reference ${suffix}`,
    payload: { text: '<p>Synthetic reference content</p>' },
  } }))
  documentReference = { id: document.id, title: document.title, agentId: agent.id }
  // This journey rejects every failed API read, including optional avatar reads.
  const avatar = await request.post(`/api/agents/${agent.id}/avatar`, { headers, multipart: {
    file: { name: 'synthetic-avatar.png', mimeType: 'image/png', buffer: Buffer.from(
      'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR4nGP8/x8AAwMCAHwG0LwAAAAASUVORK5CYII=', 'base64') },
  } })
  expect(avatar.status(), await avatar.text()).toBe(204)
  // The unconfigured installation default otherwise contacts an external
  // catalogue before the page can select the first local provider.
  const catalog = await checked(await request.get('/api/llm-providers/catalog', { headers }))
  if (catalog.items.some(item => item.code === 'openrouter' && item.connection?.is_active)) {
    const setActive = async (client, active) => {
      const result = await client.put('/api/llm-providers/catalog/openrouter', { headers, data: { is_active: active } })
      expect(result.ok(), await result.text()).toBeTruthy()
    }
    await setActive(request, false)
    restoreDefaultProvider = client => setActive(client, true)
  }
  provider.listen(9108, '0.0.0.0')
  await once(provider, 'listening')
  // Use a separate cookie jar so the operator login cannot sign out the
  // administrator that restores the provider after the last scenario.
  const operator = await playwright.request.newContext({ baseURL })
  try {
    roleSession = await checked(await operator.post('/api/auth/login-json', { data: credentials }))
  } finally { await operator.dispose() }
})

test.afterAll(async ({ request }) => {
  if (provider.listening) {
    const closed = once(provider, 'close')
    provider.close()
    provider.closeAllConnections()
    await closed
  }
  await restoreDefaultProvider?.(request)
})

for (const [code, path] of cases) test(`${code} opens its function without neighbouring privileges`, async ({ page }) => {
  const active = await checked(await page.request.post('/api/authorize/switch-role', {
    headers: { Authorization: `Bearer ${roleSession.access_token}` }, data: { role_id: roles.get(code) },
  }))
  if (path === '/memory') {
    // Wait for the actual asynchronous Document projection before opening the page.
    await expect.poll(async () => {
      const result = await checked(await page.request.post('/api/memory/browse', {
        headers: { Authorization: `Bearer ${active.access_token}` },
        data: { agent_id: documentReference.agentId, query: documentReference.title, limit: 50 },
      }))
      return result.hits.some(hit => hit.item.id === documentReference.id)
    }, { timeout: 30_000 }).toBe(true)
  }
  await page.addInitScript(token => localStorage.setItem('access_token', token), active.access_token)
  const errors = collectPageErrors(page)
  const failures = []
  page.on('response', response => {
    const pathname = new URL(response.url()).pathname
    if (pathname.startsWith('/api/') && response.status() >= 400 && pathname !== '/api/auth/refresh') failures.push(`${response.status()} ${pathname}`)
  })
  await page.goto(path)
  await expect(page.locator('.q-page')).toBeVisible()
  if (path === '/llm?tab=providers') await expect(page.getByText(modelName, { exact: true })).toBeVisible()
  if (path === '/memory') await expect(page.getByText(documentReference.title, { exact: true })).toBeVisible()
  if (path === '/dataset') {
    await expect(page).toHaveURL(url => url.pathname === '/documents' && url.searchParams.get('type') === 'data')
  } else if (path === '/params/audio') {
    await expect(page).toHaveURL(url => url.pathname === '/params/instructions')
  } else if (path === '/team') {
    await expect(page).toHaveURL(url => url.pathname === '/users' && url.searchParams.get('tab') === 'teams')
    await expect(page.getByRole('tab', { name: 'Teams', exact: true })).toHaveAttribute('aria-selected', 'true')
    await expect(page.getByRole('tab')).toHaveCount(1)
  } else {
    await expect(page).toHaveURL(new RegExp(new URL(path, 'http://test').pathname.replaceAll('/', '\\/')))
  }
  await errors.settle()
  expect(failures).toEqual([])
  expect(errors()).toEqual([])
})
