import { notificationPrompt } from '../notification-prompt.mjs'
import { chatRounds, humanRequestRoom, publishedFiles, test, expect } from '../progressive-chat.mjs'
import { checked, collectExpense, scenario } from '../process-chat.mjs'

test.beforeEach(async ({ page }) => {
  await page.addLocatorHandler(notificationPrompt(page), prompt =>
    prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
})

test('Chat searches for a missing document, corrects one field and starts only after the final attachment', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { runs, inspect, completion, errors, id, policy, title, invoice } = await collectExpense({ page, request, progressiveChat })
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  const run = await inspect(id)
  expect(run.nodes.map(step => step.node_key)).toEqual(['start', 'done'])
  expect(run.output).toEqual({
    amount: { type: 'int', value: 0 }, day: { type: 'date', value: '2026-02-28' },
    policy: { type: 'Document', value: policy }, invoice: { type: 'File', value: invoice },
    note: { type: 'string', value: null },
  })
  await completion(id, [{ name: title, uri: policy }, { name: 'invoice.txt', uri: invoice }])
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
  const { headers, room, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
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
      expect(JSON.parse(messages.at(-1).content).previous_dossier.missing).toEqual(['counts'])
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
  await page.goto(`/process/internal/run/${id}`)
  const open = name => page.getByRole('button', { name: 'Compléter ' + name, exact: true }).click()
  const save = page.getByRole('button', { name: 'Enregistrer la donnée', exact: true })
  await open('day')
  await page.locator('form input[type=date][aria-label=day]').fill('2026-03-06')
  // Hold the full run refresh so the second editor must use the save receipt.
  const endpoint = `/api/processes/internal/runs/${id}`
  let release
  const pending = new Promise(resolve => { release = resolve })
  const refreshed = page.waitForResponse(item => new URL(item.url()).pathname === endpoint)
  await page.route(candidate => candidate.pathname === endpoint,
    async route => { await pending; await route.continue() }, { times: 1 })
  try {
    const correcting = page.waitForResponse(item => item.url().endsWith(url) && item.request().method() === 'PATCH')
    await save.click()
    const updated = await checked(await correcting)
    expect(updated.revision).toBe(revision + 1)
    expect((await correction('2026-03-04')).status()).toBe(409)
    await expect(save).toHaveCount(0)
    await open('invoice')
    const picker = page.waitForEvent('filechooser')
    await page.getByRole('button', { name: 'Choisir un fichier', exact: true }).click()
    await (await picker).setFiles({ name: 'invoice.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice') })
    const uploading = page.waitForResponse(item => new URL(item.url()).pathname === url + '/invoice/file' && item.request().method() === 'POST')
    await save.click()
    const upload = await checked(await uploading)
    expect(upload.revision).toBe(updated.revision + 1)
    attachment = upload.data.invoice.value
    await expect(save).toHaveCount(0)
  } finally {
    release()
  }
  await checked(await refreshed)
  expect(attachment).toContain(id)
  expect((await inspect(id)).nodes).toHaveLength(0)
  await page.goto(`/chat?room=${room}`)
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

for (const [mode, title] of [
  ['ordinary', 'Chat clarifies the choice between earlier attachments without asking for another upload'],
  ['mixed', 'Chat keeps both attachments when posting a saved file during the next upload'],
  ['removed', 'Chat excludes a removed attachment before the next autosave and keeps both remaining choices'],
]) test(title, { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { room, workflow, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    { name: 'invoice', type: 'File', mime_type: 'text/plain', nullable: false },
  ])
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  let id
  const files = publishedFiles(page, room)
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
  const picker = page.locator('.composer-shell input[type=file]')
  const invoices = names.map(name => ({
    name, mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice ' + name),
  }))
  const draft = `/api/chat/rooms/${room}/draft`
  if (mode === 'removed') {
    const saved = page.waitForResponse(item => item.request().method() === 'PUT' && item.url().endsWith(draft))
    await picker.setInputFiles([invoices[0], {
      name: 'Other.txt', mimeType: 'text/plain', buffer: Buffer.from('Unrelated synthetic attachment'),
    }, invoices[1]])
    expect((await checked(await saved)).content.files).toHaveLength(3)
    await page.route('**' + draft, async route => {
      if (route.request().method() === 'PUT') await files
      await route.continue()
    })
    const removed = page.locator('.attachment-item').filter({ hasText: 'Other.txt' })
    await removed.hover()
    await removed.getByRole('button', { name: /^(Supprimer|Remove) Other\.txt$/ }).click()
    await expect(removed).toHaveCount(0)
  } else if (mode === 'mixed') {
    const saved = page.waitForResponse(item => item.request().method() === 'PUT' && item.url().endsWith(draft))
    await picker.setInputFiles(invoices[0])
    await checked(await saved)
    // Let the private upload commit, but deliver its receipt after Post.
    // Post must send the first key and the second file in the same message.
    await page.route('**' + draft + '/files/*', async route => {
      const response = await route.fetch()
      await files
      await route.fulfill({ response })
    }, { times: 1 })
    const started = page.waitForRequest('**' + draft + '/files/*')
    await picker.setInputFiles(invoices[1])
    await started
  } else {
    await picker.setInputFiles(invoices)
  }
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
    prepare,
    ({ messages }) => {
      const prompt = JSON.parse(messages.at(-1).content)
      expect(prompt.known_values).toEqual({})
      expect(prompt.issues.policy).toBeTruthy()
      return { action: 'collect', launch_requested: true, single_launch: true, values: {} }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'collecting', run_id: id, input: {}, missing: ['policy'] })
      return 'Merci de remettre le document à disposition.'
    },
    prepare, collect,
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', run_id: id })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ run_id: id, started: true })
      return 'Dossier démarré.'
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
  const allowed = await checked(await request.get(sharing, { headers }))
  const removed = await checked(await request.put(sharing + '-level', { headers, data: {
    level: 'private', grants: [], expected_lock_version: allowed.lock_version,
  } }))
  await send('Démarre maintenant.', 'Merci de remettre le document à disposition.')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [], data: {} })
  await checked(await request.put(sharing, { headers, data: {
    kind: 'user', id: owner, can_write: false, expected_lock_version: removed.lock_version,
  } }))
  await send('Je confirme le lancement pour ' + policy, 'Dossier démarré.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output.policy).toEqual({ type: 'Document', value: policy })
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
  let id, revision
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
      revision = receipt().run_revision
      return 'Quelle note faut-il joindre ?'
    },
    prepare,
    ({ messages }) => {
      expect(JSON.parse(messages.at(-1).content).known_values.note).toEqual({ type: 'string', value: 'Pending' })
      return { action: 'collect', launch_requested: true, single_launch: true, values: { note: 'To check' } }
    },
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
  await checked(await request.patch(`/api/processes/internal/runs/${id}/inputs`, {
    headers, data: { expected_revision: revision, values: { note: 'Pending' } },
  }))
  expect(await inspect(id)).toMatchObject({ status: 'waiting', definition_revision: reserved.definition_revision, nodes: [] })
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

