import { fixtureClient, loginViaPage } from '../account.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { humanRequestRoom, test, expect } from '../progressive-chat.mjs'

async function checked(response) {
  expect(response.ok(), await response.text()).toBeTruthy()
  return response.json()
}

async function scenario(page, request, progressiveChat, variables, route) {
  const errors = collectPageErrors(page)
  const account = await progressiveChat.seed()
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
  await page.addLocatorHandler(notificationPrompt(page), prompt =>
    prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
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

test('Chat searches for a missing document, corrects one field and starts only after the final attachment', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { headers, room, agent, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'amount', type: 'int', nullable: false },
    { name: 'day', type: 'date', nullable: false },
    { name: 'policy', type: 'Document', document_format: 'text', nullable: false },
    { name: 'invoice', type: 'File', mime_type: 'text/plain', nullable: false },
    { name: 'note', type: 'string', nullable: true },
  ])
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
      expect(state.input).toEqual({ amount: { type: 'int', value: 0 } })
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
      expect(state.input).toEqual({ amount: { type: 'int', value: 0 }, policy: { type: 'Document', value: policy } })
      expect(state.run_id).toBe(id)
      return 'J’ai trouvé la procédure. Il manque la date correcte, la facture et le commentaire.'
    },
    () => ({ tool: 'process_prepare', args: workflow }),
    ({ messages }) => {
      expect(JSON.stringify(messages)).toContain(policy)
      return { ...collect({ day: '2026-02-28', note: null }), null_evidence: { note: 'aucun commentaire' } }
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
  ])
  await send('Lance une fois la vérification des dépenses de 0 € du 29 février 2026. Retrouve la procédure de dépenses.', 'J’ai trouvé la procédure.')
  expect((await inspect(id)).nodes).toHaveLength(0)
  expect((await runs()).map(row => row.id)).toEqual([id])
  await send('Correction, le 28 février 2026. Je n’ai aucun commentaire.', 'Il manque uniquement la facture.')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  invoice = page.waitForResponse(response => response.request().method() === 'POST'
    && response.url().endsWith(`/api/chat/rooms/${room}/attachments`)).then(checked).then(message => message.files[0].uri)
  await page.locator('.composer-shell input[type=file]').setInputFiles({
    name: 'invoice.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice for zero.'),
  })
  await send('', 'Le dossier complet a démarré.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  const run = await inspect(id)
  expect(run.nodes.map(step => step.node_key)).toEqual(['start', 'done'])
  expect(run.output).toEqual({
    amount: { type: 'int', value: 0 }, day: { type: 'date', value: '2026-02-28' },
    policy: { type: 'Document', value: policy }, invoice: { type: 'File', value: await invoice },
    note: { type: 'string', value: null },
  })
  await completion(id, [{ name: title, uri: policy }, { name: 'invoice.txt', uri: await invoice }])
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('withdrawing consent, changing the subject and cancelling never release the waiting process', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { workflow, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    { name: 'approved', type: 'bool', nullable: false },
    { name: 'note', type: 'string', nullable: true },
  ])
  let id
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  progressiveChat.processSteps([
    prepare,
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { approved: false } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', missing: ['note'], started: false })
      id = receipt().run_id
      return 'Faut-il ajouter une note ?'
    },
    prepare,
    () => ({ action: 'collect', launch_requested: false, single_launch: false, values: { note: 'To check' } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', missing: [], launch_requested: false, run_id: id })
      return 'Dossier complet, en attente de ton accord.'
    },
    prepare,
    () => ({ action: 'unrelated', launch_requested: false, values: { approved: true } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'unrelated', started: false })
      return 'La réunion est un sujet distinct.'
    },
    prepare,
    () => ({ action: 'cancel', launch_requested: false }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'cancelled', run_id: id, started: false })
      return 'La préparation est annulée.'
    },
  ])
  await send('Lance la vérification des dépenses non approuvées.', 'Faut-il ajouter une note')
  await send('Mets « To check » dans la note, mais attends mon accord.', 'Dossier complet')
  const complete = await inspect(id)
  expect(complete).toMatchObject({ status: 'waiting', nodes: [], data: {
    approved: { type: 'bool', value: false }, note: { type: 'string', value: 'To check' },
  } })
  await send('Oui pour la réunion de demain.', 'un sujet distinct')
  expect((await inspect(id)).data).toEqual(complete.data)
  await send('Annule la préparation du processus.', 'préparation est annulée')
  expect(await inspect(id)).toMatchObject({ status: 'cancelled', nodes: [], data: complete.data })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat resumes manual corrections and a run attachment at the latest revision', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { headers, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'day', type: 'date', nullable: false },
    { name: 'invoice', type: 'File', mime_type: 'text/plain', nullable: false },
    { name: 'counts', type: 'array', nullable: false },
  ])
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  let id, revision, attachment
  progressiveChat.processSteps([
    prepare,
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: {
      day: '2026-03-05', invoice: 'file://00000000-0000-4000-8000-000000000022',
    } }),
    ({ receipt }) => {
      const state = receipt()
      expect(state.status).toBe('collecting')
      expect(state.missing.sort()).toEqual(['counts', 'invoice'])
      expect(state.issues.invoice).toBeTruthy()
      expect(state.input).toEqual({ day: { type: 'date', value: '2026-03-05' } })
      id = state.run_id
      revision = state.run_revision
      return 'Merci de joindre la facture et de préciser les quantités.'
    },
    prepare,
    ({ messages }) => {
      expect(JSON.stringify(messages)).toContain('2026-03-06')
      expect(JSON.stringify(messages)).toContain(attachment)
      return { action: 'collect', launch_requested: true, single_launch: true, values: { counts: [0, 3] } }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', run_id: id, input: {
        day: { type: 'date', value: '2026-03-06' }, invoice: { type: 'File', value: attachment },
      } })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ run_id: id, started: true })
      return 'Les corrections sont prises en compte et le processus est lancé.'
    },
  ])
  await send('Vérifie une fois les dépenses du 5 mars 2026.', 'Merci de joindre la facture')
  const url = `/api/processes/internal/runs/${id}/inputs`
  const correction = day => request.patch(url, { headers, data: { expected_revision: revision, values: { day } } })
  expect((await correction('2026-02-29')).status()).toBe(422)
  const updated = await checked(await correction('2026-03-06'))
  expect(updated.revision).toBe(revision + 1)
  expect((await correction('2026-03-04')).status()).toBe(409)
  const upload = await checked(await request.post(`${url}/invoice/file?expected_revision=${updated.revision}`, {
    headers, multipart: { upload: { name: 'invoice.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice') } },
  }))
  attachment = upload.data.invoice.value
  expect(attachment).toContain(id)
  expect((await inspect(id)).nodes).toHaveLength(0)
  await send('Quantités 0 et 3. Lance une fois avec mes corrections.', 'Les corrections sont prises en compte')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output).toEqual({
    day: { type: 'date', value: '2026-03-06' }, invoice: { type: 'File', value: attachment },
    counts: { type: 'array', value: [{ type: 'int', value: 0 }, { type: 'int', value: 3 }] },
  })
  await completion(id, [{ name: 'invoice.txt', uri: attachment }])
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat clarifies the choice between earlier attachments without asking for another upload', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { room, workflow, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    { name: 'invoice', type: 'File', mime_type: 'text/plain', nullable: false },
  ])
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  let id
  const files = page.waitForResponse(response => response.request().method() === 'POST'
    && response.url().endsWith(`/api/chat/rooms/${room}/attachments`)).then(checked).then(message => message.files)
  const names = ['March.txt', 'April.txt']
  async function choices(messages, current) {
    const uploads = await files
    expect(uploads.map(item => item.name)).toEqual(names)
    const prompt = JSON.parse(messages.at(-1).content)
    expect(prompt.attachments).toEqual(uploads.map(item => ({
      name: item.name, uri: item.uri, media_type: 'text/plain', current_message: current,
    })))
    return uploads
  }
  progressiveChat.processSteps([
    prepare,
    async ({ messages }) => {
      await choices(messages, true)
      return { action: 'collect', launch_requested: true, single_launch: true, values: {} }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', input: {}, missing: ['invoice'] })
      id = receipt().run_id
      return 'Quelle facture utiliser, mars ou avril ?'
    },
    prepare,
    async ({ messages }) => {
      const uploads = await choices(messages, false)
      return { action: 'collect', launch_requested: true, single_launch: true, values: { invoice: uploads[0].uri } }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', run_id: id })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'La facture de mars a été retenue.'
    },
  ])
  await page.locator('.composer-shell input[type=file]').setInputFiles(names.map(name => ({
    name, mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice ' + name),
  })))
  await send('Vérifie une seule facture.', 'Quelle facture utiliser')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  await send('La première, celle de mars.', 'La facture de mars a été retenue.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output).toEqual({ invoice: { type: 'File', value: (await files)[0].uri } })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat rechecks document access when a missing input is supplied again', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { headers, agent, workflow, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    { name: 'policy', type: 'Document', document_format: 'text', nullable: false },
  ])
  const { id: owner } = await checked(await request.get('/api/auth/me', { headers }))
  const document = await checked(await request.post('/api/documents', { headers, data: {
    title: 'Synthetic process access check', owner_kind: 'agent', owner_id: agent, actor_agent_id: agent,
    document_format: 'text', folder: '',
  } }))
  const policy = `document://${document.id}`
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  const collect = () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { policy } })
  let id
  progressiveChat.processSteps([
    prepare, collect,
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', input: {}, missing: ['policy'] })
      id = receipt().run_id
      return 'Ce document est inaccessible.'
    },
    prepare, collect,
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', run_id: id, missing: [], input: { policy: { type: 'Document', value: policy } } })
      return 'La pièce est accessible.'
    },
  ])
  await send('Vérifie une fois ce document ' + policy, 'Ce document est inaccessible.')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  const sharing = `/api/documents/${document.id}/sharing`
  const current = await checked(await request.get(sharing, { headers }))
  await checked(await request.put(sharing, { headers, data: {
    kind: 'user', id: owner, can_write: false, expected_lock_version: current.lock_version,
  } }))
  await send('Vérifie maintenant ce document ' + policy, 'La pièce est accessible.')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat launches exactly one collected request and receives the result of its assigned human decision', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const title = 'Synthetic expense approval'
  const { headers, room, agent, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'amount', type: 'int', nullable: false },
    { name: 'approved', type: 'bool', nullable: false },
  ], {
    nodes: [
      { id: 'start', kind: 'start', inputs: ['amount'] },
      { id: 'check', kind: 'human_task', title, inputs: ['amount'], outputs: ['approved'],
        config: { actor: '_conversation_participant', prompt: 'Do you approve this synthetic expense?' } },
      { id: 'done', kind: 'end', outputs: ['amount', 'approved'] },
    ],
    flows: [
      { id: 'review', source: 'start', target: 'check' },
      { id: 'complete', source: 'check', target: 'done' },
    ],
  })
  let id
  progressiveChat.processSteps([
    () => ({ tool: 'process_prepare', args: workflow }),
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { amount: 0 } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', input: { amount: { type: 'int', value: 0 } } })
      id = receipt().run_id
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'La demande a démarré.'
    },
  ])
  await send('Vérifie une fois cette dépense de 0 €.', 'La demande a démarré.')
  const target = await humanRequestRoom(request, { agent_id: agent }, headers, title)
  await page.goto(`/chat?room=${target}`)
  await expect(page.locator('.message-timeline')).toContainText('Do you approve this synthetic expense?')
  const answer = 'Je refuse cette dépense.'
  progressiveChat.reviewProcess(answer, 'approved', () => ({ approved: false }))
  await send(answer, 'Votre réponse a été enregistrée.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  const run = await inspect(id)
  expect(run.nodes.map(step => step.node_key)).toEqual(['start', 'check', 'done'])
  expect(run.output).toEqual({ amount: { type: 'int', value: 0 }, approved: { type: 'bool', value: false } })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await page.goto(`/chat?room=${room}`)
  await completion(id, [])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat keeps earlier inputs and the reserved version when the definition is edited mid-collection', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { headers, workflow, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    { name: 'approved', type: 'bool', nullable: false },
    { name: 'note', type: 'string', nullable: false },
  ])
  let id
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  progressiveChat.processSteps([
    prepare,
    () => ({ action: 'collect', launch_requested: false, single_launch: false, values: { approved: false } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', created: false, missing: ['note'] })
      return 'La dépense reste non approuvée.'
    },
    prepare,
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: {} }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', created: true, missing: ['note'] })
      id = receipt().run_id
      return 'Quelle note faut-il joindre ?'
    },
    prepare,
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { note: 'To check' } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ run_id: id, status: 'ready', missing: [] })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ run_id: id, started: true })
      return 'Vérification lancée.'
    },
  ])
  await send('Prépare le dossier avec une dépense non approuvée, sans le lancer.', 'La dépense reste non approuvée.')
  expect(await runs()).toEqual([])
  await send('Lance cette vérification une fois dès que tu as la note.', 'Quelle note faut-il joindre ?')
  const reserved = await inspect(id)
  expect(reserved).toMatchObject({ status: 'waiting', nodes: [], data: { approved: { type: 'bool', value: false } } })
  const provenance = `/api/processes/internal/runs/${id}/inputs/provenance?name=approved`
  const origin = await checked(await request.get(provenance, { headers }))
  expect(origin.current).toMatchObject({ kind: 'conversation' })

  const path = `/api/processes/internal/definitions/${workflow.workflow_id}`
  const previous = await checked(await request.get(path, { headers }))
  const replacement = await checked(await request.put(path, { headers, data: {
    expected_revision: previous.revision, graph: { ...previous.graph,
      nodes: [previous.graph.nodes.find(node => node.kind === 'start'), { id: 'later', kind: 'end', outputs: ['note'] }],
      flows: [{ id: 'replacement', source: 'start', target: 'later' }],
    },
  } }))
  expect(replacement.revision).toBeGreaterThan(reserved.definition_revision)
  await send('Mets « To check » dans la note.', 'Vérification lancée.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  const done = await inspect(id)
  expect(done.definition_revision).toBe(reserved.definition_revision)
  expect(done.nodes.map(node => node.node_key)).toEqual(['start', 'done'])
  expect(done.output).toEqual({ approved: { type: 'bool', value: false }, note: { type: 'string', value: 'To check' } })
  const history = await checked(await request.get(provenance + '&history=true', { headers }))
  expect(history.entries.map(entry => entry.origin)).toEqual([origin.current])
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat distinguishes a declared null default from a missing nullable answer', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const values = {
    note: { type: 'string', value: null },
    amount: { type: 'int', value: 0 },
    reviewed: { type: 'bool', value: false },
    label: { type: 'string', value: '' },
  }
  const { workflow, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    ...Object.entries(values).map(([name, value]) => ({ name, type: value.type, nullable: value.value === null, default: value })),
    { name: 'reason', type: 'string', nullable: true },
  ])
  let observed
  progressiveChat.processSteps([
    () => ({ tool: 'process_prepare', args: workflow }),
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: {} }),
    ({ receipt }) => {
      observed = receipt()
      return 'Quelle est la justification ?'
    },
    () => ({ tool: 'process_prepare', args: workflow }),
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { reason: 'Audit' } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', missing: [], run_id: observed.run_id })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: observed.run_id })
      return 'Les valeurs par défaut ont été conservées.'
    },
  ])
  await send('Vérifie une fois cette dépense avec les valeurs par défaut.', 'Quelle est la justification ?')
  expect(observed).toMatchObject({ status: 'collecting', missing: ['reason'], issues: {}, input: values })
  expect(await inspect(observed.run_id)).toMatchObject({ status: 'waiting', nodes: [], data: values })
  await send('La justification est « Audit ».', 'Les valeurs par défaut ont été conservées.')
  await expect.poll(async () => (await inspect(observed.run_id)).status).toBe('success')
  expect((await inspect(observed.run_id)).output).toEqual({ ...values, reason: { type: 'string', value: 'Audit' } })
  expect((await runs()).map(row => row.id)).toEqual([observed.run_id])
  await errors.settle()
  expect(errors()).toEqual([])
})
