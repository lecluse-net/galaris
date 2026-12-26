import { fixtureClient, loginViaPage } from './account.mjs'
import { collectPageErrors } from './page-errors.mjs'
import { publishedFiles, expect } from './progressive-chat.mjs'

export async function checked(response) {
  expect(response.ok(), await response.text()).toBeTruthy()
  return response.json()
}

export async function scenario(page, request, progressiveChat, variables, route) {
  const errors = collectPageErrors(page)
  const account = await progressiveChat.seed('internal', route?.nodes.some(node => node.kind === 'task'))
  const agent = account.agent_id
  const db = fixtureClient()
  await db.connect()
  try {
    const policy = await db.query(`INSERT INTO connection_function_state
      (connection_id,capability_kind,function_name,enabled,state)
      SELECT c.id,'tool','process_start_conversation',true,'enabled' FROM connections c
      JOIN services s ON s.id=c.service_id WHERE c.agent_id=$1 AND c.active AND s.code='process'
      ON CONFLICT ON CONSTRAINT uq_connection_function DO UPDATE SET enabled=true,state='enabled'`, [agent])
    expect(policy.rowCount).toBe(1)
  } finally { await db.end() }
  const { access_token } = await checked(await loginViaPage(page, account))
  const headers = { Authorization: `Bearer ${access_token}` }
  const names = variables.map(field => field.name)
  const definition = await checked(await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: agent, title: 'Synthetic expense review', owner: 'agent', graph: {
      schema_version: 'galaris.bpmn/v2', variables,
      nodes: [{ id: 'start', kind: 'start', inputs: names }, { id: 'done', kind: 'end', outputs: names }],
      flows: [{ id: 'ready', source: 'start', target: 'done' }],
      ...route,
    },
  } }))
  const workflow = { workflow_id: definition.code }
  const room = account.rooms[0]
  await page.goto(`/chat?room=${room}`)
  const composer = page.locator('.composer-fields textarea')
  await expect(composer).toBeVisible()
  async function send(text, expected) {
    if (text) await composer.fill(text)
    await composer.press('Enter')
    await expect(page.locator('.message-timeline')).toContainText(expected, { timeout: 30_000 })
  }
  const runs = async () => (await checked(await request.get(`/api/processes/runs?process_id=${definition.id}`, { headers }))).items
  const inspect = async id => checked(await request.get(`/api/processes/internal/runs/${id}`, { headers }))
  async function completion(id, expected) {
    const inbox = fixtureClient()
    await inbox.connect()
    try {
      const read = async () => (await inbox.query(`
        SELECT m.text, m.metadata->'resource_uris' AS resources
        FROM conversation_process_links l JOIN messenger_messages m ON m.id=l.notification_message_id
        WHERE l.process_run_id=$1 AND l.notification_state='DELIVERED'
          AND m.messenger_room_id=$2 AND m.direction='outbound' AND m.deleted_at IS NULL`,
      [id, room])).rows
      await expect.poll(async () => (await read()).length).toBe(1)
      const [message] = await read()
      expect((message.resources ?? []).slice().sort()).toEqual(expected.map(item => item.uri).sort())
      for (const { name } of expected) expect(message.text).toContain(name)
      await expect(page.locator('.message-timeline')).toContainText('Synthetic expense review — terminé.')
    } finally { await inbox.end() }
  }
  return { headers, room, agent, workflow, runs, inspect, send, completion, errors }
}