test('Chat leaves conflicting answers unresolved until a correction and keeps the other inputs', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { workflow, send, inspect, runs, errors } = await scenario(page, request, progressiveChat, [
    { name: 'day', type: 'date', nullable: false },
    { name: 'approved', type: 'bool', nullable: false },
  ])
  const valid = '2026-02-28'
  const invalid = '2026-02-29'
  const prepare = day => () => ({ tool: 'process_prepare', args: { ...workflow, input: { day } } })
  const collect = values => () => ({ action: 'collect', launch_requested: true, single_launch: true, values })
  let id
  const clarify = text => ({ receipt }) => {
    const state = receipt()
    id ??= state.run_id
    expect(state).toMatchObject({ status: 'collecting', run_id: id, missing: ['day'], started: false })
    expect(state.input).toEqual({ approved: { type: 'bool', value: false } })
    expect(state.issues.day).toBeTruthy()
    expect(state.instruction).not.toContain('file_search')
    return text
  }
  progressiveChat.processSteps([
    prepare(valid), collect({ day: invalid, approved: false }), clarify('Quelle date retenir ?'),
    prepare(invalid), collect({ day: valid }), clarify('La date reste à préciser.'),
    prepare('2026-02-27'), collect({ day: valid }), clarify('Confirmez le jour exact.'),
    prepare(valid), collect({ day: valid }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', run_id: id, missing: [], issues: {} })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'La date est confirmée.'
    },
  ])
  await send('Vérifie une fois le 29 février 2026, approbation négative.', 'Quelle date retenir ?')
  await send('Le 28 ou le 29 février 2026.', 'La date reste à préciser.')
  await send('Le 27 ou le 28 février.', 'Confirmez le jour exact.')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  await send('Je confirme le 28 février 2026.', 'La date est confirmée.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output).toEqual({
    day: { type: 'date', value: valid }, approved: { type: 'bool', value: false },
  })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('manual input preserves a disputed date and the next Chat turn asks only for that date', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { workflow, headers, runs, inspect, send, errors } = await scenario(page, request, progressiveChat, [
    { name: 'day', type: 'date', nullable: false }, { name: 'approved', type: 'bool', nullable: false },
  ])
  const day = '2026-03-03'
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  const collect = values => ({ action: 'collect', launch_requested: true, single_launch: true, values })
  let id, revision
  progressiveChat.processSteps([
    prepare, () => collect({ day }),
    ({ receipt }) => {
      id = receipt().run_id
      return 'Est-ce accepté ?'
    },
    () => ({ tool: 'process_prepare', args: { ...workflow, input: { day: '2026-03-01' } } }),
    () => collect({ day: '2026-03-02' }),
    ({ receipt }) => {
      const state = receipt()
      expect(state.missing.sort()).toEqual(['approved', 'day'])
      revision = state.run_revision
      return 'Quelle date ?'
    },
    prepare,
    ({ messages }) => {
      const prompt = JSON.parse(messages.at(-1).content)
      expect(prompt.previous_dossier.missing).toEqual(['day'])
      expect(prompt.known_values.approved).toEqual({ type: 'bool', value: false })
      return collect({ day })
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', run_id: id, issues: {}, missing: [] })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'Démarrage confirmé.'
    },
  ])
  await send('Vérifie une fois le 3 mars 2026.', 'Est-ce accepté ?')
  await send('Le 1 ou le 2 mars.', 'Quelle date ?')
  const patched = await checked(await request.patch(`/api/processes/internal/runs/${id}/inputs`, {
    headers, data: { expected_revision: revision, values: { approved: false } },
  }))
  expect(patched.data.day).toEqual({ type: 'date', value: day })
  const draft = await inspect(id)
  expect(draft).toMatchObject({ status: 'waiting', nodes: [] })
  expect(draft.operational.input_preparation).toMatchObject({ status: 'collecting', missing: ['day'] })
  expect(draft.operational.input_preparation.issues.day).toBeTruthy()
  await send('Je confirme le 3 mars 2026, lance.', 'Démarrage confirmé.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output).toEqual(patched.data)
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('a delivery resumes the Chat request and a human can send the report and verdict separately', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const title = 'Synthetic delivery review'
  const { headers, room, agent, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'order', type: 'string', nullable: false },
    { name: 'report', type: 'File', mime_type: 'text/plain', nullable: false },
    { name: 'accepted', type: 'bool', nullable: false },
  ], {
    nodes: [
      { id: 'start', kind: 'start', inputs: ['order'] },
      { id: 'delivery', kind: 'event_wait', inputs: ['order'], config: {
        event_name: 'order.delivered', correlation_variable: 'order',
      } },
      { id: 'review', kind: 'human_task', title, inputs: ['order'], outputs: ['report', 'accepted'],
        config: { actor: '_conversation_participant', prompt: 'Attach a report and confirm acceptance.' } },
      { id: 'decision', kind: 'if', inputs: ['accepted'], config: { case_when: ['approved'] },
        exclusive_gateway: { default_flow: 'fallback' } },
      { id: 'yes', kind: 'end' }, { id: 'no', kind: 'end', outputs: ['order', 'accepted'] },
    ],
    flows: [
      { id: 'receive', source: 'start', target: 'delivery' },
      { id: 'open', source: 'delivery', target: 'review' },
      { id: 'branch', source: 'review', target: 'decision' },
      { id: 'approved', source: 'decision', target: 'yes', condition: 'input.accepted == true' },
      { id: 'fallback', source: 'decision', target: 'no' },
    ],
  })
  let id, report, reference
  const order = 'order-1'
  const pending = () => ({ tool: 'process_pending', args: {} })
  const respond = complete => async ({ receipt }) => {
    const { items } = receipt()
    expect(items).toHaveLength(1)
    reference ??= items[0].reference
    expect(items[0].reference).toBe(reference)
    const output = { report: await report }
    if (complete) output.accepted = false
    return { tool: 'process_respond', args: { reference, output } }
  }
  const verdict = 'Je refuse cette livraison.'
  progressiveChat.processSteps([
    () => ({ tool: 'process_prepare', args: workflow }),
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { order } }),
    ({ receipt }) => {
      id = receipt().run_id
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'Suivi démarré.'
    },
    pending, respond(false),
    ({ last }) => {
      expect(last.content).toContain('still open')
      return 'Acceptez-vous la livraison ?'
    },
    pending, respond(true),
    async ({ last }) => {
      const assessment = JSON.parse(last.content)
      expect(assessment).toMatchObject({ reference, verified_uploads: [await report], human_message: { text: verdict, attachments: [] } })
      expect(assessment.proposed_output.accepted).toEqual({ type: 'bool', value: false })
      return { decision: true }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ reference, completed: true, applied: true })
      return 'Votre décision a été enregistrée.'
    },
  ])
  await send('Vérifie une fois la livraison ' + order, 'Suivi démarré.')
  await expect.poll(async () => (await inspect(id)).node_statuses.delivery).toBe('waiting')
  const deliver = () => request.post(`/api/processes/internal/runs/${id}/events`, {
    headers, data: { name: 'order.delivered', correlation: order, event_id: id },
  }).then(checked)
  const delivery = await deliver()
  const target = await humanRequestRoom(request, { agent_id: agent }, headers, title)
  await page.goto(`/chat?room=${target}`)
  await expect(page.locator('.message-timeline')).toContainText('Attach a report and confirm acceptance.')
  report = publishedFiles(page, target).then(files => files[0].uri)
  await page.locator('.composer-shell input[type=file]').setInputFiles({
    name: 'inspection.txt', mimeType: 'text/plain', buffer: Buffer.from('Synthetic delivery report.'),
  })
  await send('', 'Acceptez-vous la livraison ?')
  expect(await deliver()).toEqual(delivery)
  expect((await inspect(id)).node_statuses.review).toBe('waiting')
  await send(verdict, 'Votre décision a été enregistrée.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  const run = await inspect(id)
  expect(run.nodes.map(step => step.node_key)).toEqual(['start', 'delivery', 'review', 'decision', 'no'])
  expect(run.data.report).toEqual({ type: 'File', value: await report })
  expect(run.output).toEqual({ order: { type: 'string', value: order }, accepted: { type: 'bool', value: false } })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await page.goto(`/chat?room=${room}`)
  await completion(id, [])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('an agent task asks in Chat and resumes once with the corrected typed answer', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { headers, room, agent, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'amount', type: 'int', nullable: false },
  ], {
    nodes: [
      { id: 'start', kind: 'start', inputs: ['amount'] },
      { id: 'check', kind: 'task', title: 'Check the amount', inputs: ['amount'], outputs: ['amount'],
        config: { actor: '_launching_agent', prompt: 'Confirm the amount then add two.' } },
      { id: 'done', kind: 'end', outputs: ['amount'] },
    ],
    flows: [{ id: 'go', source: 'start', target: 'check' }, { id: 'finish', source: 'check', target: 'done' }],
  })
  const question = 'What is the exact amount?'
  let id
  progressiveChat.processSteps([
    () => ({ tool: 'process_prepare', args: workflow }),
    () => ({ action: 'collect', launch_requested: true, single_launch: true, values: { amount: 30 } }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', missing: [] })
      id = receipt().run_id
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'Je vérifie le montant.'
    },
    () => ({ tool: 'process_pending', args: {} }),
    ({ receipt }) => {
      const { items } = receipt()
      expect(items).toMatchObject([{ instructions: question, outputs: [{ name: 'amount', type: 'int' }] }])
      return { tool: 'process_respond', args: { reference: items[0].reference, output: { amount: 38 } } }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ completed: true, applied: true })
      return 'Le montant est corrigé.'
    },
  ], [
    content => {
      expect(content).toContain('"amount":{"type":"int","value":30}')
      return { tool: 'process_activity_question', args: { question, variables: ['amount'] } }
    },
    content => {
      expect(content).toContain(question)
      expect(content).toContain('"response":{"amount":{"type":"int","value":38}}')
      return { tool: 'process_activity_complete', args: { output: { amount: 40 } } }
    },
    content => {
      expect(JSON.parse(content.find(item => item.type === 'tool_result').content[0].text)).toEqual({ accepted: true })
      return 'Completed the synthetic review.'
    },
  ])
  await send('Vérifie une fois cette dépense de 30.', 'Je vérifie le montant.')
  const target = await humanRequestRoom(request, { agent_id: agent }, headers, question)
  await page.goto(`/chat?room=${target}`)
  await expect(page.locator('.message-timeline')).toContainText(question)
  await send('Le montant exact est 38.', 'Le montant est corrigé.')
  await expect.poll(async () => (await inspect(id)).status, { timeout: 30_000 }).toBe('success')
  const result = await inspect(id)
  expect(result.output).toEqual({ amount: { type: 'int', value: 40 } })
  expect(result.nodes.map(node => node.node_key)).toEqual(['start', 'check', 'done'])
  expect((await runs()).map(row => row.id)).toEqual([id])
  await page.goto(`/chat?room=${room}`)
  await completion(id, [])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('Chat asks which matching file to use and checks the chosen invoice before launch', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { headers, agent, workflow, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'invoice', type: 'File', mime_type: 'text/plain', nullable: false },
    { name: 'paid', type: 'bool', nullable: false },
  ])
  const upload = name => request.post(`/api/file-share/files?agent_id=${agent}`, { headers,
    multipart: { upload: { name, mimeType: 'text/plain', buffer: Buffer.from('Synthetic invoice ' + name) } },
  }).then(checked)
  const february = await upload('Expenses-February.txt')
  const march = await upload('Expenses-March.txt')
  const collect = values => ({ action: 'collect', launch_requested: true, single_launch: true, values })
  let id, candidates
  progressiveChat.processSteps([
    () => ({ tool: 'process_prepare', args: workflow }),
    () => collect({ paid: false }),
    ({ receipt }) => {
      const current = receipt()
      expect(current).toMatchObject({ status: 'collecting', missing: ['invoice'], started: false })
      expect(current.input).toEqual({ paid: { type: 'bool', value: false } })
      expect(current.instruction).toContain('file_search')
      id = current.run_id
      return { tool: 'file_search', args: { uri: 'file://', query: 'Expenses-', mode: 'name' } }
    },
    ({ receipt }) => {
      const files = receipt().hits.map(hit => hit.resource)
      expect(files.map(item => item.uri).sort()).toEqual([february.uri, march.uri].sort())
      candidates = files
      return 'Faut-il prendre la facture de février ou de mars ?'
    },
    ({ messages }) => {
      expect(JSON.stringify(messages)).toContain('Celle de mars.')
      const chosen = candidates.find(item => item.name === 'Expenses-March.txt')
      return { tool: 'file_info', args: { uri: chosen.uri } }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ uri: march.uri, is_collection: false, media_type: 'text/plain' })
      return { tool: 'process_prepare', args: { ...workflow, input: { invoice: march.uri } } }
    },
    () => collect({ invoice: march.uri }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', missing: [], run_id: id })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'Vérification de la facture de mars lancée.'
    },
  ])
  await send('Vérifie une fois ma facture impayée, son nom commence par Expenses-.', 'Faut-il prendre la facture de février ou de mars ?')
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [] })
  await send('Celle de mars.', 'Vérification de la facture de mars lancée.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output).toEqual({ invoice: { type: 'File', value: march.uri }, paid: { type: 'bool', value: false } })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await completion(id, [{ name: 'Expenses-March.txt', uri: march.uri }])
  await errors.settle()
  expect(errors()).toEqual([])
})

test('a malformed input assessment leaves one waiting run that Chat can resume after reload', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const { workflow, room, runs, inspect, send, completion, errors } = await scenario(page, request, progressiveChat, [
    { name: 'amount', type: 'int', nullable: false },
    { name: 'day', type: 'date', nullable: false },
  ])
  const prepare = () => ({ tool: 'process_prepare', args: workflow })
  const collect = values => ({ action: 'collect', launch_requested: true, single_launch: true, values })
  const invalid = ({ available }) => {
    expect(available).toEqual([])
    return '{"action":"collect","launch_requested":true,"values":'
  }
  let id
  progressiveChat.processSteps([
    prepare,
    () => collect({ amount: 0 }),
    ({ receipt }) => {
      id = receipt().run_id
      expect(receipt().missing).toEqual(['day'])
      return 'Quelle date retenir ?'
    },
    // Interrupt both the first structured reply and its repair on each
    // conversation attempt. None of these responses may start the process.
    prepare, invalid, invalid,
    prepare, invalid, invalid,
    prepare,
    () => collect({ day: '2028-02-29' }),
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ status: 'ready', missing: [], run_id: id })
      return { tool: 'process_start_conversation', args: workflow }
    },
    ({ receipt }) => {
      expect(receipt()).toMatchObject({ started: true, run_id: id })
      return 'Le dossier a repris.'
    },
  ])
  await send('Vérifie une fois le dossier pour 0 euro.', 'Quelle date retenir ?')
  const previous = await inspect(id)
  const field = page.locator('.composer-fields textarea')
  await field.fill('Le 29 février 2028.')
  await field.press('Enter')
  await expect.poll(async () => (await chatRounds(room))[0]?.status, { timeout: 30_000 }).toBe('ERROR_RESOLVED')
  await expect(field).toBeEnabled()
  expect(await inspect(id)).toMatchObject({ status: 'waiting', nodes: [], data: previous.data })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await page.reload()
  await send('Reprends la vérification pour le 29 février 2028.', 'Le dossier a repris.')
  await expect.poll(async () => (await inspect(id)).status).toBe('success')
  expect((await inspect(id)).output).toEqual({ amount: { type: 'int', value: 0 }, day: { type: 'date', value: '2028-02-29' } })
  expect((await runs()).map(row => row.id)).toEqual([id])
  await completion(id, [])
  await errors.settle()
  expect(errors()).toEqual([])
})