// The correction can happen in Chat or on the same reserved run.
export async function collectExpense({ page, request, progressiveChat }, {
  graph, correctInPanel = false, replies = [], activities,
} = {}) {
  const { variables = [], ...route } = graph ?? {}
  const defaults = Object.fromEntries(variables.filter(field => field.default).map(field => [field.name, field.default]))
  const context = await scenario(page, request, progressiveChat, [
    { name: 'amount', type: 'int', nullable: false },
    { name: 'day', type: 'date', nullable: false },
    { name: 'policy', type: 'Document', document_format: 'text', nullable: false },
    { name: 'invoice', type: 'File', mime_type: 'text/plain', nullable: false },
    { name: 'note', type: 'string', nullable: true },
    ...variables,
  ], graph && route)
  const { headers, room, agent, workflow, runs, inspect, send } = context
  const title = 'Synthetic expense policy'
  const { id: owner } = await checked(await request.get('/api/auth/me', { headers }))
  // The user can see both documents. Only the shared copy is searchable
  // on behalf of both the requester and the agent.
  await checked(await request.post('/api/documents', { headers, data: {
    title, owner_kind: 'user', owner_id: owner, actor_agent_id: agent, document_format: 'text', folder: '',
  } }))
  const document = await checked(await request.post('/api/documents', { headers, data: {
    title, owner_kind: 'agent', owner_id: agent, actor_agent_id: agent, document_format: 'text', folder: '',
  } }))
  const sharing = `/api/documents/${document.id}/sharing`
  const current = await checked(await request.get(sharing, { headers }))
  await checked(await request.put(sharing, { headers, data: {
    kind: 'user', id: owner, can_write: false, expected_lock_version: current.lock_version,
  } }))
  const policy = `document://${document.id}`
  const collect = values => ({ action: 'collect', launch_requested: true, single_launch: true, values })
  let id, invoice
  progressiveChat.processSteps([
    () => ({ tool: 'process_prepare', args: workflow }),
    () => collect({ amount: 0, day: '2026-02-29', note: null }),
    ({ receipt }) => {
      const state = receipt()
      expect(state.status).toBe('collecting')
      expect(state.missing.sort()).toEqual(['day', 'invoice', 'note', 'policy'])
      expect(state.input).toEqual({ ...defaults, amount: { type: 'int', value: 0 } })
      expect(state.instruction).toContain('file_search')
      id = state.run_id
      return { tool: 'file_search', args: { uri: 'document://', query: title, mode: 'name' } }
    },
    ({ receipt }) => {
      expect(receipt().hits.map(hit => hit.resource.uri)).toEqual([policy])
      return { tool: 'file_info', args: { uri: policy } }
    },
    ({ receipt }) => {
      expect(receipt().uri).toBe(policy)
      return { tool: 'process_prepare', args: { ...workflow, input: { policy } } }
    },
    ({ messages }) => {
      expect(JSON.stringify(messages)).toContain(policy)
      return collect({ amount: 0, day: '2026-02-29', note: null })
    },
    ({ receipt }) => {
      const state = receipt()
      expect(state.status).toBe('collecting')
      expect(state.missing.sort()).toEqual(['day', 'invoice', 'note'])
      expect(state.issues.day).toBeTruthy()
      expect(state.issues.note).toBeTruthy()
      expect(state.input).toEqual({ ...defaults, amount: { type: 'int', value: 0 }, policy: { type: 'Document', value: policy } })
      expect(state.run_id).toBe(id)
      return 'J’ai trouvé la procédure. Il manque la date correcte, la facture et le commentaire.'
    },
    () => ({ tool: 'process_prepare', args: workflow }),
    ({ messages }) => {
      expect(JSON.stringify(messages)).toContain(policy)
      if (correctInPanel) expect(JSON.stringify(messages)).toContain('2026-02-28')
      const correction = correctInPanel ? { note: null } : { day: '2026-02-28', note: null }
      return { ...collect(correction), null_evidence: { note: 'aucun commentaire' } }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ run_id: id, status: 'collecting', missing: ['invoice'], issues: {} })
      return 'Il manque uniquement la facture.'
    },
    () => ({ tool: 'process_prepare', args: workflow }),
    async ({ messages }) => {
      const uri = await invoice
      expect(JSON.stringify(messages)).toContain(uri)
      return collect({ invoice: uri })
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', missing: [], issues: {}, run_id: id })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ run_id: id, started: true })
      return 'Le dossier complet a démarré.'
    },
    ...replies,
  ], activities)
  await send('Lance une fois la vérification des dépenses de 0 € du 29 février 2026. Retrouve la procédure de dépenses.', 'J’ai trouvé la procédure.')
  expect((await inspect(id)).nodes).toHaveLength(0)
  expect((await runs()).map(row => row.id)).toEqual([id])
  if (correctInPanel) {
    await page.goto(`/process/internal/run/${id}`)
    await page.getByRole('button', { name: 'Compléter day', exact: true }).click()
    await page.locator('form input[type=date][aria-label=day]').fill('2026-02-28')
    const correcting = page.waitForResponse(response =>
      response.url().endsWith(`/api/processes/internal/runs/${id}/inputs`) && response.request().method() === 'PATCH')
    await page.getByRole('button', { name: 'Enregistrer la donnée', exact: true }).click()
    const saved = await checked(await correcting)
    expect(saved.data.day).toEqual({ type: 'date', value: '2026-02-28' })
    await page.goto(`/chat?room=${room}`)
    await expect(page.locator('.message-timeline')).toContainText('J’ai trouvé la procédure.')
    await send('Je n’ai aucun commentaire.', 'Il manque uniquement la facture.')
  } else {
    await send('Correction, le 28 février 2026. Je n’ai aucun commentaire.', 'Il manque uniquement la facture.')
  }
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  invoice = publishedFiles(page, room).then(files => files[0].uri)
  await page.locator('.composer-shell input[type=file]').setInputFiles({
    name: 'invoice.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice for zero.'),
  })
  await send('', 'Le dossier complet a démarré.')
  return { ...context, id, policy, title, invoice: await invoice }
}
