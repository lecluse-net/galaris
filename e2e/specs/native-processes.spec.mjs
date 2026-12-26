import { loginViaPage, seedAccount } from '../account.mjs'
import { startProvider } from '../load/provider.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { collectPageErrors } from '../page-errors.mjs'
import { selectOption } from '../select-option.mjs'
import { humanRequestRoom, publishedFiles, test, expect } from '../progressive-chat.mjs'
import { collectExpense } from '../process-chat.mjs'
import { readFile } from 'node:fs/promises'

test.beforeEach(async ({ page }) => {
  await page.addLocatorHandler(notificationPrompt(page), prompt =>
    prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
})

async function processSession(page, fixture) {
  const login = await loginViaPage(page, fixture)
  return login.json()
}

async function closeProcessSettings(page, required = false) {
  const name = /^(Close settings|Fermer les paramètres)$/
  const activeClose = page.locator('[aria-modal="true"]').getByRole('button', { name })
  if (required || await activeClose.count()) await activeClose.click()
  await expect(page.getByRole('button', { name })).toHaveCount(0)
}

async function saveDiagram(page) {
  await closeProcessSettings(page)
  await page.getByRole('button', { name: /^(Save|Enregistrer)$/, exact: true }).click()
}

test('CASE WHEN keeps its separate outputs and their execution order after reopening', { tag: '@process-journey' }, async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic routing', owner: 'user', graph: {
      schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn', actors: [],
      variables: [{ name: 'amount', type: 'int', nullable: false, default: { type: 'int', value: 0 } }],
      nodes: [{ id: 'start', kind: 'start', inputs: ['amount'] }, { id: 'end', kind: 'end', title: 'Fallback' }],
      flows: [{ id: 'initial', source: 'start', target: 'end' }],
    },
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const panel = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
  const close = () => closeProcessSettings(page, true)
  await page.getByRole('button', { name: /^(Output of Start|Sortie de Début)$/ }).click()
  await page.getByText(/^(Choose a case|Choix par cas)$/).click()
  const decision = page.getByRole('button', { name: /^(Choose a case|Choix par cas) · / })
  const input = page.getByRole('button', { name: /^(Input of Choose a case|Entrée de Choix par cas)$/ })
  const branch = number => page.getByRole('button', {
    name: new RegExp(`^(Choose a case, case ${number} output|Choix par cas, sortie du cas ${number})$`),
  })
  const otherwise = page.getByRole('button', { name: /^(Choose a case, otherwise output|Choix par cas, sortie Sinon)$/ })
  await close()
  for (const number of [1, 2]) {
    await branch(number).click()
    await page.locator('.handle-menu').getByText(/^(End|Fin)$/, { exact: true }).click()
    await panel.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill(`Matched ${number}`)
    await close()
  }
  await decision.click()
  await page.getByRole('textbox', { name: /^(Condition for|Condition vers) Matched 1$/ }).fill('false()')
  await panel.getByRole('combobox', { name: /^(Input variables|Variables d’entrée)$/ }).click()
  await page.getByRole('option', { name: 'amount', exact: true }).click()
  await page.keyboard.press('Escape')
  const secondCondition = panel.getByRole('textbox', { name: /^(Condition for|Condition vers) Matched 2$/ })
  await secondCondition.pressSequentially('true()', { delay: 55 })
  await expect(secondCondition).toBeFocused()
  await expect(secondCondition).toHaveValue('true()')
  await page.getByRole('button', { name: /^(Evaluate Case 2 earlier|Évaluer Cas 2 plus tôt)$/ }).click()
  await page.getByRole('button', { name: /^(Add a case|Ajouter un cas)$/ }).click()
  await close()
  await expect(branch(3)).toBeVisible()
  await expect(otherwise).toBeVisible()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  await page.reload()
  await expect(branch(3)).toBeVisible()
  await expect(otherwise).toBeVisible()
  const [card, left, right, bottom] = await Promise.all([decision, input, branch(1), otherwise].map(item => item.boundingBox()))
  expect(card.height).toBeGreaterThan(card.width)
  expect(left.x + left.width / 2).toBeLessThan(card.x + card.width / 2)
  expect(right.x + right.width / 2).toBeGreaterThan(card.x + card.width / 2)
  expect(bottom.y + bottom.height / 2).toBeGreaterThan(right.y + right.height / 2)
  await page.getByRole('region', { name: /^(Process diagram|Diagramme du processus)$/ }).screenshot({ path: testInfo.outputPath('case-when-light.png') })
  await decision.click()
  const conditions = page.getByRole('textbox', { name: /^(Condition for|Condition vers) Matched/ })
  await expect(conditions.nth(0)).toHaveValue('true()')
  await expect(conditions.nth(1)).toHaveValue('false()')
  await page.screenshot({ path: testInfo.outputPath('process-settings-light.png'), animations: 'disabled' })
  await close()
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.setViewportSize({ width: 390, height: 844 })
  await expect(page.locator('body')).toHaveClass(/\bbody--dark\b/)
  await page.getByRole('button', { name: /^(Fit the diagram|Afficher tout le diagramme)$/ }).click()
  await otherwise.scrollIntoViewIfNeeded()
  await expect(otherwise).toBeInViewport()
  await page.getByRole('region', { name: /^(Process diagram|Diagramme du processus)$/ }).screenshot({ path: testInfo.outputPath('case-when-mobile-dark.png') })
  await decision.click()
  const moveHandle = panel.getByRole('group', { name: /^(Move the window with the arrow keys|Déplacer la fenêtre avec les touches fléchées)$/ })
  await moveHandle.hover()
  const windowCard = panel.locator('.process-settings-card')
  const cardBefore = await windowCard.boundingBox()
  expect(cardBefore.height).toBeLessThan(page.viewportSize().height)
  await moveHandle.press('ArrowUp')
  await expect.poll(async () => (await windowCard.boundingBox()).y).toBeLessThan(cardBefore.y)
  await page.screenshot({ path: testInfo.outputPath('process-settings-mobile-dark.png'), animations: 'disabled' })
  await close()
})

test('a new IF and work keep their selected processing and execution actor', { tag: '@process-journey' }, async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const session = await processSession(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const agents = await (await request.get('/api/processes/internal/agents', { headers })).json()
  const agent = agents.find(item => item.id === fixture.agent_id)
  expect(agent).toBeTruthy()
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic agent assignment', owner: 'user', graph: {
      schema_version: 'galaris.bpmn/v2', variables: [], actors: [],
      nodes: [{ id: 'start', kind: 'start' }, { id: 'end', kind: 'end' }],
      flows: [{ id: 'initial', source: 'start', target: 'end' }],
    },
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json(), path = `/api/processes/internal/definitions/${definition.code}`
  await page.goto(`/process/internal/${definition.code}`)
  const role = 'Synthetic expense processor'
  await page.getByRole('button', { name: /^(Add an actor|Ajouter un acteur)$/ }).click()
  await page.getByRole('textbox', { name: /^(Role name|Nom du rôle)$/ }).fill(role)
  await selectOption(page, page.getByRole('combobox', { name: /^(Assigned agent|Agent affecté)$/ }), agent.label)
  await page.getByRole('button', { name: /^(Output of Start|Sortie de Début)$/ }).click()
  const decisionLabel = /^(Decision|Décision)$/
  for (const name of [decisionLabel, /^(Task|Tâche)$/]) {
    await expect(page.getByRole('button', { name })).toBeVisible()
  }
  await expect(page.getByRole('button', { name: /^(MCP call|Appel MCP|API call|Appel API|REST call|Appel REST)$/ })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^(Calculation|Calcul) \(Monty\)$/ })).toHaveCount(0)
  const panel = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
  const processing = panel.getByRole('combobox', { name: /^(Processing|Traitement)$/ })
  await page.getByRole('button', { name: decisionLabel }).click()
  await selectOption(page, processing, 'Python')
  await panel.getByRole('textbox', { name: /^(Python program|Programme Python)$/ }).fill('return True')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: /^(Yes output of Decision|Sortie Oui de Décision)$/ }).click()
  await page.getByRole('button', { name: /^(Task|Tâche)$/ }).click()
  await panel.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Synthetic agentic work')
  await panel.getByLabel(/^(Task instructions|Instructions du travail)$/).fill('Prepare a synthetic result.')
  const assigned = panel.getByRole('combobox', { name: /^(Responsible actor|Acteur responsable)$/ })
  await selectOption(page, assigned, role)
  await closeProcessSettings(page)
  await page.getByRole('button', { name: /^(Resize|Redimensionner) Synthetic agentic work$/ }).press('ArrowRight')
  await page.getByRole('button', { name: /^(Flow from if_\w+ to task_\w+|Lien de if_\w+ vers task_\w+)$/ }).press('ArrowDown')
  const saved = page.waitForResponse(response => response.request().method() === 'PUT' && response.url().endsWith(path))
  await saveDiagram(page)
  const assignment = await saved
  expect(assignment.ok(), await assignment.text()).toBeTruthy()
  const persisted = await (await request.get(path, { headers })).json()
  const actor = persisted.graph.actors.find(item => item.name === role)
  expect(actor).toMatchObject({ kind: 'agent', agent_id: fixture.agent_id })
  expect(persisted.graph.nodes.find(node => node.kind === 'if')?.config).toMatchObject({ mode: 'code', code: 'return True' })
  const work = persisted.graph.nodes.find(node => node.title === 'Synthetic agentic work')
  expect(work).toMatchObject({ kind: 'task', diagram_width: 210 })
  expect(work.config.actor).toBe(actor.id)
  expect(persisted.graph.flows.find(flow => flow.target === work.id)?.waypoints?.length).toBeGreaterThan(2)
  await page.reload()
  await page.getByRole('button', { name: /^Synthetic agentic work · task_/ }).click()
  await expect(assigned).toHaveValue(role)
  await page.screenshot({ path: testInfo.outputPath('agentic-assignment.png'), fullPage: true, animations: 'disabled' })
  for (const [mode, field, value, kind] of [
    [/^(MCP call|Appel MCP)$/, /^(Declared MCP operation|Opération MCP déclarée)$/, 'synthetic_lookup', 'tool_call'],
    [/^(API call|Appel API)$/, /^(Tool providing the REST API|Tool fournissant l’API REST)$/, 'synthetic_api', 'rest'],
  ]) {
    await processing.press('ArrowDown')
    await page.getByRole('option', { name: mode }).click()
    const setting = panel.getByRole('textbox', { name: field })
    await setting.fill(value)
    if (kind === 'rest') await panel.getByRole('textbox', { name: /^(REST request|Requête REST) \(JSON\)$/ }).fill('{"method":"GET","path":"/sample"}')
    const saving = page.waitForResponse(response => response.request().method() === 'PUT' && response.url().endsWith(path))
    await saveDiagram(page)
    const response = await saving
    expect(response.ok(), await response.text()).toBeTruthy()
    const revision = await response.json()
    const automatic = revision.graph.nodes.find(node => node.id === work.id)
    expect(automatic).toMatchObject({ kind, title: work.title })
    expect(automatic.config.actor).toBeUndefined()
    expect(revision.graph.actors).toContainEqual(actor)
    await page.reload()
    await page.getByRole('button', { name: /^Synthetic agentic work · task_/ }).click()
    await expect(processing).toHaveValue(mode)
    await expect(assigned).toHaveCount(0)
    await expect(setting).toHaveValue(value)
  }
})

test('an IF return persists through the editor and repeats the real code decision until False', { tag: '@process-journey' }, async ({ page, request }) => {
  const fixture = await seedAccount()
  const session = await processSession(page, fixture)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const graph = { schema_version: 'galaris.bpmn/v2', variables: [
    { name: 'count', type: 'int', nullable: false, default: { type: 'int', value: 0 } },
  ], nodes: [
    { id: 'start', kind: 'start', inputs: ['count'] },
    { id: 'test_batch', kind: 'if', title: 'More batches?', inputs: ['count'], config: { mode: 'code', code: 'return count < 2' } },
    { id: 'batch', kind: 'code', title: 'Count a batch', inputs: ['count'], outputs: ['count'], config: { dataset_code: true, code: 'return {"count": count + 1}' } },
    { id: 'end', kind: 'end', outputs: ['count'] },
  ], flows: [
    { id: 'entry', source: 'start', target: 'test_batch' }, { id: 'yes', source: 'test_batch', target: 'batch', condition: 'decision' },
    { id: 'no', source: 'test_batch', target: 'end' }, { id: 'next_batch', source: 'batch', target: 'end' },
  ] }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic repeated batches', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const path = `/api/processes/internal/definitions/${definition.code}`
  await page.goto(`/process/internal/${definition.code}`)
  await page.getByRole('button', { name: /^(Output of|Sortie de) Count a batch$/ })
    .dragTo(page.locator('[data-process-node="test_batch"] [data-flow-port="input"]'))
  const pause = page.getByRole('spinbutton', { name: /^(Pause between iterations|Pause entre les itérations)$/ })
  await pause.fill('1')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  await page.reload()
  await page.getByRole('button', { name: /^(Return to test|Retour au test)$/ }).click()
  await expect(pause).toHaveValue('1')

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  const run = await inspect()
  expect(run.output).toEqual({ count: { type: 'int', value: 2 } })
  expect(run.nodes.map(node => node.node_key)).toEqual(['start', 'test_batch', 'batch', 'test_batch', 'batch', 'test_batch', 'end'])
})

test('an edited Complex Message rule starts the receiving BPMN process', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:s="urn:synthetic:complex-message" targetNamespace="urn:synthetic:complex-message">
    <message id="Notice" name="Batch checked"/>
    <process id="Sender" isExecutable="true">
      <startEvent id="from"/><subProcess id="batch" name="Synthetic batch">
        <multiInstanceLoopCharacteristics isSequential="true" behavior="Complex">
          <loopCardinality>2</loopCardinality><complexBehaviorDefinition id="ShipmentRule">
            <condition>false()</condition><event id="report"><messageEventDefinition messageRef="s:Notice"/></event>
          </complexBehaviorDefinition>
        </multiInstanceLoopCharacteristics>
        <startEvent id="startBatch"/><endEvent id="finishBatch"/>
        <sequenceFlow id="check" sourceRef="startBatch" targetRef="finishBatch"/>
      </subProcess><endEvent id="sent"/>
      <sequenceFlow id="before" sourceRef="from" targetRef="batch"/>
      <sequenceFlow id="after" sourceRef="batch" targetRef="sent"/>
    </process>
    <process id="Receiver" isExecutable="true"><startEvent id="receive"><messageEventDefinition messageRef="s:Notice"/></startEvent>
      <endEvent id="received"/><sequenceFlow id="handled" sourceRef="receive" targetRef="received"/>
    </process>
    <collaboration id="Exchange"><participant id="Shipping" processRef="s:Sender"/><participant id="Warehouse" processRef="s:Receiver"/>
      <messageFlow id="SendReport" sourceRef="s:report" targetRef="s:receive" messageRef="s:Notice"/>
    </collaboration></definitions>`
  const definitions = '/api/processes/internal/definitions'
  const register = async process_ref => {
    const response = await request.post(definitions, { headers, data: { agent_id: fixture.agent_id, title: process_ref, owner: 'user', xml, process_ref } })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).code
  }
  const sender = await register('Sender'), receiver = await register('Receiver')
  await page.goto(`/process/internal/${sender}`)
  await page.getByRole('button', { name: 'Synthetic batch · batch', exact: true }).click()
  await page.getByRole('button', { name: /^(Edit completion rules|Modifier les règles d’achèvement)$/ }).click()
  const dialog = page.getByRole('dialog', { name: /^(Edit completion rules|Modifier les règles d’achèvement)$/ })
  await expect(dialog.getByRole('textbox', { name: /^(Emitted Message|Message émis)$/ })).toHaveValue('Batch checked')
  const condition = '$numberOfCompletedInstances = 2'
  await dialog.getByRole('textbox', { name: /^(XPath condition|Condition XPath)$/ }).fill(condition)
  await dialog.getByRole('button', { name: /^(Apply rules|Appliquer les règles)$/ }).click()
  const saving = page.waitForResponse(response => response.url().endsWith(`${definitions}/${sender}`) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  expect((await saved.json()).graph.nodes.find(node => node.id === 'batch').multi_instance.notification.rules[0]).toMatchObject({
    event_id: 'report', condition: { expression: condition }, message: { reference: { id: 'Notice' } },
  })
  const started = await request.post(`${definitions}/${sender}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  await expect.poll(async () => (await (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()).status,
    { timeout: 30_000 }).toBe('success')
  const receivingRuns = async () => (await (await request.get(`/api/processes/internal/runs?code=${receiver}`, { headers })).json()).items
  await expect.poll(async () => (await receivingRuns()).map(run => run.status), { timeout: 30_000 }).toEqual(['success'])
})

test('an edited Complex Error rule interrupts the activity and takes its BPMN error path', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic:complex-error">
    <error id="BatchFailed" name="Batch failed" errorCode="BATCH_FAILED"/>
    <errorEventDefinition id="FailureEvent" errorRef="BatchFailed"/>
    <process id="Repeat" isExecutable="true"><startEvent id="entry"/>
      <subProcess id="batch" name="Synthetic batch">
        <multiInstanceLoopCharacteristics isSequential="true" behavior="Complex">
          <loopCardinality>4</loopCardinality><complexBehaviorDefinition id="InterruptAfterReview">
            <condition>false()</condition><event id="report"><eventDefinitionRef>FailureEvent</eventDefinitionRef></event>
          </complexBehaviorDefinition>
        </multiInstanceLoopCharacteristics>
        <startEvent id="startBatch"/><endEvent id="finishBatch"/>
        <sequenceFlow id="check" sourceRef="startBatch" targetRef="finishBatch"/>
      </subProcess>
      <boundaryEvent id="failure" attachedToRef="batch"><errorEventDefinition errorRef="BatchFailed"/></boundaryEvent>
      <endEvent id="done"/><endEvent id="recovered"/>
      <sequenceFlow id="before" sourceRef="entry" targetRef="batch"/>
      <sequenceFlow id="after" sourceRef="batch" targetRef="done"/>
      <sequenceFlow id="recover" sourceRef="failure" targetRef="recovered"/>
    </process></definitions>`
  const definitions = '/api/processes/internal/definitions'
  const created = await request.post(definitions, { headers, data: { agent_id: fixture.agent_id, title: 'Synthetic batch error', owner: 'user', xml } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `${definitions}/${code}`
  await page.goto(`/process/internal/${code}`)
  await page.getByRole('button', { name: 'Synthetic batch · batch', exact: true }).click()
  const edit = page.getByRole('button', { name: /^(Edit completion rules|Modifier les règles d’achèvement)$/ })
  await edit.click()
  const dialog = page.getByRole('dialog', { name: /^(Edit completion rules|Modifier les règles d’achèvement)$/ })
  await expect(dialog.getByRole('textbox', { name: /^(Emitted Error|Erreur émise)$/ })).toHaveValue('Batch failed')
  const condition = '$numberOfCompletedInstances = 2'
  await dialog.getByRole('textbox', { name: /^(XPath condition|Condition XPath)$/ }).fill(condition)
  await dialog.getByRole('button', { name: /^(Apply rules|Appliquer les règles)$/ }).click()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  expect((await saved.json()).graph.nodes.find(node => node.id === 'batch').multi_instance.notification.rules[0]).toMatchObject({
    event_id: 'report', condition: { expression: condition }, definition_ref: { id: 'FailureEvent' }, error: { code: 'BATCH_FAILED' },
  })
  const started = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  const { nodes } = await inspect()
  expect(nodes.filter(node => node.node_key === 'finishBatch' && node.status === 'success')).toHaveLength(2)
  expect(nodes.filter(node => node.node_key === 'recovered' && node.status === 'success')).toHaveLength(1)
  expect(nodes.some(node => node.node_key === 'done')).toBe(false)
})

test('typed Escalation associations survive editing the code and deliver the computed value', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:local="urn:synthetic:escalation-data"
      xmlns:g="https://galaris.ai/bpmn/v1" xmlns:xsd="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:synthetic:escalation-data">
    <itemDefinition id="Wire" structureRef="xsd:integer"/><itemDefinition id="Storage" structureRef="xsd:integer"/>
    <escalation id="Deferred" escalationCode="DEFERRED" structureRef="local:Wire"/>
    <process id="Example" isExecutable="true">
      <property id="Notice" name="notice" itemSubjectRef="local:Storage"/>
      <startEvent id="entry"/><subProcess id="review" name="Synthetic review"><startEvent id="begin"/>
        <endEvent id="report" name="Synthetic report">
          <dataInput id="Value" itemSubjectRef="local:Wire"/>
          <dataInputAssociation id="Render"><targetRef>Value</targetRef><transformation>6 * 7</transformation></dataInputAssociation>
          <escalationEventDefinition escalationRef="local:Deferred"/>
        </endEvent><sequenceFlow id="pass" sourceRef="begin" targetRef="report"/>
      </subProcess>
      <boundaryEvent id="receive" name="Synthetic handler" attachedToRef="review">
        <dataOutput id="Received" itemSubjectRef="local:Wire"/>
        <dataOutputAssociation id="Publish"><sourceRef>Received</sourceRef><targetRef>Notice</targetRef></dataOutputAssociation>
        <escalationEventDefinition escalationRef="local:Deferred"/>
      </boundaryEvent>
      <endEvent id="handled"><extensionElements><g:variables>{"outputs":["notice"]}</g:variables></extensionElements></endEvent>
      <endEvent id="normal"/>
      <sequenceFlow id="before" sourceRef="entry" targetRef="review"/>
      <sequenceFlow id="after" sourceRef="review" targetRef="normal"/>
      <sequenceFlow id="route" sourceRef="receive" targetRef="handled"/>
    </process></definitions>`
  const definitions = '/api/processes/internal/definitions'
  const created = await request.post(definitions, { headers, data: { agent_id: fixture.agent_id, title: 'Synthetic escalation', owner: 'user', xml } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `${definitions}/${code}`
  await page.goto(`/process/internal/${code}`)
  await page.getByRole('button', { name: 'Synthetic handler · receive', exact: true }).click()
  const codeField = page.getByRole('textbox', { name: /^(Escalation code|Code d’escalade)$/ })
  await expect(page.getByRole('textbox', { name: /^(Escalation data variables|Variables des données d’escalade)$/ })).toHaveValue('notice')
  await codeField.fill('REVIEW_REQUIRED')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Synthetic review · review', exact: true }).click()
  await page.getByRole('button', { name: /^(Edit subprocess|Éditer le sous-processus)$/ }).click()
  await page.getByRole('button', { name: 'Synthetic report · report', exact: true }).click()
  await codeField.fill('REVIEW_REQUIRED')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const savedGraph = (await saved.json()).graph
  const receiver = savedGraph.nodes.find(node => node.id === 'receive')
  const sender = savedGraph.nodes.find(node => node.id === 'review').body.nodes.find(node => node.id === 'report')
  expect(receiver.escalation_event.escalation).toMatchObject({ code: 'REVIEW_REQUIRED', item: { item_ref: 'Wire' } })
  expect(sender.escalation_event.escalation.reference).toEqual(receiver.escalation_event.escalation.reference)
  expect(sender.escalation_data.transformation.expression).toBe('6 * 7')
  expect(receiver.escalation_data.property_item.item_ref).toBe('Storage')
  const started = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  expect((await inspect()).output).toEqual({ notice: { type: 'int', value: 42 } })
})

test('an Escalation from a BPMN Call Activity reaches its interrupting handler', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:local="urn:synthetic:call-escalation"
      xmlns:g="https://galaris.ai/bpmn/v1" xmlns:xsd="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:synthetic:call-escalation">
    <itemDefinition id="ReviewData" structureRef="xsd:integer"/>
    <escalation id="Required" escalationCode="REVIEW_REQUIRED" structureRef="local:ReviewData"/>
    <process id="Caller" isExecutable="true"><property id="Notice" name="notice" itemSubjectRef="local:ReviewData"/>
      <startEvent id="entry"/><callActivity id="dispatch" name="Review request" calledElement="local:Child"/>
      <boundaryEvent id="receive" name="Review escalation" attachedToRef="dispatch">
        <dataOutput id="Received" itemSubjectRef="local:ReviewData"/>
        <dataOutputAssociation><sourceRef>Received</sourceRef><targetRef>Notice</targetRef></dataOutputAssociation>
        <escalationEventDefinition escalationRef="local:Required"/>
      </boundaryEvent>
      <endEvent id="handled"><extensionElements><g:variables>{"outputs":["notice"]}</g:variables></extensionElements></endEvent>
      <endEvent id="normal"/><sequenceFlow id="launch" sourceRef="entry" targetRef="dispatch"/>
      <sequenceFlow id="resume" sourceRef="dispatch" targetRef="normal"/>
      <sequenceFlow id="route" sourceRef="receive" targetRef="handled"/>
    </process>
    <process id="Child" isExecutable="true"><startEvent id="begin"/>
      <intermediateThrowEvent id="report"><dataInput id="Amount" itemSubjectRef="local:ReviewData"/>
        <dataInputAssociation><targetRef>Amount</targetRef><transformation>6 * 7</transformation></dataInputAssociation>
        <escalationEventDefinition escalationRef="local:Required"/>
      </intermediateThrowEvent>
      <endEvent id="childNormal"/><sequenceFlow id="reportRequired" sourceRef="begin" targetRef="report"/>
      <sequenceFlow id="finishChild" sourceRef="report" targetRef="childNormal"/>
    </process></definitions>`
  const definitions = '/api/processes/internal/definitions'
  const created = await request.post(definitions, { headers,
    data: { agent_id: fixture.agent_id, title: 'Synthetic Call Escalation', owner: 'user', xml, process_ref: 'Caller' } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  await page.goto(`/process/internal/${code}`)
  await page.getByRole('button', { name: 'Review escalation · receive', exact: true }).click()
  await expect(page.getByRole('textbox', { name: /^(Escalation code|Code d’escalade)$/ })).toHaveValue('REVIEW_REQUIRED')
  const started = await request.post(`${definitions}/${code}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  const runPath = `/api/processes/internal/runs/${run_id}`
  const inspect = async () => (await (await request.get(runPath, { headers })).json())
  await expect.poll(async () => (await inspect()).status, { timeout: 36_000 }).toBe('success')
  const run = await inspect()
  expect(run.output).toEqual({ notice: { type: 'int', value: 42 } })
  expect(run.node_statuses).toMatchObject({ dispatch: 'cancelled', receive: 'success', handled: 'success' })
  expect(run.node_statuses.normal).toBeUndefined()
})

test('a BPMN Error Event Sub-Process can select a completed activity to compensate', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic:error-compensation">
    <error id="Unavailable" errorCode="SYNTHETIC_UNAVAILABLE"/>
    <process id="Example" isExecutable="true"><startEvent id="entry"/>
      <subProcess id="scope" name="Synthetic scope"><startEvent id="begin"/>
        <subProcess id="booking" name="Synthetic booking"><startEvent id="book"/><endEvent id="booked"/>
          <sequenceFlow id="book_path" sourceRef="book" targetRef="booked"/>
        </subProcess>
        <boundaryEvent id="unbook" attachedToRef="booking"><compensateEventDefinition/></boundaryEvent>
        <subProcess id="release" isForCompensation="true"><startEvent id="free"/><endEvent id="freed"/>
          <sequenceFlow id="release_path" sourceRef="free" targetRef="freed"/>
        </subProcess>
        <endEvent id="failure"><errorEventDefinition errorRef="Unavailable"/></endEvent>
        <subProcess id="recover" name="Synthetic error recovery" triggeredByEvent="true">
          <startEvent id="caught"><errorEventDefinition errorRef="Unavailable"/></startEvent>
          <endEvent id="recovered" name="Synthetic compensation"><compensateEventDefinition/></endEvent>
          <sequenceFlow id="request" sourceRef="caught" targetRef="recovered"/>
        </subProcess>
        <sequenceFlow id="after_begin" sourceRef="begin" targetRef="booking"/>
        <sequenceFlow id="raise" sourceRef="booking" targetRef="failure"/>
        <association id="guide" sourceRef="unbook" targetRef="release" associationDirection="One"/>
      </subProcess><endEvent id="done"/>
      <sequenceFlow id="launch" sourceRef="entry" targetRef="scope"/>
      <sequenceFlow id="finish" sourceRef="scope" targetRef="done"/>
    </process></definitions>`
  const definitions = '/api/processes/internal/definitions'
  const created = await request.post(definitions, { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic compensation on error', owner: 'user', xml,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `${definitions}/${code}`
  await page.goto(`/process/internal/${code}`)
  const editBody = page.getByRole('button', { name: /^(Edit subprocess|Éditer le sous-processus)$/ })
  await page.getByRole('button', { name: 'Synthetic scope · scope', exact: true }).click()
  await editBody.click()
  await page.getByRole('button', { name: 'Synthetic error recovery · recover', exact: true }).click()
  await editBody.click()
  await page.getByRole('button', { name: 'Synthetic compensation · recovered', exact: true }).click()
  await selectOption(page, page.getByRole('combobox', { name: /^(Activity to compensate|Activité à compenser)$/ }), 'Synthetic booking')
  await page.keyboard.press('Escape')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const { graph } = await saved.json()
  const handler = graph.nodes.find(node => node.id === 'scope').body.nodes.find(node => node.id === 'recover')
  expect(handler.body.nodes.find(node => node.id === 'recovered').compensation_event.activity).toBe('booking')
  const started = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  const inspect = async () => (await (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json())
  await expect.poll(async () => (await inspect()).status, { timeout: 50_000 }).toBe('success')
  const run = await inspect()
  expect(run.nodes.filter(node => node.node_key === 'release' && node.status === 'success')).toHaveLength(1)
  expect(run.node_statuses.done).toBe('success')
})

test('Complex Escalation rules edited and added in BPMN trigger their shared boundary', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:local="urn:synthetic:completion-escalation"
      xmlns:xsd="http://www.w3.org/2001/XMLSchema" targetNamespace="urn:synthetic:completion-escalation">
    <itemDefinition id="ReviewData" structureRef="xsd:integer"/>
    <escalation id="Required" name="Review requested" escalationCode="REVIEW_REQUIRED" structureRef="local:ReviewData"/>
    <escalationEventDefinition id="Review" escalationRef="local:Required"/>
    <process id="Example" isExecutable="true"><property id="Notice" name="notice" itemSubjectRef="local:ReviewData"/>
      <startEvent id="entry"/><subProcess id="repeat" name="Synthetic review">
        <multiInstanceLoopCharacteristics behavior="Complex" isSequential="true"><loopCardinality>3</loopCardinality>
          <complexBehaviorDefinition id="Rule"><condition>false()</condition><event id="Report">
            <dataInput id="Amount" itemSubjectRef="local:ReviewData"/>
            <dataInputAssociation><targetRef>Amount</targetRef><transformation>$loopCounter * 42</transformation></dataInputAssociation>
            <eventDefinitionRef>local:Review</eventDefinitionRef>
          </event></complexBehaviorDefinition>
        </multiInstanceLoopCharacteristics>
        <startEvent id="begin"/><endEvent id="completed"/><sequenceFlow id="work" sourceRef="begin" targetRef="completed"/>
      </subProcess>
      <boundaryEvent id="receive" attachedToRef="repeat" cancelActivity="false"><dataOutput id="Received" itemSubjectRef="local:ReviewData"/>
        <dataOutputAssociation><sourceRef>Received</sourceRef><targetRef>Notice</targetRef></dataOutputAssociation>
        <eventDefinitionRef>local:Review</eventDefinitionRef>
      </boundaryEvent>
      <endEvent id="handled"/><endEvent id="normal"/>
      <sequenceFlow id="launch" sourceRef="entry" targetRef="repeat"/><sequenceFlow id="resume" sourceRef="repeat" targetRef="normal"/>
      <sequenceFlow id="route" sourceRef="receive" targetRef="handled"/>
    </process></definitions>`
  const definitions = '/api/processes/internal/definitions'
  const created = await request.post(definitions, { headers,
    data: { agent_id: fixture.agent_id, title: 'Synthetic completion escalation', owner: 'user', xml } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `${definitions}/${code}`
  await page.goto(`/process/internal/${code}`)
  await page.getByRole('button', { name: 'Synthetic review · repeat', exact: true }).click()
  await page.getByRole('button', { name: /^(Edit completion rules|Modifier les règles d’achèvement)$/ }).click()
  const dialog = page.getByRole('dialog', { name: /^(Edit completion rules|Modifier les règles d’achèvement)$/ })
  const first = dialog.getByRole('group', { name: /^(Rule|Règle) 1$/ })
  const condition = '$numberOfCompletedInstances = 1'
  await expect(first.getByRole('textbox', { name: /^(Emitted Escalation|Escalade émise)$/ })).toHaveValue('Review requested')
  await first.getByRole('textbox', { name: /^(XPath condition|Condition XPath)$/ }).fill(condition)
  await dialog.getByRole('button', { name: /^(Add a rule|Ajouter une règle)$/ }).click()
  const second = dialog.getByRole('group', { name: /^(Rule|Règle) 2$/ })
  await second.getByRole('textbox', { name: /^(XPath condition|Condition XPath)$/ }).fill(condition)
  await selectOption(page, second.getByRole('combobox', { name: /^(Emitted event type|Type d’événement émis)$/ }), /^(Escalation|Escalade)$/)
  await second.getByRole('textbox', { name: /^(Escalation code|Code d’escalade)$/ }).fill('REVIEW_REQUIRED')
  await dialog.getByRole('button', { name: /^(Apply rules|Appliquer les règles)$/ }).click()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const rules = (await saved.json()).graph.nodes.find(node => node.id === 'repeat').multi_instance.notification.rules
  expect(rules).toHaveLength(2)
  expect(rules[0]).toMatchObject({ definition_ref: { id: 'Review' }, data: { transformation: { expression: '$loopCounter * 42' } } })
  expect(rules[1].escalation.reference).toEqual(rules[0].escalation.reference)
  const started = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  const inspect = async () => (await (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json())
  await expect.poll(async () => (await inspect()).status, { timeout: 36_000 }).toBe('success')
  const run = await inspect()
  expect(run.data.notice).toEqual({ type: 'int', value: 42 })
  expect(run.nodes.filter(node => node.node_key === 'handled' && node.status === 'success')).toHaveLength(2)
  expect(run.node_statuses.normal).toBe('success')
})

for (const [behavior, implicit, sequential] of [
  ['None', false, false], ['Complex', false, false], ['One', true, false], ['None', true, false], ['None', true, true],
]) {
test(`BPMN completion signals survive a cardinality edit and reach their boundary · ${behavior}${implicit ? ' (default)' : ''}${sequential ? ' · created instances' : ''}`, async ({ page, request }) => {
  const complex = behavior === 'Complex'
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:events="urn:synthetic:notifications" targetNamespace="urn:synthetic:notifications">
    ${implicit ? '<signalEventDefinition id="Notify"/>' : '<signal id="Progress"/><signalEventDefinition id="Notify" signalRef="events:Progress"/>'}
    <process id="report" isExecutable="true">
      <startEvent id="start"/>
      <subProcess id="repeat" name="Synthetic verification">
        <multiInstanceLoopCharacteristics isSequential="${sequential}" behavior="${behavior}"${complex || implicit ? '' : ' noneBehaviorEventRef="events:Notify"'}>
          <loopCardinality>3</loopCardinality>
          ${complex ? `<complexBehaviorDefinition id="Every">
            <condition>true()</condition><event><eventDefinitionRef>events:Notify</eventDefinitionRef></event>
          </complexBehaviorDefinition>
          <complexBehaviorDefinition id="First">
            <condition>$numberOfCompletedInstances = 1</condition><event><eventDefinitionRef>events:Notify</eventDefinitionRef></event>
          </complexBehaviorDefinition>` : ''}
          ${sequential ? '<completionCondition>$numberOfInstances = 2 and $numberOfInstances = $numberOfCompletedInstances + $numberOfActiveInstances + $numberOfTerminatedInstances</completionCondition>' : ''}
        </multiInstanceLoopCharacteristics>
        <startEvent id="child_start"/><endEvent id="child_end"/>
        <sequenceFlow id="verify" sourceRef="child_start" targetRef="child_end"/>
      </subProcess>
      <boundaryEvent id="notification" attachedToRef="repeat" cancelActivity="false">
        <eventDefinitionRef>events:Notify</eventDefinitionRef>
      </boundaryEvent>
      <endEvent id="reported"/><endEvent id="finished"/>
      <sequenceFlow id="begin" sourceRef="start" targetRef="repeat"/>
      <sequenceFlow id="record" sourceRef="notification" targetRef="reported"/>
      <sequenceFlow id="finish" sourceRef="repeat" targetRef="finished"/>
    </process>
  </definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic multi-instance signals', owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const activity = page.getByRole('button', { name: 'Synthetic verification · repeat', exact: true })
  const count = page.getByRole('spinbutton', { name: /^(Number of instances|Nombre d’instances)$/ })
  await activity.click()
  await count.fill('4')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const definition = await saved.json()
  expect(definition.graph.nodes.find(node => node.id === 'repeat').multi_instance).toMatchObject({
    cardinality: 4, notification: complex
      ? { behavior, rules: [{ id: 'Every', definition_ref: { id: 'Notify' } }, { id: 'First', definition_ref: { id: 'Notify' } }] }
      : implicit ? { behavior } : { behavior, event: { id: 'Notify', namespace: 'urn:synthetic:notifications' } },
  })
  if (implicit) {
    expect(definition.graph.nodes.find(node => node.id === 'repeat').multi_instance.notification).toEqual({ behavior })
    expect(definition.graph.nodes.find(node => node.id === 'notification').completion_signal)
      .toEqual({ reference: { id: 'Notify', namespace: 'urn:synthetic:notifications' } })
  }
  await page.reload()
  await activity.click()
  await expect(count).toHaveValue('4')

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  const run = await inspect()
  for (const key of ['child_end', 'notification', 'reported']) {
    const expected = sequential ? 2 : key === 'child_end' ? 4 : { Complex: 5, None: 4, One: 1 }[behavior]
    expect(run.nodes.filter(node => node.node_key === key && node.status === 'success')).toHaveLength(expected)
  }
  expect(run.nodes.filter(node => node.node_key === 'finished' && node.status === 'success')).toHaveLength(1)
})
}

test('an imported BPMN parallel gateway synchronizes repeated timer arrivals twice', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic:parallel">
    <process id="ticket" isExecutable="true">
      <startEvent id="start"/>
      <subProcess id="activity">
        <intermediateCatchEvent id="work"><timerEventDefinition><timeDuration>PT14S</timeDuration></timerEventDefinition></intermediateCatchEvent>
      </subProcess>
      <boundaryEvent id="first" attachedToRef="activity" cancelActivity="false">
        <timerEventDefinition><timeCycle>R2/PT2S</timeCycle></timerEventDefinition>
      </boundaryEvent>
      <boundaryEvent id="second" attachedToRef="activity" cancelActivity="false">
        <timerEventDefinition><timeCycle>R2/PT3S</timeCycle></timerEventDefinition>
      </boundaryEvent>
      <parallelGateway id="pair" gatewayDirection="Mixed"/>
      <endEvent id="handled"/>
      <endEvent id="audited"/>
      <endEvent id="complete"/>
      <sequenceFlow id="enter" sourceRef="start" targetRef="activity"/>
      <sequenceFlow id="finish" sourceRef="activity" targetRef="complete"/>
      <sequenceFlow id="first_pair" sourceRef="first" targetRef="pair"/>
      <sequenceFlow id="second_pair" sourceRef="second" targetRef="pair"/>
      <sequenceFlow id="handle" sourceRef="pair" targetRef="handled"/>
      <sequenceFlow id="audit" sourceRef="pair" targetRef="audited"/>
    </process>
  </definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic parallel synchronization', owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  await expect(page.getByRole('button', { name: /^(Parallel gateway|Passerelle parallèle) · pair$/ })).toBeVisible()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  expect((await saved.json()).xml).toContain('gatewayDirection="Mixed"')

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 40_000 }).toBe('success')
  const run = await inspect()
  for (const key of ['first', 'second', 'handled', 'audited']) {
    expect(run.nodes.filter(node => node.node_key === key && node.status === 'success')).toHaveLength(2)
  }
  expect(run.node_statuses.complete).toBe('success')
})

for (const { family, tag, label, expected } of [
  { family: 'exclusive', tag: 'exclusiveGateway', label: /^(Exclusive gateway|Passerelle exclusive) · decision$/, expected: ['second_end'] },
  { family: 'inclusive', tag: 'inclusiveGateway', label: /^(Inclusive gateway|Passerelle inclusive) · decision$/, expected: ['first_end', 'second_end'] },
]) test(`an imported BPMN ${family} gateway keeps the edited routing`, async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" targetNamespace="urn:synthetic:exclusive">
    <bpmn:process id="routing" isExecutable="true">
      <bpmn:startEvent id="start"/>
      <bpmn:${tag} id="decision" gatewayDirection="Diverging">
        <bpmn:outgoing>first</bpmn:outgoing>
        <bpmn:outgoing>second</bpmn:outgoing>
        <bpmn:outgoing>third</bpmn:outgoing>
      </bpmn:${tag}>
      <bpmn:endEvent id="first_end" name="Standard route"/>
      <bpmn:endEvent id="second_end" name="Priority route"/>
      <bpmn:endEvent id="third_end" name="Fallback route"/>
      <bpmn:sequenceFlow id="enter" sourceRef="start" targetRef="decision"/>
      <bpmn:sequenceFlow id="first" sourceRef="decision" targetRef="first_end">
        <bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">true()</bpmn:conditionExpression>
      </bpmn:sequenceFlow>
      <bpmn:sequenceFlow id="second" sourceRef="decision" targetRef="second_end">
        <bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">true()</bpmn:conditionExpression>
      </bpmn:sequenceFlow>
      <bpmn:sequenceFlow id="third" sourceRef="decision" targetRef="third_end">
        <bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">false()</bpmn:conditionExpression>
      </bpmn:sequenceFlow>
    </bpmn:process>
  </bpmn:definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: `Synthetic ${family} routing`, owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const gateway = page.getByRole('button', { name: label })
  await gateway.click()
  const defaultField = page.getByRole('combobox', { name: /^(Default flow|Flux par défaut)$/ })
  await selectOption(page, defaultField, 'Fallback route')
  if (family === 'exclusive') {
    await page.getByRole('button', { name: /^(Evaluate Priority route earlier|Évaluer Priority route plus tôt)$/ }).click()
    await page.getByRole('switch', { name: /^(Show X marker|Afficher le marqueur X)$/ }).click()
  }
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const response = await saving
  expect(response.ok(), await response.text()).toBeTruthy()
  const { xml: saved } = await response.json()
  expect(saved).toContain('default="third"')
  if (family === 'exclusive') {
    expect(saved).toContain('isMarkerVisible="true"')
    expect(saved).toMatch(/<bpmn:outgoing>second<\/bpmn:outgoing><bpmn:outgoing>first<\/bpmn:outgoing>/)
  }
  await page.reload()
  await expect(gateway).toBeVisible()
  await page.getByRole('button', { name: /^(Fit the diagram|Afficher tout le diagramme)$/ }).click()
  await page.getByRole('region', { name: /^(Process diagram|Diagramme du processus)$/ }).screenshot({ path: testInfo.outputPath(`${family}-routing.png`) })

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  const run = await inspect()
  expect(run.nodes.filter(node => node.node_key.endsWith('_end')).map(node => node.node_key).sort()).toEqual(expected)
})

test('BPMN activity output conditions and fallback survive editing and drive execution', async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" targetNamespace="urn:synthetic:activity-flow">
    <bpmn:process id="routing" isExecutable="true">
      <bpmn:startEvent id="start"/>
      <bpmn:subProcess id="review" name="Review">
        <bpmn:startEvent id="inner_start"/><bpmn:endEvent id="inner_end"/>
        <bpmn:sequenceFlow id="inside" sourceRef="inner_start" targetRef="inner_end"/>
      </bpmn:subProcess>
      <bpmn:endEvent id="notify" name="Notify"/>
      <bpmn:endEvent id="dispatch" name="Dispatch"/>
      <bpmn:endEvent id="reserve" name="Reserve"/>
      <bpmn:sequenceFlow id="enter" sourceRef="start" targetRef="review"/>
      <bpmn:sequenceFlow id="direct" sourceRef="review" targetRef="notify"/>
      <bpmn:sequenceFlow id="selected" sourceRef="review" targetRef="dispatch">
        <bpmn:conditionExpression xsi:type="bpmn:tFormalExpression">false()</bpmn:conditionExpression>
      </bpmn:sequenceFlow>
      <bpmn:sequenceFlow id="fallback" sourceRef="review" targetRef="reserve"/>
    </bpmn:process>
  </bpmn:definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic activity routing', owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const activity = page.getByRole('button', { name: 'Review · review', exact: true })
  await activity.click()
  await selectOption(page, page.getByRole('combobox', { name: /^(Default flow|Flux par défaut)$/ }), 'Reserve')
  const condition = page.getByRole('textbox', { name: /^(XPath condition for Dispatch|Condition XPath vers Dispatch)$/ })
  await expect(condition).toHaveValue('false()')
  await condition.fill('true()')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const response = await saving
  expect(response.ok(), await response.text()).toBeTruthy()
  const { xml: saved } = await response.json()
  expect(saved).toMatch(/<bpmn:subProcess[^>]*default="fallback"/)
  expect(saved).toContain('>true()</bpmn:conditionExpression>')
  await page.reload()
  await expect(activity).toBeVisible()
  await page.getByRole('button', { name: /^(Fit the diagram|Afficher tout le diagramme)$/ }).click()
  await page.getByRole('region', { name: /^(Process diagram|Diagramme du processus)$/ }).screenshot({ path: testInfo.outputPath('activity-output-flows.png') })

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  const run = await inspect()
  expect(run.node_statuses.notify).toBe('success')
  expect(run.node_statuses.dispatch).toBe('success')
  expect(run.node_statuses.reserve).not.toBe('success')
})

test('BPMN implicit start and completion survive editing, reopening and execution', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic:implicit">
    <process id="dispatch" isExecutable="true">
      <startEvent id="start" name="Open request"/>
      <subProcess id="review" name="Review request"/>
      <endEvent id="end" name="Close request"/>
      <sequenceFlow id="open" sourceRef="start" targetRef="review"/>
      <sequenceFlow id="close" sourceRef="review" targetRef="end"/>
    </process>
  </definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic implicit boundaries', owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const start = page.getByRole('button', { name: 'Open request · start', exact: true })
  const end = page.getByRole('button', { name: 'Close request · end', exact: true })
  await start.click()
  await page.getByRole('button', { name: /^(Remove this node|Supprimer ce nœud)$/ }).click()
  await end.press('Delete')
  await expect(start).toHaveCount(0)
  await expect(end).toHaveCount(0)

  const save = async () => {
    const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
    await saveDiagram(page)
    const response = await saving
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).xml
  }
  expect(await save()).not.toMatch(/<(?:bpmn:)?(?:start|end)Event\b/)
  await page.reload()
  const review = page.getByRole('button', { name: 'Review request · review', exact: true })
  await expect(review).toBeVisible()
  await expect(start).toHaveCount(0)
  await expect(end).toHaveCount(0)
  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  expect((await inspect()).nodes.map(node => node.node_key)).toEqual(['review'])

  const node = page.locator('[data-process-node="review"]')
  await node.locator('[data-flow-port="input"]').click()
  await page.locator('.handle-menu').getByText(/^(Start|Début)$/, { exact: true }).click()
  await page.keyboard.press('Escape')
  await node.locator('[data-flow-port="output"]').click()
  await page.locator('.handle-menu').getByText(/^(End|Fin)$/, { exact: true }).click()
  await page.keyboard.press('Escape')
  const restored = await save()
  expect(restored).toMatch(/<bpmn:startEvent\b/)
  expect(restored).toMatch(/<bpmn:endEvent\b/)
})

test('BPMN None and imported Link events survive editing and route the execution', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }

  const bpmn = 'http://www.omg.org/spec/BPMN/20100524/MODEL'
  const library = 'urn:synthetic:release-library'
  const imports = { 'library.bpmn': `<definitions xmlns="${bpmn}" targetNamespace="${library}">
    <linkEventDefinition id="releaseDefinition" name="Release"/>
  </definitions>` }
  const xml = `<definitions xmlns="${bpmn}" xmlns:library="${library}" targetNamespace="urn:synthetic:milestone">
    <import importType="${bpmn}" namespace="${library}" location="library.bpmn"/>
    <process id="handoff" isExecutable="true">
      <startEvent id="start"/>
      <intermediateThrowEvent id="milestone" name="Review finished"/>
      <intermediateThrowEvent id="throw"><linkEventDefinition name="Release">
        <target>library:releaseDefinition</target>
      </linkEventDefinition></intermediateThrowEvent>
      <intermediateCatchEvent id="catch"><eventDefinitionRef>library:releaseDefinition</eventDefinitionRef></intermediateCatchEvent>
      <endEvent id="end"/>
      <sequenceFlow id="review" sourceRef="start" targetRef="milestone"/>
      <sequenceFlow id="handover" sourceRef="milestone" targetRef="throw"/>
      <sequenceFlow id="finish" sourceRef="catch" targetRef="end"/>
    </process>
  </definitions>`
  const rejectedModel = await request.post('/api/processes/internal/validate', { headers, data: {
    imports, location: 'main.bpmn',
    xml: xml.replace('sourceRef="catch" targetRef="end"', 'sourceRef="throw" targetRef="end"'),
  } })
  expect(rejectedModel.status()).toBe(422)
  expect((await rejectedModel.json()).detail).toMatch(/Link Event throw.*throwing Link.*incoming Sequence Flow only/)
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic handoff', owner: 'user', xml, imports, location: 'main.bpmn',
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const departure = page.locator('[data-process-node="throw"]')
  const arrival = page.locator('[data-process-node="catch"]')
  await expect(departure.locator('[data-flow-port]')).toHaveAttribute('data-flow-port', 'input')
  await expect(arrival.locator('[data-flow-port]')).toHaveAttribute('data-flow-port', 'output')
  await departure.getByRole('button', { name: 'Release · throw', exact: true }).click()
  await expect(page.getByRole('textbox', { name: /^(Link name|Nom du lien)$/ })).toHaveValue('Release')
  const panel = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
  await panel.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Send for release')
  await panel.getByRole('button', { name: /^(Close settings|Fermer les paramètres)$/ }).click()
  const checking = page.waitForResponse(response => response.url().endsWith('/api/processes/internal/validate'))
  await page.getByRole('button', { name: /^(Validate|Valider)$/, exact: true }).click()
  const checked = await checking
  expect(checked.ok(), await checked.text()).toBeTruthy()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const savedDefinition = await saved.json()
  expect(savedDefinition.xml.match(/<(?:bpmn:)?sequenceFlow\b/g)).toHaveLength(3)
  expect(savedDefinition.xml).toContain('location="library.bpmn"')
  expect(savedDefinition.xml).toContain('>library:releaseDefinition</eventDefinitionRef>')

  await page.reload()
  await expect(departure.getByRole('button', { name: 'Send for release · throw', exact: true })).toBeVisible()
  await expect(arrival.getByRole('button', { name: 'Release · catch', exact: true })).toBeVisible()
  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  expect((await inspect()).nodes.map(node => node.node_key)).toEqual(['start', 'milestone', 'throw', 'catch', 'end'])
})

test('a BPMN Signal resumes all active matching executions', async ({ page, request }) => {
  test.setTimeout(60_000)
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const endpoint = '/api/processes/internal/definitions'
  const importProcess = async (title, content) => {
    const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:local="urn:synthetic:release" targetNamespace="urn:synthetic:release">
      <signal id="Released" name="Release approved"/>
      <process id="release" isExecutable="true"><startEvent id="begin"/>${content}</process>
    </definitions>`
    const response = await request.post(endpoint, { headers, data: { agent_id: fixture.agent_id, title, owner: 'user', xml } })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).code
  }
  const receiver = await importProcess('Synthetic Signal receiver', `
    <intermediateCatchEvent id="await_release" name="Await release"><signalEventDefinition signalRef="local:Released"/></intermediateCatchEvent>
    <endEvent id="end"/>
    <sequenceFlow id="arm" sourceRef="begin" targetRef="await_release"/>
    <sequenceFlow id="finish" sourceRef="await_release" targetRef="end"/>`)
  const sender = await importProcess('Synthetic Signal emitter', `
    <endEvent id="broadcast"><signalEventDefinition signalRef="local:Released"/></endEvent>
    <sequenceFlow id="emit" sourceRef="begin" targetRef="broadcast"/>`)
  const workTimer = '<intermediateCatchEvent id="work_wait"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>'
  const boundary = await importProcess('Synthetic Signal boundary', `
    <subProcess id="work"><startEvent id="work_start"/>${workTimer}<endEvent id="work_done"/>
      <sequenceFlow id="work_begin" sourceRef="work_start" targetRef="work_wait"/>
      <sequenceFlow id="work_finish" sourceRef="work_wait" targetRef="work_done"/>
    </subProcess>
    <boundaryEvent id="scope_signal" name="Catch release" attachedToRef="work" cancelActivity="false"><signalEventDefinition signalRef="local:Released"/></boundaryEvent>
    <endEvent id="normal_end"/><endEvent id="handled"/>
    <sequenceFlow id="arm" sourceRef="begin" targetRef="work"/>
    <sequenceFlow id="finish" sourceRef="work" targetRef="normal_end"/>
    <sequenceFlow id="handle" sourceRef="scope_signal" targetRef="handled"/>`)
  const eventSubprocess = await importProcess('Synthetic Signal event subprocess', `
    ${workTimer}<endEvent id="normal_end"/>
    <subProcess id="handler" name="Release handler" triggeredByEvent="true">
      <startEvent id="scope_signal" name="Catch release" isInterrupting="false"><signalEventDefinition signalRef="local:Released"/></startEvent>
      <endEvent id="handled"/><sequenceFlow id="handle" sourceRef="scope_signal" targetRef="handled"/>
    </subProcess>
    <sequenceFlow id="arm" sourceRef="begin" targetRef="work_wait"/>
    <sequenceFlow id="finish" sourceRef="work_wait" targetRef="normal_end"/>`)
  await page.goto(`/process/internal/${receiver}`)
  await page.getByRole('button', { name: 'Await release · await_release', exact: true }).click()
  await expect(page.getByRole('combobox', { name: /^(Process signal|Signal du processus)$/ })).toHaveValue('Release approved')
  for (const code of [boundary, eventSubprocess]) {
    await page.goto(`/process/internal/${code}`)
    if (code === eventSubprocess) {
      await page.getByRole('button', { name: 'Release handler · handler', exact: true }).click()
      await page.getByRole('button', { name: /^(Edit subprocess|Éditer le sous-processus)$/ }).click()
    }
    await page.getByRole('button', { name: 'Catch release · scope_signal', exact: true }).click()
    await expect(page.getByRole('combobox', { name: /^(Process signal|Signal du processus)$/ })).toHaveValue('Release approved')
    const mode = code === boundary ? /^(Interrupt the attached activity|Interrompre l’activité associée)$/
      : /^(Interrupt the containing scope|Interrompre la portée englobante)$/
    await page.getByRole('switch', { name: mode }).click()
    const saving = page.waitForResponse(response => response.url().endsWith(`${endpoint}/${code}`) && response.request().method() === 'PUT')
    await saveDiagram(page)
    const saved = await saving
    expect(saved.ok(), await saved.text()).toBeTruthy()
    expect((await saved.json()).xml).toContain(code === boundary ? 'cancelActivity="true"' : 'isInterrupting="true"')
  }
  const launch = async (code, idempotencyKey) => {
    const response = await request.post(`${endpoint}/${code}/runs`, {
      headers, data: { agent_id: fixture.agent_id, input: {}, idempotency_key: idempotencyKey },
    })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).run_id
  }
  const inspect = async id => (await request.get(`/api/processes/internal/runs/${id}`, { headers })).json()
  const first = await launch(receiver, 'signal-receiver-1')
  const second = await launch(receiver, 'signal-receiver-2')
  expect(second).not.toBe(first)
  for (const id of [first, second])
    await expect.poll(async () => (await inspect(id)).node_statuses?.await_release).toBe('waiting')
  const attached = await launch(boundary), scoped = await launch(eventSubprocess)
  for (const id of [attached, scoped])
    await expect.poll(async () => (await inspect(id)).node_statuses?.work_wait).toBe('waiting')
  const emitted = await launch(sender)
  for (const id of [emitted, first, second, attached, scoped])
    await expect.poll(async () => (await inspect(id)).status, { timeout: 20_000 }).toBe('success')
  for (const id of [first, second])
    expect((await inspect(id)).nodes.map(node => node.node_key)).toEqual(['begin', 'await_release', 'end'])
  for (const id of [attached, scoped])
    expect((await inspect(id)).node_statuses).toMatchObject({ scope_signal: 'success', handled: 'success', work_wait: 'cancelled' })
})

test('a root BPMN Signal Start creates a run with its typed data', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const base = '/api/processes/internal/definitions'
  const add = async (title, variable, body) => {
    const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:tns="urn:synthetic:signal-start"
      xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:g="https://galaris.ai/bpmn/v1" targetNamespace="urn:synthetic:signal-start">
      <itemDefinition id="ReleaseData" structureRef="xsd:boolean"/>
      <signal id="Released" name="Release approved" structureRef="tns:ReleaseData"/>
      <process id="workflow" isExecutable="true"><property id="data" name="${variable}" itemSubjectRef="tns:ReleaseData"/>
        ${body}<sequenceFlow id="path" sourceRef="begin" targetRef="finish"/>
      </process>
    </definitions>`
    const response = await request.post(base, { headers, data: { title, xml, owner: 'user', agent_id: fixture.agent_id } })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).code
  }
  const target = await add('Synthetic Signal Start', 'released', `<startEvent id="begin" name="Start on release">
    <dataOutput id="port" itemSubjectRef="tns:ReleaseData"/>
    <dataOutputAssociation><sourceRef>port</sourceRef><targetRef>data</targetRef></dataOutputAssociation>
    <signalEventDefinition signalRef="tns:Released"/></startEvent>
    <endEvent id="finish"><extensionElements><g:variables>{"outputs":["released"]}</g:variables></extensionElements></endEvent>`)
  const source = await add('Synthetic throw for start', 'outgoing', `<startEvent id="begin">
    <extensionElements><g:variables>{"inputs":["outgoing"]}</g:variables></extensionElements></startEvent>
    <endEvent id="finish"><dataInput id="port" itemSubjectRef="tns:ReleaseData"/>
      <dataInputAssociation><sourceRef>data</sourceRef><targetRef>port</targetRef></dataInputAssociation>
      <signalEventDefinition signalRef="tns:Released"/>
    </endEvent>`)
  const list = async () => (await (await request.get(`/api/processes/internal/runs?code=${target}`, { headers })).json()).items
  expect(await list()).toHaveLength(0)
  const launch = (code, input = {}) => request.post(`${base}/${code}/runs`, { headers, data: { agent_id: fixture.agent_id, input } })
  const manual = await launch(target)
  expect(manual.status()).toBe(422)

  await page.goto(`/process/internal/${target}`)
  await page.getByRole('button', { name: 'Start on release · begin', exact: true }).click()
  const settings = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
  await expect(settings.getByRole('textbox', { name: /^(Process signal|Signal du processus)$/ })).toHaveValue('Release approved')
  await expect(settings.getByRole('textbox', { name: /^(Signal data variable|Variable de contenu du signal)$/ })).toHaveValue('released')
  await settings.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Start after release')
  await settings.getByRole('button', { name: /^(Close settings|Fermer les paramètres)$/ }).click()
  const saving = page.waitForResponse(response => response.url().endsWith(`${base}/${target}`) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  await page.reload()
  await expect(page.getByRole('button', { name: 'Start after release · begin', exact: true })).toBeVisible()

  const value = { type: 'bool', value: false }
  const trigger = await launch(source, { outgoing: value })
  expect(trigger.ok(), await trigger.text()).toBeTruthy()
  await expect.poll(async () => (await list()).map(row => row.status), { timeout: 20_000 }).toEqual(['success'])
  const [{ id }] = await list()
  const run = await (await request.get(`/api/processes/internal/runs/${id}`, { headers })).json()
  expect(run.start_event_id).toBe('begin')
  expect(run.nodes.map(node => node.node_key)).toEqual(['begin', 'finish'])
  expect(run.output).toEqual({ released: value })
})

test('the BPMN editor saves an additional start and launching it runs only its path', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic:explicit">
    <process id="dispatch" isExecutable="true">
      <startEvent id="open" name="Open request"/><startEvent id="reopen" name="Reopen request"/>
      <subProcess id="review" name="Review request"/>
      <endEvent id="recorded"/><endEvent id="closed"/>
      <sequenceFlow id="record" sourceRef="open" targetRef="recorded"/>
      <sequenceFlow id="repeat" sourceRef="reopen" targetRef="review"/>
      <sequenceFlow id="close" sourceRef="review" targetRef="closed"/>
    </process>
  </definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic alternate starts', owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  await page.getByRole('button', { name: 'Reopen request · reopen', exact: true }).press('Delete')
  await page.locator('[data-process-node="review"] [data-flow-port="input"]').click()
  await page.locator('.handle-menu').getByText(/^(Start|Début)$/, { exact: true }).click()
  await page.keyboard.press('Escape')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const { graph } = await saved.json()
  const start = graph.nodes.find(node => node.kind === 'start' && node.id !== 'open')
  expect(start).toBeDefined()
  await page.reload()
  await expect(page.getByRole('button', { name: new RegExp(`^(Start|Début) · ${start.id}$`) })).toBeVisible()

  const launch = selection => request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {}, ...selection } })
  expect((await launch({})).status()).toBe(422)
  const launched = await launch({ start_event_id: start.id })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  const run = await inspect()
  expect(run.start_event_id).toBe(start.id)
  expect(run.nodes.map(node => node.node_key)).toEqual([start.id, 'review', 'closed'])
})

test('direct process calls select a compatible child and detect later changes on validation', { tag: '@process-journey' }, async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const definitions = '/api/processes/internal/definitions'
  const variables = [{ name: 'request', type: 'string', nullable: false }, { name: 'result', type: 'int', nullable: false }]
  const childGraph = {
    schema_version: 'galaris.bpmn/v2', variables, nodes: [
      { id: 'start', kind: 'start', inputs: ['request'] }, { id: 'end', kind: 'end', outputs: ['result'] },
    ], flows: [{ id: 'child_flow', source: 'start', target: 'end' }],
  }
  const create = async (title, graph) => {
    const response = await request.post(definitions, { headers, data: { agent_id: fixture.agent_id, title, owner: 'user', graph } })
    expect(response.ok(), await response.text()).toBeTruthy()
    return response.json()
  }
  const child = await create('Compatible work', childGraph)
  const incompatible = { ...childGraph, variables: [variables[0], { ...variables[1], type: 'bool' }] }
  await create('Different result type', incompatible)
  await create('Different request type', { ...childGraph, variables: [{ ...variables[0], type: 'bool' }, variables[1]] })
  const parent = await create('Synthetic caller', { ...childGraph, nodes: [
    childGraph.nodes[0], { id: 'call', kind: 'call', title: 'Retrieve synthetic result', inputs: ['request'],
      config: { process_code: child.code, input_mapping: { $expr: 'data' } } }, childGraph.nodes[1],
  ], flows: [{ id: 'enter_call', source: 'start', target: 'call' }, { id: 'after_call', source: 'call', target: 'end' }] })

  await page.goto(`/process/internal/${parent.code}`)
  const activity = page.getByRole('button', { name: 'Retrieve synthetic result · call', exact: true })
  await activity.click()
  const dialog = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
  const called = dialog.getByRole('combobox', { name: /^(Called process|Processus appelé)$/ })
  await expect(dialog.getByText(/Choose a compatible process|Choisissez un processus compatible/)).toBeVisible()
  await expect(dialog.getByText(/Prepare inputs|Préparer les entrées/)).toHaveCount(0)
  const output = dialog.getByRole('combobox', { name: /^(Output variables|Variables de sortie)$/ })
  await output.click()
  const filtered = page.waitForResponse(response => response.url().endsWith('/api/processes/internal/call-targets')
    && response.request().postDataJSON().outputs.some(variable => variable.name === 'result'))
  await page.getByRole('option', { name: 'result', exact: true }).click()
  expect((await filtered).ok()).toBeTruthy()
  await output.press('Escape')
  await called.press('ArrowDown')
  const picker = page.getByRole('listbox')
  await expect(picker.getByRole('option', { name: 'Different request type' })).toBeVisible()
  await expect(picker.getByRole('option', { name: 'Different result type' })).toHaveCount(0)
  await picker.getByRole('option', { name: 'Compatible work', exact: true }).click()
  await expect(dialog.getByText(/Choose a compatible process|Choisissez un processus compatible/)).toHaveCount(0)
  const saving = page.waitForResponse(response => response.url().endsWith(`${definitions}/${parent.code}`) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const savedCall = (await saved.json()).graph.nodes.find(node => node.id === 'call')
  expect(savedCall).toMatchObject({ inputs: ['request'], outputs: ['result'], config: { process_code: child.code, direct_call: true } })
  expect(savedCall.config).not.toHaveProperty('input_mapping')
  const validate = async () => {
    const pending = page.waitForResponse(response => response.url().endsWith('/api/processes/internal/validate'))
    await page.getByRole('button', { name: /^(Validate|Valider)$/ }).click()
    return pending
  }
  expect((await validate()).ok()).toBeTruthy()
  const revision = { expected_revision: child.revision, graph: incompatible }
  const impact = await request.put(`${definitions}/${child.code}`, { headers, data: revision })
  expect(impact.status()).toBe(409)
  const review = (await impact.json()).detail
  expect(review.callers).toEqual([expect.objectContaining({ code: parent.code, node: 'Retrieve synthetic result' })])
  const updated = await request.put(`${definitions}/${child.code}`, { headers, data: { ...revision, confirm_call_impact: review.review } })
  expect(updated.ok(), await updated.text()).toBeTruthy()
  expect((await validate()).status()).toBe(422)
  await expect(page.getByRole('alert').filter({ hasText: 'Retrieve synthetic result: Incompatible output variable result' })).toBeVisible()
  await page.getByRole('button', { name: /^(Open the node|Ouvrir le nœud)$/ }).click()
  await expect(dialog).toBeVisible()
})

test('BPMN Call Activity starts its child at the entry selected by each incoming flow', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const definitions = '/api/processes/internal/definitions'
  const add = async (title, contents) => {
    const response = await request.post(definitions, { headers, data: {
      agent_id: fixture.agent_id, title, owner: 'user', ...contents,
    } })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).code
  }
  const child = await add('Synthetic called process', { graph: {
    schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn',
    nodes: ['open', 'reopen', 'opened', 'reopened'].map((id, index) => ({ id, kind: index < 2 ? 'start' : 'end' })),
    flows: [
      { id: 'finish_open', source: 'open', target: 'opened' },
      { id: 'finish_reopen', source: 'reopen', target: 'reopened' },
    ],
  } })
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      xmlns:target="https://galaris.ai/bpmn/v1" targetNamespace="urn:synthetic:call">
    <process id="parent_process" isExecutable="true">
      <startEvent id="begin"/><subProcess id="intake" name="Intake"/><subProcess id="renewal" name="Renewal"/>
      <callActivity id="call" name="Call child" calledElement="target:Process_${child}"/><endEvent id="finished"/>
      <sequenceFlow id="first" sourceRef="begin" targetRef="intake"/>
      <sequenceFlow id="second" sourceRef="begin" targetRef="renewal"/>
      <sequenceFlow id="fresh" sourceRef="intake" targetRef="call"/>
      <sequenceFlow id="again" sourceRef="renewal" targetRef="call"/>
      <sequenceFlow id="done" sourceRef="call" targetRef="finished"/>
    </process>
  </definitions>`
  const parent = await add('Synthetic parent process', { xml })
  const definition = `${definitions}/${parent}`
  await page.goto(`/process/internal/${parent}`)
  const startSetting = page.getByRole('textbox', { name: /^(Called Start Event ID|Identifiant du début appelé)$/ })
  const openFlow = origin => page.getByRole('button', {
    name: new RegExp(`^(Flow from ${origin} to call|Lien de ${origin} vers call)$`),
  }).press('Enter')
  await openFlow('intake')
  await startSetting.fill('open')
  await page.keyboard.press('Escape')
  await openFlow('renewal')
  await startSetting.fill('reopen')
  const save = async () => {
    const saving = page.waitForResponse(response => response.url().endsWith(definition) && response.request().method() === 'PUT')
    await saveDiagram(page)
    const saved = await saving
    expect(saved.ok(), await saved.text()).toBeTruthy()
    return saved.json()
  }
  const savedDefinition = await save()
  expect(savedDefinition.xml).toContain('calledElement=')
  expect(savedDefinition.graph.flows.filter(flow => flow.target === 'call').map(flow => flow.called_start_event_id).sort()).toEqual(['open', 'reopen'])
  expect(savedDefinition.graph.flows.find(flow => flow.id === 'again')).toMatchObject({ source: 'renewal', target: 'call' })
  await page.reload()
  await openFlow('renewal')
  await expect(startSetting).toHaveValue('reopen')

  const launched = await request.post(`${definition}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: parentRun } = await launched.json()
  const readRun = async id => (await request.get(`/api/processes/internal/runs/${id}`, { headers })).json()
  await expect.poll(async () => (await readRun(parentRun)).status, { timeout: 20_000 }).toBe('success')
  const children = await (await request.get(`/api/processes/internal/runs/${parentRun}/children`, { headers })).json()
  const runs = await Promise.all(children.items.map(item => readRun(item.id)))
  expect(runs.map(run => run.start_event_id).sort()).toEqual(['open', 'reopen'])
  for (const run of runs)
    expect(run.nodes.map(node => node.node_key)).toEqual([run.start_event_id, `${run.start_event_id}ed`])

})

test('editing one BPMN process preserves the collaboration document', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<bpmn:definitions xmlns:bpmn="http://www.omg.org/spec/BPMN/20100524/MODEL"
        xmlns:tns="urn:synthetic:collaboration" targetNamespace="urn:synthetic:collaboration">
      <bpmn:message id="Receipt" name="Receipt"/>
      <bpmn:process id="Seller" isExecutable="true">
        <bpmn:startEvent id="order" name="Order"/><bpmn:subProcess id="dispatch"/><bpmn:endEvent id="receipt"/>
        <bpmn:sequenceFlow id="produce" sourceRef="order" targetRef="dispatch"/>
        <bpmn:sequenceFlow id="close" sourceRef="dispatch" targetRef="receipt"/>
      </bpmn:process>
      <bpmn:process id="Buyer" isExecutable="true">
        <bpmn:startEvent id="begin"/>
        <bpmn:receiveWork id="check" messageRef="tns:Receipt"/>
        <bpmn:endEvent id="done"/>
        <bpmn:sequenceFlow id="receive" sourceRef="begin" targetRef="check"/>
        <bpmn:sequenceFlow id="finish" sourceRef="check" targetRef="done"/>
      </bpmn:process>
      <bpmn:collaboration id="Sale">
        <bpmn:participant id="Vendor" processRef="tns:Seller"/>
        <bpmn:participant id="Customer" processRef="tns:Buyer"/>
        <bpmn:messageFlow id="Notify" sourceRef="tns:dispatch" targetRef="tns:check" messageRef="tns:Receipt"/>
      </bpmn:collaboration>
    </bpmn:definitions>`
  const base = '/api/processes/internal/definitions'
  const data = { agent_id: fixture.agent_id, title: 'Synthetic BPMN collaboration', owner: 'user', xml }
  const ambiguous = await request.post(base, { headers, data })
  expect(ambiguous.status()).toBe(422)
  expect((await ambiguous.json()).detail).toContain('Seller, Buyer')
  const invalidXml = xml.replace('targetRef="done"', '')
  const validated = await request.post('/api/processes/internal/validate', { headers, data: { xml: invalidXml, process_ref: 'Seller' } })
  expect(validated.status()).toBe(422)
  expect((await validated.json()).detail).toMatch(/BPMN 2\.0\.2 XML Schema.*line \d+.*targetRef/)
  const crossProcess = await request.post('/api/processes/internal/validate', { headers, data: {
    xml: xml.replace('sourceRef="check" targetRef="done"', 'sourceRef="check" targetRef="receipt"'), process_ref: 'Seller',
  } })
  expect(crossProcess.status()).toBe(422)
  expect((await crossProcess.json()).detail).toMatch(/Sequence Flow finish.*same Process/)
  const conditionalStart = await request.post('/api/processes/internal/validate', { headers, data: {
    xml: xml.replace('<bpmn:sequenceFlow id="receive" sourceRef="begin" targetRef="check"/>',
      '<bpmn:sequenceFlow id="receive" sourceRef="begin" targetRef="check"><bpmn:conditionExpression>true()</bpmn:conditionExpression></bpmn:sequenceFlow>'),
    process_ref: 'Seller',
  } })
  expect(conditionalStart.status()).toBe(422)
  expect((await conditionalStart.json()).detail).toMatch(/Sequence Flow receive.*Start Event.*condition/)
  const rejected = await request.post(base, { headers, data: { ...data, xml: invalidXml, process_ref: 'Seller' } })
  expect(rejected.status()).toBe(422)
  const imported = await request.post(base, { headers, data: { ...data, process_ref: 'Seller' } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `${base}/${code}`
  const catalog = await request.get(`${path}/collaborations`, { headers })
  expect(catalog.ok(), await catalog.text()).toBeTruthy()
  const { revision, collaborations } = await catalog.json()
  expect(collaborations[0].participants.map(participant => participant.id)).toEqual(['Vendor', 'Customer'])
  const rejectedUpdate = await request.put(path, { headers, data: { xml: invalidXml, process_ref: 'Seller', expected_revision: revision } })
  expect(rejectedUpdate.status()).toBe(422)
  const retained = await request.get(path, { headers })
  expect(retained.ok()).toBeTruthy()
  expect((await retained.json()).revision).toBe(revision)
  const editPath = `${path}/collaborations/Sale`
  const invalid = await request.patch(editPath, { headers, data: {
    expected_revision: revision,
    message_flows: [{ id: 'InternalNotice', source_ref: 'Vendor', target_ref: 'dispatch' }],
  } })
  expect(invalid.status()).toBe(422)
  const changed = await request.patch(editPath, { headers, data: {
    expected_revision: revision,
    participants: [{ id: 'Courier', name: 'Courier' }],
    message_flows: [{ id: 'Ready', name: 'Ready for delivery', source_ref: 'dispatch', target_ref: 'Courier' }],
  } })
  expect(changed.ok(), await changed.text()).toBeTruthy()
  expect((await changed.json()).revision).toBe(revision + 1)
  const stale = await request.patch(editPath, { headers, data: { expected_revision: revision, name: 'Stale sale' } })
  expect(stale.status()).toBe(409)
  await page.goto(`/process/internal/${code}?view=model`)
  await page.getByRole('button', { name: 'Order · order', exact: true }).click()
  const inspector = page.getByRole('dialog')
  await inspector.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Accept order')
  await page.keyboard.press('Escape')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const result = await saved.json()
  expect(result.xml).toContain('<bpmn:process id="Buyer"')
  expect(result.xml).toContain('<bpmn:messageFlow id="Notify" sourceRef="tns:dispatch" targetRef="tns:check"')
  expect(result.xml).toContain('<bpmn:messageFlow id="Ready" sourceRef="dispatch" targetRef="Courier"')
  expect(result.graph.nodes.map(node => node.id)).toEqual(['order', 'dispatch', 'receipt'])
  const download = page.waitForEvent('download')
  await page.getByRole('button', { name: /^(Download process XML|Télécharger le processus en XML)$/ }).click()
  expect(await readFile(await (await download).path(), 'utf8')).toBe(result.xml)
  const removal = { expected_revision: result.revision, remove_participants: ['Courier'] }
  const blocked = await request.patch(editPath, { headers, data: removal })
  expect(blocked.status()).toBe(422)
  expect((await blocked.json()).detail).toContain('Courier is still referenced by Ready')
  const removed = await request.patch(editPath, { headers, data: { ...removal, remove_message_flows: ['Ready'] } })
  expect(removed.ok(), await removed.text()).toBeTruthy()
  const reopened = (await removed.json()).collaborations[0]
  expect(reopened.participants.map(participant => participant.id)).toEqual(['Vendor', 'Customer'])
  expect(reopened.message_flows.map(flow => flow.id)).toEqual(['Notify'])
  await page.reload()
  await expect(page.getByRole('button', { name: 'Accept order · order', exact: true })).toBeVisible()

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  expect((await inspect()).nodes.map(node => node.node_key)).toEqual(['order', 'dispatch', 'receipt'])
})

test('an imported BPMN Message wait resumes only for its qualified reference', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const namespace = 'urn:synthetic:delivery'
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:m="${namespace}" targetNamespace="${namespace}">
    <message id="Delivered" name="Order delivered"/>
    <message id="Other" name="Order delivered"/>
    <process id="ReceiveDelivery" isExecutable="true">
      <startEvent id="open"/>
      <intermediateCatchEvent id="delivery" name="Await delivery"><messageEventDefinition messageRef="m:Delivered"/></intermediateCatchEvent>
      <endEvent id="closed"/>
      <sequenceFlow id="startWaiting" sourceRef="open" targetRef="delivery"/>
      <sequenceFlow id="complete" sourceRef="delivery" targetRef="closed"/>
    </process>
  </definitions>`
  const base = '/api/processes/internal/definitions'
  const imported = await request.post(base, { headers, data: { agent_id: fixture.agent_id, title: 'Delivery confirmation', owner: 'user', xml } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `${base}/${code}`
  await page.goto(`/process/internal/${code}`)
  await page.getByRole('button', { name: 'Await delivery · delivery', exact: true }).click()
  await expect(page.getByRole('textbox', { name: /^(Process message|Message du processus)$/ })).toHaveValue('Order delivered')
  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const runPath = `/api/processes/internal/runs/${identity}`
  const inspect = async () => (await request.get(runPath, { headers })).json()
  const message_ref = { namespace, id: 'Delivered' }
  await expect.poll(async () => (await inspect()).operational.activities.flatMap(activity => activity.waits ?? [])
    .map(wait => wait.message_ref)).toContainEqual(message_ref)
  const event_id = 'b2927a87-46a7-466a-876e-1fa0cf31be89'
  const wrong = await request.post(`${runPath}/events`, { headers, data: { event_id, message_ref: { ...message_ref, id: 'Other' } } })
  expect(wrong.status()).toBe(422)
  const sent = await request.post(`${runPath}/events`, { headers, data: { event_id, message_ref } })
  expect(sent.ok(), await sent.text()).toBeTruthy()
  await expect.poll(async () => (await inspect()).status).toBe('success')
})

for (const form of ['events', 'work_items', 'payload', 'structured payload', 'transformed payload', 'assigned payload', 'start', 'end-to-start', 'receive-start', 'gateway-start', 'parallel-gateway-start', 'parallel-gateway-retry', 'start-conversation', 'pool-conversation', 'message-subprocess', 'message-boundary', 'shared-pools', 'pool-waits', 'pool-start-by-sender', 'pool-start-by-operation']) {
  const fromEnd = form === 'end-to-start'
  const receiveStarts = form === 'receive-start'
  const retryParallel = form === 'parallel-gateway-retry'
  const messageSubprocess = form === 'message-subprocess'
  const messageBoundary = form === 'message-boundary'
  const sharedPools = form === 'shared-pools'
  const poolWaits = form === 'pool-waits'
  const poolStartBySender = form === 'pool-start-by-sender'
  const poolStartByOperation = form === 'pool-start-by-operation'
  const poolConversation = form === 'pool-conversation'
  const scopedMessage = messageSubprocess || messageBoundary
  const parallel = form === 'parallel-gateway-start' || retryParallel
  const startConversation = form === 'start-conversation' || poolConversation
  const twoMessages = parallel || startConversation
  const gatewayStarts = form === 'gateway-start' || parallel
  const transformed = form === 'transformed payload'
  const assigned = form === 'assigned payload'
  const extractsField = transformed || assigned
  const structured = form === 'structured payload' || extractsField
  const startsProcess = form === 'start' || fromEnd || receiveStarts || gatewayStarts || startConversation || poolStartBySender || poolStartByOperation
  const behavior = messageBoundary ? 'interrupts the activity attached to a Message boundary'
    : messageSubprocess ? 'opens the interrupting Message event subprocess in its receiving run'
    : retryParallel ? 'replays received parallel gateway messages on retry'
    : parallel ? 'combines correlated messages for a parallel Event-Based Gateway'
    : poolConversation ? 'opens two Message Starts in the addressed pool for one BPMN Conversation'
    : startConversation ? 'opens two Message Starts in one BPMN Conversation'
    : gatewayStarts ? 'starts only the winning branch of an instantiating Event-Based Gateway'
    : receiveStarts ? 'starts its receiving process through an instantiating Receive Work'
    : fromEnd ? 'passes typed data from a Message End to a Message Start'
    : poolStartBySender ? 'starts the branch associated with the sender of a shared Message'
    : poolStartByOperation ? 'starts only the branch for the qualified BPMN operation'
    : startsProcess ? 'starts its receiving process'
    : poolWaits ? 'resumes the sole active wait in a pool with two possible receivers'
    : sharedPools ? 'resumes only the addressed pool when two pools share a process' : `resumes its receiving process using ${form}`
  test(`a BPMN Message Flow automatically ${behavior}`, async ({ page, request }) => {
    const fixture = await seedAccount()
    const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
    const namespace = 'urn:synthetic:dispatch'
    const withPayload = form === 'payload' || structured || fromEnd || receiveStarts || gatewayStarts || scopedMessage || startConversation
    const sendPort = '<dataInput id="sendPort" itemSubjectRef="m:NoticeText"/>'
    const sendSet = '<inputSet><dataInputRefs>sendPort</dataInputRefs></inputSet>'
    const sendAssociation = '<dataInputAssociation><sourceRef>outgoingData</sourceRef><targetRef>sendPort</targetRef></dataInputAssociation>'
    const receivePort = '<dataOutput id="receivePort" itemSubjectRef="m:NoticeText"/>'
    const receiveSet = '<outputSet><dataOutputRefs>receivePort</dataOutputRefs></outputSet>'
    const transformation = transformed
      ? `<transformation xmlns:access="http://www.omg.org/spec/BPMN/20100524/MODEL">string(access:getDataOutput('receivePort')/field[@name="order"]/field[@name="number"])</transformation>`
      : ''
    const assignment = assigned ? `<assignment xmlns:access="http://www.omg.org/spec/BPMN/20100524/MODEL">
      <from>access:getDataOutput('receivePort')/field[@name="order"]/field[@name="number"]</from>
      <to>access:getProcessProperty('receivedText')</to>
    </assignment>` : ''
    const receiveAssociation = `<dataOutputAssociation>${assigned ? '' : '<sourceRef>receivePort</sourceRef>'}<targetRef>incomingData</targetRef>${transformation}${assignment}</dataOutputAssociation>`
    const sendData = withPayload ? `<ioSpecification>${sendPort}${sendSet}<outputSet/></ioSpecification>${sendAssociation}` : ''
    const correlationSelection = parallel ? '<extensionElements><galaris:variables>{"inputs":["order"]}</galaris:variables><galaris:config>{"correlation_variable":"order"}</galaris:config></extensionElements>' : ''
    const receiveData = withPayload ? `<ioSpecification>${receivePort}<inputSet/>${receiveSet}</ioSpecification>${receiveAssociation}` : ''
    const definition = poolStartByOperation ? '<messageEventDefinition messageRef="m:Dispatched"><operationRef>m:DispatchNotice</operationRef></messageEventDefinition>'
      : '<messageEventDefinition messageRef="m:Dispatched"/>'
    const emitter = fromEnd ? `<endEvent id="send" name="Dispatch order">${sendPort}${sendAssociation}${sendSet}${definition}</endEvent>`
      : form !== 'events' ? `<sendWork id="send" name="Dispatch order"${poolStartByOperation ? ' operationRef="m:DispatchNotice"' : ''}>${correlationSelection}${sendData}</sendWork>`
      : '<intermediateThrowEvent id="send" name="Dispatch order"><messageEventDefinition messageRef="m:Dispatched"/></intermediateThrowEvent>'
    const recipient = messageSubprocess ? `
        <subProcess id="noticeHandler" triggeredByEvent="true">
          <startEvent id="receive" name="Wait for order" isInterrupting="false">${receivePort + receiveAssociation + receiveSet}${definition}</startEvent>
          <endEvent id="received"><extensionElements><galaris:variables>{"outputs":["receivedText"]}</galaris:variables></extensionElements></endEvent>
          <sequenceFlow id="handleNotice" sourceRef="receive" targetRef="received"/>
        </subProcess>
        <intermediateCatchEvent id="mainWait"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <endEvent id="mainEnd"/>
        <sequenceFlow id="beginMain" sourceRef="receiveStart" targetRef="mainWait"/>
        <sequenceFlow id="endMain" sourceRef="mainWait" targetRef="mainEnd"/>`
      : messageBoundary ? `
        <subProcess id="work">
          <startEvent id="workStart"/>
          <intermediateCatchEvent id="mainWait"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
          <endEvent id="workEnd"/>
          <sequenceFlow id="startWork" sourceRef="workStart" targetRef="mainWait"/>
          <sequenceFlow id="endWork" sourceRef="mainWait" targetRef="workEnd"/>
        </subProcess>
        <boundaryEvent id="receive" name="Wait for order" attachedToRef="work" cancelActivity="false">${receivePort + receiveAssociation + receiveSet}${definition}</boundaryEvent>
        <endEvent id="received"><extensionElements><galaris:variables>{"outputs":["receivedText"]}</galaris:variables></extensionElements></endEvent>
        <endEvent id="mainEnd"/>
        <sequenceFlow id="beginMain" sourceRef="receiveStart" targetRef="work"/>
        <sequenceFlow id="endMain" sourceRef="work" targetRef="mainEnd"/>
        <sequenceFlow id="finishNotice" sourceRef="receive" targetRef="received"/>`
      : receiveStarts || gatewayStarts
      ? `<receiveWork id="receive" name="Wait for order" messageRef="m:Dispatched"${receiveStarts ? ' instantiate="true"' : ''}>${receiveData}</receiveWork>`
      : startsProcess
      ? `<startEvent id="receive" name="Wait for order">${fromEnd || startConversation ? receivePort + receiveAssociation + receiveSet : ''}${definition}</startEvent>`
      : form !== 'events' ? `<receiveWork id="receive" name="Wait for order" messageRef="m:Dispatched">${receiveData}</receiveWork>`
        : '<intermediateCatchEvent id="receive" name="Wait for order"><messageEventDefinition messageRef="m:Dispatched"/></intermediateCatchEvent>'
    const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:m="${namespace}" targetNamespace="${namespace}"
      xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:galaris="https://galaris.ai/bpmn/v1"${structured ? ' xmlns:orders="urn:synthetic:notice-types"' : ''}>
      ${structured ? '<import namespace="urn:synthetic:notice-types" location="order-notice.xsd" importType="http://www.w3.org/2001/XMLSchema"/>' : ''}
      ${withPayload ? `<itemDefinition id="NoticeText" structureRef="${structured ? 'orders:OrderNotice' : 'xsd:string'}"/>` : ''}
      ${extractsField ? '<itemDefinition id="ExtractedOrder" structureRef="xsd:string"/>' : ''}
      <message id="Dispatched" name="Order dispatched" ${withPayload ? 'itemRef="m:NoticeText"' : ''}/>
      ${poolStartByOperation ? `<interface id="ShippingOrders" name="Shipping orders">
        <operation id="DispatchNotice" name="Dispatch order"><inMessageRef>m:Dispatched</inMessageRef></operation>
        <operation id="Replace" name="Replace order"><inMessageRef>m:Dispatched</inMessageRef></operation>
      </interface>` : ''}
      ${gatewayStarts || startConversation ? `<message id="BackOrder"${startConversation ? ' itemRef="m:NoticeText"' : ''}/>` : ''}
      ${startConversation ? `<correlationProperty id="NoticeReference" type="xsd:string">
        <correlationPropertyRetrievalExpression messageRef="m:Dispatched"><messagePath>$payload</messagePath></correlationPropertyRetrievalExpression>
        <correlationPropertyRetrievalExpression messageRef="m:BackOrder"><messagePath>$payload</messagePath></correlationPropertyRetrievalExpression>
      </correlationProperty>` : ''}
      <process id="Sender" isExecutable="true">
        ${parallel ? '<extensionElements><galaris:workflow>{"schema_version":"galaris.bpmn/v2","token_semantics":"bpmn","variables":[{"name":"order","type":"string","nullable":false}]}</galaris:workflow></extensionElements>' : ''}
        ${withPayload ? '<property id="outgoingData" name="outgoing" itemSubjectRef="m:NoticeText"/>' : ''}
        <startEvent id="open">${withPayload ? `<extensionElements><galaris:variables>{"inputs":["outgoing"${parallel ? ',"order"' : ''}]}</galaris:variables></extensionElements>` : ''}</startEvent>
        ${emitter}
        ${twoMessages ? `<startEvent id="openBackOrder"><extensionElements><galaris:variables>{"inputs":[${parallel ? '"order"' : '"outgoing"'}]}</galaris:variables></extensionElements></startEvent>
          <sendWork id="sendBackOrder" messageRef="m:BackOrder">${parallel ? correlationSelection : sendData.replaceAll('sendPort', 'backOrderPort')}</sendWork>
          <sequenceFlow id="toBackOrder" sourceRef="openBackOrder" targetRef="sendBackOrder"/>
          <sequenceFlow id="sentBackOrder" sourceRef="sendBackOrder" targetRef="sent"/>` : ''}
        ${fromEnd ? '' : '<endEvent id="sent"/>'}
        <sequenceFlow id="toSend" sourceRef="open" targetRef="send"/>
        ${fromEnd ? '' : '<sequenceFlow id="toSent" sourceRef="send" targetRef="sent"/>'}
      </process>
      <process id="Receiver" isExecutable="true">
        ${withPayload ? `<property id="incomingData" name="receivedText" itemSubjectRef="m:${extractsField ? 'ExtractedOrder' : 'NoticeText'}"/>` : ''}
        ${startsProcess ? '' : '<startEvent id="receiveStart"/>'}
        ${recipient}
        ${poolWaits ? `<startEvent id="alternateStart"/>
          <receiveWork id="alternateReceive" messageRef="m:Dispatched"/>
          <sequenceFlow id="toAlternate" sourceRef="alternateStart" targetRef="alternateReceive"/>
          <sequenceFlow id="finishAlternate" sourceRef="alternateReceive" targetRef="received"/>` : ''}
        ${poolStartBySender ? `<startEvent id="alternateReceive">${definition}</startEvent>
          <sequenceFlow id="finishAlternate" sourceRef="alternateReceive" targetRef="received"/>` : ''}
        ${poolStartByOperation ? `<receiveWork id="replaceOrder" instantiate="true" messageRef="m:Dispatched" operationRef="m:Replace"/>
          <sequenceFlow id="finishReplace" sourceRef="replaceOrder" targetRef="received"/>` : ''}
        ${startConversation ? `<startEvent id="awaitBackOrder"><messageEventDefinition messageRef="m:BackOrder"/></startEvent>
          <intermediateCatchEvent id="holdOrder"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
          <sequenceFlow id="keepOrderOpen" sourceRef="receive" targetRef="holdOrder"/>
          <sequenceFlow id="receiveBackOrder" sourceRef="awaitBackOrder" targetRef="received"/>` : ''}
        ${gatewayStarts ? `
          <eventBasedGateway id="chooseArrival" instantiate="true"${parallel ? ' eventGatewayType="Parallel"' : ''}/>
          <receiveWork id="awaitBackOrder" messageRef="m:BackOrder"/>
          <endEvent id="doneBackOrder"/>
          <sequenceFlow id="order" sourceRef="chooseArrival" targetRef="receive"/>
          <sequenceFlow id="backOrder" sourceRef="chooseArrival" targetRef="awaitBackOrder"/>
          ${retryParallel ? `<intermediateCatchEvent id="hold"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
            <sequenceFlow id="toHold" sourceRef="awaitBackOrder" targetRef="hold"/>` : ''}
          <sequenceFlow id="finishBackOrder" sourceRef="${retryParallel ? 'hold' : 'awaitBackOrder'}" targetRef="doneBackOrder"/>` : ''}
        ${scopedMessage ? '' : `
          <endEvent id="received">${withPayload ? '<extensionElements><galaris:variables>{"outputs":["receivedText"]}</galaris:variables></extensionElements>' : ''}</endEvent>
          ${startsProcess ? '' : '<sequenceFlow id="toReceive" sourceRef="receiveStart" targetRef="receive"/>'}
          <sequenceFlow id="toReceived" sourceRef="${startConversation ? 'holdOrder' : 'receive'}" targetRef="received"/>`}
      </process>
      <collaboration id="Dispatch">
        <participant id="Shipping" processRef="m:Sender"/>
        <participant id="Warehouse" processRef="m:Receiver"/>
        ${sharedPools || poolConversation ? '<participant id="ReserveWarehouse" processRef="m:Receiver"/>' : ''}
        ${poolStartBySender ? '<participant id="ReserveShipping"/>' : ''}
        <messageFlow id="OrderNotice" sourceRef="m:send" targetRef="m:${sharedPools || poolConversation || poolWaits || poolStartBySender || poolStartByOperation ? 'Warehouse' : 'receive'}" messageRef="m:Dispatched"/>
        ${poolStartBySender ? '<messageFlow id="ReserveNotice" sourceRef="m:ReserveShipping" targetRef="m:alternateReceive" messageRef="m:Dispatched"/>' : ''}
        ${twoMessages ? `<messageFlow id="BackOrderNotice" sourceRef="m:sendBackOrder" targetRef="m:${poolConversation ? 'Warehouse' : 'awaitBackOrder'}" messageRef="m:BackOrder"/>` : ''}
        ${startConversation ? `<conversation id="DispatchConversation">
          <participantRef>m:Shipping</participantRef><participantRef>m:Warehouse</participantRef>
          <messageFlowRef>m:OrderNotice</messageFlowRef><messageFlowRef>m:BackOrderNotice</messageFlowRef>
          <correlationKey id="NoticeKey"><correlationPropertyRef>m:NoticeReference</correlationPropertyRef></correlationKey>
        </conversation>` : ''}
      </collaboration>
    </definitions>`
    const base = '/api/processes/internal/definitions'
    const importProcess = async process_ref => {
      const response = await request.post(base, { headers, data: { agent_id: fixture.agent_id, title: process_ref, owner: 'user', xml, process_ref } })
      expect(response.ok(), await response.text()).toBeTruthy()
      return (await response.json()).code
    }
    const sender = await importProcess('Sender')
    const receiver = await importProcess('Receiver')
    await page.goto(`/process/internal/${sender}`)
    await page.getByRole('button', { name: 'Dispatch order · send', exact: true }).click()
    await expect(page.getByRole('textbox', { name: /^(Process message|Message du processus)$/ })).toHaveValue('Order dispatched')
    if (fromEnd || structured)
      await expect(page.getByRole('textbox', { name: /^(Message data variable|Variable de contenu du message)$/ })).toHaveValue('outgoing')
    if (form !== 'events') {
      await page.goto(`/process/internal/${receiver}`)
      if (messageSubprocess) {
        await page.getByRole('button', { name: /^(Message event subprocess|Sous-processus sur message) · noticeHandler$/ }).click()
        await page.getByRole('button', { name: /^(Edit subprocess|Éditer le sous-processus)$/ }).click()
      }
      if (gatewayStarts) {
        const gatewayLabel = parallel ? /^(Parallel start by messages|Démarrage parallèle par messages) · chooseArrival$/
          : /^(Start on first event|Démarrage au premier événement) · chooseArrival$/
        await expect(page.getByRole('button', { name: gatewayLabel })).toBeVisible()
      }
      await page.getByRole('button', { name: 'Wait for order · receive', exact: true }).click()
      await expect(page.getByRole('textbox', { name: /^(Process message|Message du processus)$/ })).toHaveValue('Order dispatched')
      if (withPayload)
        await expect(page.getByRole('textbox', { name: /^(Message data variable|Variable de contenu du message)$/ })).toHaveValue('receivedText')
      if (receiveStarts)
        await expect(page.getByRole('button', { name: 'Wait for order · receive', exact: true }))
          .toContainText(/Receive and start process|Réception et démarrage du processus/)
      if (scopedMessage) {
        const modeLabel = messageBoundary ? /^(Interrupt the attached activity|Interrompre l’activité associée)$/
          : /^(Interrupt the containing scope|Interrompre la portée englobante)$/
        await page.getByRole('switch', { name: modeLabel }).click()
        const saving = page.waitForResponse(response => response.url().endsWith(`${base}/${receiver}`) && response.request().method() === 'PUT')
        await saveDiagram(page)
        const saved = await saving
        expect(saved.ok(), await saved.text()).toBeTruthy()
        expect((await saved.json()).xml).toContain(messageBoundary ? 'cancelActivity="true"' : 'isInterrupting="true"')
      }
    }
    const launch = async (code, input = {}, start_event_id, bpmn_participant) => {
      const response = await request.post(`${base}/${code}/runs`, {
        headers, data: { agent_id: fixture.agent_id, input, start_event_id, bpmn_participant },
      })
      expect(response.ok(), await response.text()).toBeTruthy()
      return (await response.json()).run_id
    }
    const inspect = async id => (await request.get(`/api/processes/internal/runs/${id}`, { headers })).json()
    if (startsProcess) {
      const manual = await request.post(`${base}/${receiver}/runs`, { headers, data: { agent_id: fixture.agent_id } })
      expect(manual.status()).toBe(422)
    }
    const payload = structured ? { type: 'object', value: {
      order: { type: 'object', value: { number: { type: 'string', value: '456' } } },
      lines: { type: 'array', value: [{ type: 'int', value: 0 }, { type: 'int', value: 2 }] },
      urgent: { type: 'bool', value: false },
    } } : { type: 'string', value: 'Synthetic delivery 456' }
    const order = { type: 'string', value: 'Synthetic batch 456' }
    let received
    let otherPool
    if (sharedPools) {
      const participant = id => ({ namespace, collaboration: 'Dispatch', id })
      const invalid = await request.post(`${base}/${receiver}/runs`, {
        headers, data: { agent_id: fixture.agent_id, bpmn_participant: participant('Shipping') },
      })
      expect(invalid.status()).toBe(422)
      otherPool = await launch(receiver, {}, undefined, participant('ReserveWarehouse'))
      received = await launch(receiver, {}, undefined, participant('Warehouse'))
      await expect.poll(async () => Promise.all([received, otherPool].map(async id =>
        (await inspect(id)).nodes.find(node => node.node_key === 'receive')?.status))).toEqual(['waiting', 'waiting'])
    } else if (scopedMessage) {
      received = await launch(receiver)
      await expect.poll(async () => (await inspect(received)).nodes.find(node => node.node_key === 'mainWait')?.status).toBe('waiting')
    }
    const sent = await launch(sender, parallel ? { outgoing: payload, order } : withPayload ? { outgoing: payload } : {},
      twoMessages ? 'open' : undefined)
    await expect.poll(async () => (await inspect(sent)).status, { timeout: 20_000 }).toBe('success')
    if (startsProcess) {
      const list = async () => (await (await request.get(`/api/processes/internal/runs?code=${receiver}`, { headers })).json()).items
      if (startConversation) {
        await expect.poll(async () => (await list()).length).toBe(1)
        const runId = (await list())[0].id
        await expect.poll(async () => (await inspect(runId)).nodes.find(node => node.node_key === 'holdOrder')?.status).toBe('waiting')
        const reply = await launch(sender, { outgoing: payload }, 'openBackOrder')
        await expect.poll(async () => (await inspect(reply)).status).toBe('success')
        await expect.poll(async () => (await inspect(runId)).nodes.find(node => node.node_key === 'awaitBackOrder')?.status).toBe('success')
        expect((await list()).map(run => run.id)).toEqual([runId])
        await page.reload()
        await expect(page.getByText(runId, { exact: true })).toBeVisible()
        return
      }
      if (parallel) await expect.poll(async () => (await list()).length).toBe(1)
      else await expect.poll(async () => (await list()).map(run => run.status), { timeout: 20_000 }).toEqual(['success'])
      received = (await list())[0].id
      if (parallel) {
        await expect.poll(async () => (await inspect(received)).operational.activities.flatMap(activity => activity.waits ?? [])
          .map(wait => wait.message_ref?.id)).toContain('BackOrder')
        const backOrder = await launch(sender, { order }, 'openBackOrder')
        await expect.poll(async () => (await inspect(backOrder)).status, { timeout: 20_000 }).toBe('success')
        await expect.poll(async () => (await list()).map(run => run.id), { timeout: 20_000 }).toEqual([received])
        if (retryParallel) {
          await expect.poll(async () => (await inspect(received)).nodes
            .find(node => node.node_key === 'hold')?.status).toBe('waiting')
          const runPath = `/api/processes/internal/runs/${received}`
          const cancelled = await request.post(`${runPath}/cancel`, { headers })
          expect(cancelled.ok(), await cancelled.text()).toBeTruthy()
          await expect.poll(async () => (await inspect(received)).status).toBe('cancelled')
          const definitionPath = `${base}/${receiver}`
          const revision = await (await request.get(definitionPath, { headers })).json()
          revision.graph.nodes = revision.graph.nodes.filter(node => node.id !== 'hold')
          revision.graph.flows = revision.graph.flows.filter(flow => flow.id !== 'toHold')
          revision.graph.flows.find(flow => flow.id === 'finishBackOrder').source = 'awaitBackOrder'
          const saved = await request.put(definitionPath, { headers, data: { graph: revision.graph, expected_revision: revision.revision } })
          expect(saved.ok(), await saved.text()).toBeTruthy()
          const restarted = await request.post(`${runPath}/retry`, { headers })
          expect(restarted.ok(), await restarted.text()).toBeTruthy()
          const next = (await restarted.json()).run_id
          expect(next).not.toBe(received)
          received = next
        }
      }
    } else if (!scopedMessage && !sharedPools) {
      received = await launch(receiver, {}, poolWaits ? 'receiveStart' : undefined)
    }
    await expect.poll(async () => (await inspect(received)).status, { timeout: 20_000 }).toBe('success')
    const result = await inspect(received)
    if (sharedPools)
      expect((await inspect(otherPool)).nodes.find(node => node.node_key === 'receive').status).toBe('waiting')
    const visited = result.nodes.map(node => node.node_key)
    if (parallel) expect(visited.sort()).toEqual(['awaitBackOrder', 'chooseArrival', 'doneBackOrder', 'receive', 'received'])
    else if (scopedMessage) {
      expect(visited.sort()).toEqual(messageBoundary ? ['mainWait', 'receive', 'receiveStart', 'received', 'work', 'workStart']
        : ['mainWait', 'noticeHandler', 'receive', 'receiveStart', 'received'])
      expect(result.nodes.find(node => node.node_key === 'mainWait').status).toBe('cancelled')
    }
    else expect(visited).toEqual(gatewayStarts ? ['chooseArrival', 'receive', 'received']
      : startsProcess ? ['receive', 'received'] : ['receiveStart', 'receive', 'received'])
    if (withPayload) expect(result.output).toEqual({ receivedText: extractsField ? { type: 'string', value: '456' } : payload })
  })
}

for (const scoped of [true, false]) test(scoped
  ? 'a Parallel Multiple Event Sub-Process interrupts only after both Messages arrive'
  : 'a Parallel Multiple Intermediate Catch wins a gateway only after both Messages arrive', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const namespace = 'urn:synthetic:scoped-starts'
  const waitNode = scoped ? 'mainWait' : 'choice'
  const catchTag = scoped ? 'startEvent' : 'intermediateCatchEvent'
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:t="${namespace}"
    xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC"
    xmlns:di="http://www.omg.org/spec/DD/20100524/DI" targetNamespace="${namespace}">
    <message id="Approval"/><message id="Confirmation"/>
    <process id="Review" isExecutable="true">
      <startEvent id="open"/>
      ${scoped ? '' : '<eventBasedGateway id="choice"/>'}
      <intermediateCatchEvent id="mainWait"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
      <endEvent id="normalEnd"/>
      <sequenceFlow id="wait" sourceRef="open" targetRef="${waitNode}"/>
      <sequenceFlow id="finish" sourceRef="mainWait" targetRef="normalEnd"/>
      ${scoped ? '<subProcess id="verified" triggeredByEvent="true">' : ''}
        <${catchTag} id="both" parallelMultiple="true"${scoped ? ' isInterrupting="true"' : ''}>
          <messageEventDefinition messageRef="t:Approval"/><messageEventDefinition messageRef="t:Confirmation"/>
        </${catchTag}>
        <endEvent id="handled"/>
        <sequenceFlow id="accept" sourceRef="both" targetRef="handled"/>
      ${scoped ? '</subProcess>' : `
        <sequenceFlow id="timeout" sourceRef="choice" targetRef="mainWait"/>
        <sequenceFlow id="waitForBoth" sourceRef="choice" targetRef="both"/>`}
    </process>
    <bpmndi:BPMNDiagram id="reviewDiagram"><bpmndi:BPMNPlane id="reviewPlane" bpmnElement="Review">
      <bpmndi:BPMNShape id="open_di" bpmnElement="open"><dc:Bounds x="100" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="wait_di" bpmnElement="mainWait"><dc:Bounds x="240" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="end_di" bpmnElement="normalEnd"><dc:Bounds x="380" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="waiting_di" bpmnElement="wait"><di:waypoint x="136" y="118"/><di:waypoint x="${scoped ? 240 : 185}" y="118"/></bpmndi:BPMNEdge>
      <bpmndi:BPMNEdge id="finishing_di" bpmnElement="finish"><di:waypoint x="276" y="118"/><di:waypoint x="380" y="118"/></bpmndi:BPMNEdge>
      ${scoped ? '<bpmndi:BPMNShape id="verified_di" bpmnElement="verified" isExpanded="true"><dc:Bounds x="100" y="185" width="320" height="120"/></bpmndi:BPMNShape>' : `
        <bpmndi:BPMNShape id="choice_di" bpmnElement="choice"><dc:Bounds x="185" y="93" width="50" height="50"/></bpmndi:BPMNShape>
        <bpmndi:BPMNEdge id="timeout_di" bpmnElement="timeout"><di:waypoint x="235" y="118"/><di:waypoint x="240" y="118"/></bpmndi:BPMNEdge>
        <bpmndi:BPMNEdge id="waitForBoth_di" bpmnElement="waitForBoth"><di:waypoint x="210" y="143"/><di:waypoint x="210" y="207"/>
          <di:waypoint x="163" y="207"/><di:waypoint x="163" y="225"/></bpmndi:BPMNEdge>`}
      <bpmndi:BPMNShape id="both_di" bpmnElement="both"><dc:Bounds x="145" y="225" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="handled_di" bpmnElement="handled"><dc:Bounds x="335" y="225" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="accept_di" bpmnElement="accept"><di:waypoint x="181" y="243"/><di:waypoint x="335" y="243"/></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane></bpmndi:BPMNDiagram>
  </definitions>`
  const base = '/api/processes/internal/definitions'
  const created = await request.post(base, { headers, data: { agent_id: fixture.agent_id, title: 'Synthetic review', xml } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const launched = await request.post(`${base}/${code}/runs`, { headers, data: { agent_id: fixture.agent_id } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: runId } = await launched.json()
  const runPath = `/api/processes/internal/runs/${runId}`
  const inspect = async () => (await request.get(runPath, { headers })).json()
  await expect.poll(async () => (await inspect()).nodes.find(node => node.node_key === waitNode)?.status).toBe('waiting')
  const send = (id, event_id) => request.post(`${runPath}/events`, { headers, data: { event_id, message_ref: { namespace, id } } })
  const first = await send('Approval', 'b2927a87-46a7-466a-876e-1f0b00000001')
  expect(first.ok(), await first.text()).toBeTruthy()
  const receipt = await first.json()
  if (scoped) expect(receipt).toMatchObject({ pending_scope_start: true })
  const repeated = await send('Approval', 'b2927a87-46a7-466a-876e-1f0b00000001')
  expect(repeated.ok(), await repeated.text()).toBeTruthy()
  expect(await repeated.json()).toEqual(receipt)
  const waiting = (await inspect()).nodes
  expect(waiting.find(node => node.node_key === waitNode).status).toBe('waiting')
  expect(waiting.some(node => node.node_key === 'both')).toBe(false)
  const last = await send('Confirmation', 'b2927a87-46a7-466a-876e-1f0b00000002')
  expect(last.ok(), await last.text()).toBeTruthy()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  const completed = (await inspect()).nodes
  expect(completed.find(node => node.node_key === 'mainWait')?.status).toBe(scoped ? 'cancelled' : undefined)
  const [start] = completed.filter(node => node.node_key === 'both')
  expect(completed.filter(node => node.node_key === 'handled')).toHaveLength(1)
  expect(start.output.triggers.map(receipt => receipt.event.message_ref.id)).toEqual(['Approval', 'Confirmation'])
})

test('a Parallel Multiple boundary interrupts the attached activity after both Messages', async ({ page, request }, testInfo) => {
  test.setTimeout(60_000)
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const namespace = 'urn:synthetic:combined-boundary'
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:t="${namespace}"
    xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC"
    xmlns:di="http://www.omg.org/spec/DD/20100524/DI" targetNamespace="${namespace}">
    <message id="Approval"/><message id="Confirmation"/>
    <process id="Review" isExecutable="true">
      <startEvent id="open"/>
      <subProcess id="review">
        <startEvent id="started"/>
        <intermediateCatchEvent id="work"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition></intermediateCatchEvent>
        <endEvent id="finished"/>
        <sequenceFlow id="begin" sourceRef="started" targetRef="work"/>
        <sequenceFlow id="finish" sourceRef="work" targetRef="finished"/>
      </subProcess>
      <boundaryEvent id="both" attachedToRef="review" parallelMultiple="true" cancelActivity="false">
        <messageEventDefinition messageRef="t:Approval"/><messageEventDefinition messageRef="t:Confirmation"/>
      </boundaryEvent>
      <endEvent id="normal"/><endEvent id="handled"/>
      <sequenceFlow id="enter" sourceRef="open" targetRef="review"/>
      <sequenceFlow id="regular" sourceRef="review" targetRef="normal"/>
      <sequenceFlow id="accept" sourceRef="both" targetRef="handled"/>
    </process>
    <bpmndi:BPMNDiagram id="reviewDiagram"><bpmndi:BPMNPlane id="reviewPlane" bpmnElement="Review">
      <bpmndi:BPMNShape id="open_di" bpmnElement="open"><dc:Bounds x="100" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="review_di" bpmnElement="review" isExpanded="false"><dc:Bounds x="210" y="80" width="110" height="80"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="both_di" bpmnElement="both"><dc:Bounds x="248" y="142" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="normal_di" bpmnElement="normal"><dc:Bounds x="430" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="handled_di" bpmnElement="handled"><dc:Bounds x="430" y="222" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="enter_di" bpmnElement="enter"><di:waypoint x="136" y="118"/><di:waypoint x="210" y="118"/></bpmndi:BPMNEdge>
      <bpmndi:BPMNEdge id="regular_di" bpmnElement="regular"><di:waypoint x="320" y="118"/><di:waypoint x="430" y="118"/></bpmndi:BPMNEdge>
      <bpmndi:BPMNEdge id="accept_di" bpmnElement="accept"><di:waypoint x="266" y="178"/><di:waypoint x="266" y="240"/><di:waypoint x="430" y="240"/></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane></bpmndi:BPMNDiagram>
  </definitions>`
  const base = '/api/processes/internal/definitions'
  const created = await request.post(base, { headers, data: { agent_id: fixture.agent_id, title: 'Synthetic boundary review', xml } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  await page.goto(`/process/internal/${code}`)
  const boundary = page.getByRole('button', { name: /^(Parallel Multiple boundary event|Événement de bordure multiple parallèle) · both$/ })
  await expect(boundary).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('multiple-boundary-light.png'), animations: 'disabled' })
  await boundary.click()
  const interrupt = page.getByRole('switch', { name: /^(Interrupt the attached activity|Interrompre l’activité associée)$/ })
  await expect(interrupt).toHaveAttribute('aria-checked', 'false')
  await interrupt.click()
  const saved = page.waitForResponse(response => response.url().endsWith(`${base}/${code}`) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const update = await saved
  expect(update.ok(), await update.text()).toBeTruthy()
  const persisted = await update.json()
  expect(persisted.graph.nodes.find(node => node.id === 'both')).toMatchObject({
    kind: 'multiple_boundary', parallel_multiple: true,
  })
  expect(persisted.xml).toContain('cancelActivity="true"')
  await page.setViewportSize({ width: 760, height: 900 })
  await page.evaluate(() => localStorage.setItem('theme_mode', 'dark'))
  await page.reload()
  await expect(page.locator('body')).toHaveClass(/body--dark/)
  await expect(boundary).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('multiple-boundary-mobile-dark.png'), animations: 'disabled' })
  const launched = await request.post(`${base}/${code}/runs`, { headers, data: { agent_id: fixture.agent_id } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const runPath = `/api/processes/internal/runs/${(await launched.json()).run_id}`
  const inspect = async () => (await request.get(runPath, { headers })).json()
  await expect.poll(async () => (await inspect()).nodes.find(node => node.node_key === 'work')?.status).toBe('waiting')
  const send = (id, event_id) => request.post(`${runPath}/events`, { headers, data: { event_id, message_ref: { namespace, id } } })
  const first = await send('Approval', 'b2927a87-46a7-466a-876e-1f0b00000011')
  expect(first.ok(), await first.text()).toBeTruthy()
  expect(await first.json()).toMatchObject({ pending_scope_start: true })
  const waiting = (await inspect()).nodes
  expect(waiting.find(node => node.node_key === 'work').status).toBe('waiting')
  expect(waiting.some(node => node.node_key === 'both')).toBe(false)
  const last = await send('Confirmation', 'b2927a87-46a7-466a-876e-1f0b00000012')
  expect(last.ok(), await last.text()).toBeTruthy()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  const completed = (await inspect()).nodes
  expect(completed.find(node => node.node_key === 'work').status).toBe('cancelled')
  expect(completed.filter(node => node.node_key === 'handled')).toHaveLength(1)
  expect(completed.find(node => node.node_key === 'both').output.triggers.map(receipt => receipt.event.message_ref.id))
    .toEqual(['Approval', 'Confirmation'])
})

const multipleEndScenarios = ['two Messages', 'the same Message twice', 'a Message and a Signal', 'two Operations', 'a Message and an Escalation',
  'a Message and an Error', 'a Message, a Signal and Terminate', 'a Message, a Signal and Cancel',
  'a Message, a Signal and Compensation', 'Compensation and an interrupting Escalation with Messages and Signals',
  'Compensation and Terminate with Messages and Signals', 'Cancel and Terminate with Messages and Signals',
  'Error and Terminate with a Message', 'a Message or Signal at the same Start Event',
  'an intermediate Multiple Throw Event', 'an intermediate Multiple Throw Link']
for (const scenario of multipleEndScenarios) test(scenario.startsWith('an intermediate')
  ? `${scenario} delivers every result and continues`
  : `a BPMN Multiple End Event delivers each result once using ${scenario}`, async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const terminateWithCompensation = scenario === 'Compensation and Terminate with Messages and Signals'
  const terminateWithCancel = scenario === 'Cancel and Terminate with Messages and Signals'
  const terminateWithError = scenario === 'Error and Terminate with a Message'
  const terminated = scenario === 'a Message, a Signal and Terminate' || terminateWithCompensation || terminateWithCancel || terminateWithError
  const cancelled = scenario === 'a Message, a Signal and Cancel' || terminateWithCancel
  const interruptsAfterCompensation = scenario === 'Compensation and an interrupting Escalation with Messages and Signals'
  const compensated = scenario === 'a Message, a Signal and Compensation' || interruptsAfterCompensation || terminateWithCompensation
  const withCompensation = cancelled || compensated
  if (withCompensation) test.setTimeout(90_000)
  const multipleStart = scenario === 'a Message or Signal at the same Start Event'
  const viaLink = scenario === 'an intermediate Multiple Throw Link'
  const intermediateThrow = scenario === 'an intermediate Multiple Throw Event' || viaLink
  const mixed = scenario === 'a Message and a Signal' || intermediateThrow || multipleStart || (terminated && !terminateWithError) || withCompensation
  const operations = scenario === 'two Operations'
  const escalated = scenario === 'a Message and an Escalation'
  const failed = scenario === 'a Message and an Error' || terminateWithError
  const localHandler = escalated || failed
  const repeated = scenario === 'the same Message twice'
  const auditMessage = operations || repeated ? 'DeliveryNotice' : 'AuditNotice'
  const messageDefinition = (message, operation) => `<messageEventDefinition messageRef="m:${message}">${operations ? `<operationRef>m:${operation}</operationRef>` : ''}</messageEventDefinition>`
  const deliveryEvent = messageDefinition('DeliveryNotice', 'BookDelivery')
  const auditEvent = mixed ? '<signalEventDefinition signalRef="m:AuditNotice"/>'
    : escalated ? '<escalationEventDefinition escalationRef="m:AuditEscalation"/>'
      : failed ? '<errorEventDefinition errorRef="m:AuditError"/>' : messageDefinition(auditMessage, 'BookAudit')
  const throwTag = intermediateThrow ? 'intermediateThrowEvent' : 'endEvent'
  const end = `<${throwTag} id="send" name="Notify delivery and audit">
    ${deliveryEvent}${auditEvent}${terminated ? '<terminateEventDefinition/>' : ''}${cancelled ? '<cancelEventDefinition/>' : ''}
    ${compensated ? '<compensateEventDefinition activityRef="m:reserve"/>' : ''}
    ${interruptsAfterCompensation ? '<escalationEventDefinition escalationRef="m:BookingEscalation"/>' : ''}
    ${viaLink ? '<linkEventDefinition name="continueAfterNotice"/>' : ''}
  </${throwTag}>
  ${viaLink ? '<intermediateCatchEvent id="continueLink"><linkEventDefinition name="continueAfterNotice"/></intermediateCatchEvent>' : ''}
  ${intermediateThrow ? `<endEvent id="afterSend" name="Continue after notifying"/>
    <sequenceFlow id="continue" sourceRef="${viaLink ? 'continueLink' : 'send'}" targetRef="afterSend"/>` : ''}`
  const bookingTag = cancelled ? 'transaction' : 'subProcess'
  const waitingBranch = source => `<intermediateCatchEvent id="held"><timerEventDefinition><timeDuration>PT1H</timeDuration></timerEventDefinition>
    </intermediateCatchEvent><endEvent id="waited"/><sequenceFlow id="wait" sourceRef="${source}" targetRef="held"/>
    <sequenceFlow id="resume" sourceRef="held" targetRef="waited"/>`
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" xmlns:m="urn:synthetic:multiple-end"
    xmlns:bpmndi="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:dc="http://www.omg.org/spec/DD/20100524/DC"
    xmlns:di="http://www.omg.org/spec/DD/20100524/DI" targetNamespace="urn:synthetic:multiple-end">
    <message id="DeliveryNotice"/>
    ${interruptsAfterCompensation ? '<escalation id="BookingEscalation" escalationCode="BOOKING_ESCALATED"/>' : ''}
    ${mixed ? '<signal id="AuditNotice"/>' : operations ? `<interface id="NoticeOperations" name="Notice operations">
      <operation id="BookDelivery" name="Book delivery"><inMessageRef>m:DeliveryNotice</inMessageRef></operation>
      <operation id="BookAudit" name="Book audit"><inMessageRef>m:DeliveryNotice</inMessageRef></operation>
    </interface>` : escalated ? '<escalation id="AuditEscalation" escalationCode="AUDIT"/>'
      : failed ? '<error id="AuditError" errorCode="AUDIT"/>' : repeated ? '' : '<message id="AuditNotice"/>'}
    <process id="Sender" isExecutable="true">
      <startEvent id="open"/>
      ${withCompensation ? `<${bookingTag} id="booking"><startEvent id="beginBooking"/>
        <subProcess id="reserve"><startEvent id="startReserve"/><endEvent id="reserved"/>
          <sequenceFlow id="holdReservation" sourceRef="startReserve" targetRef="reserved"/>
        </subProcess>
        <boundaryEvent id="undoReserve" attachedToRef="reserve"><compensateEventDefinition/></boundaryEvent>
        <subProcess id="release" isForCompensation="true"><startEvent id="startRelease"/><endEvent id="released"/>
          <sequenceFlow id="dropReservation" sourceRef="startRelease" targetRef="released"/>
        </subProcess>
        ${end}
        <sequenceFlow id="makeReservation" sourceRef="beginBooking" targetRef="reserve"/>
        <sequenceFlow id="cancelReservation" sourceRef="reserve" targetRef="send"/>
        ${terminateWithCompensation || terminateWithCancel ? waitingBranch('reserve') : ''}
        <association id="undoReservation" sourceRef="undoReserve" targetRef="release" associationDirection="One"/>
      </${bookingTag}>
      ${cancelled ? `<boundaryEvent id="cancelBooking" attachedToRef="booking"><cancelEventDefinition/></boundaryEvent>
        <endEvent id="afterCancel"/><sequenceFlow id="whenCancelled" sourceRef="cancelBooking" targetRef="afterCancel"/>` : ''}
      <endEvent id="afterCommit"/>
      <sequenceFlow id="whenCommitted" sourceRef="booking" targetRef="afterCommit"/>` : end}
      ${terminated && !withCompensation ? waitingBranch('open') : ''}
      ${localHandler ? `<subProcess id="auditHandler" triggeredByEvent="true">
        <startEvent id="localAudit" isInterrupting="${failed}">${auditEvent}</startEvent><endEvent id="auditFinished"/>
        <sequenceFlow id="processAudit" sourceRef="localAudit" targetRef="auditFinished"/>
      </subProcess>` : ''}
      ${interruptsAfterCompensation ? `<subProcess id="escalationHandler" triggeredByEvent="true">
        <startEvent id="escalatedBooking" isInterrupting="true"><escalationEventDefinition escalationRef="m:BookingEscalation"/></startEvent>
        <endEvent id="escalationHandled"/><sequenceFlow id="handleEscalation" sourceRef="escalatedBooking" targetRef="escalationHandled"/>
      </subProcess>` : ''}
      <sequenceFlow id="notify" sourceRef="open" targetRef="${withCompensation ? 'booking' : 'send'}"/>
    </process>
    <process id="Receiver" isExecutable="true">
      <startEvent id="delivery">${deliveryEvent}${multipleStart ? auditEvent : ''}
      </startEvent>
      ${localHandler || repeated || multipleStart ? '' : `<startEvent id="audit">${auditEvent}</startEvent>`}
      <endEvent id="recorded"/>
      <sequenceFlow id="fromDelivery" sourceRef="delivery" targetRef="recorded"/>
      ${localHandler || repeated || multipleStart ? '' : '<sequenceFlow id="fromAudit" sourceRef="audit" targetRef="recorded"/>'}
    </process>
    <collaboration id="Notification">
      <participant id="Shipping" processRef="m:Sender"/>
      <participant id="Warehouse" processRef="m:Receiver"/>
      <messageFlow id="toDelivery" sourceRef="m:send" targetRef="m:delivery" messageRef="m:DeliveryNotice"/>
      ${mixed || localHandler || repeated ? '' : `<messageFlow id="toAudit" sourceRef="m:send" targetRef="m:audit" messageRef="m:${auditMessage}"/>`}
    </collaboration>
    <bpmndi:BPMNDiagram><bpmndi:BPMNPlane id="processDiagram" bpmnElement="Sender">
      <bpmndi:BPMNShape id="open_di" bpmnElement="open"><dc:Bounds x="120" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      ${withCompensation ? '<bpmndi:BPMNShape id="booking_di" bpmnElement="booking" isExpanded="true"><dc:Bounds x="200" y="65" width="230" height="110"/></bpmndi:BPMNShape>' : ''}
      <bpmndi:BPMNShape id="send_di" bpmnElement="send"><dc:Bounds x="280" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      ${viaLink ? '<bpmndi:BPMNShape id="link_di" bpmnElement="continueLink"><dc:Bounds x="280" y="200" width="36" height="36"/></bpmndi:BPMNShape>' : ''}
      ${intermediateThrow ? `<bpmndi:BPMNShape id="afterSend_di" bpmnElement="afterSend"><dc:Bounds x="440" y="100" width="36" height="36"/></bpmndi:BPMNShape>
        <bpmndi:BPMNEdge id="continue_di" bpmnElement="continue"><di:waypoint x="316" y="${viaLink ? 218 : 118}"/><di:waypoint x="440" y="118"/></bpmndi:BPMNEdge>` : ''}
      <bpmndi:BPMNEdge id="notify_di" bpmnElement="notify"><di:waypoint x="156" y="118"/><di:waypoint x="${withCompensation ? 200 : 280}" y="118"/></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane></bpmndi:BPMNDiagram>
    ${multipleStart ? `<bpmndi:BPMNDiagram><bpmndi:BPMNPlane id="receiverDiagram" bpmnElement="Receiver">
      <bpmndi:BPMNShape id="delivery_di" bpmnElement="delivery"><dc:Bounds x="120" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNShape id="recorded_di" bpmnElement="recorded"><dc:Bounds x="280" y="100" width="36" height="36"/></bpmndi:BPMNShape>
      <bpmndi:BPMNEdge id="receive_di" bpmnElement="fromDelivery"><di:waypoint x="156" y="118"/><di:waypoint x="280" y="118"/></bpmndi:BPMNEdge>
    </bpmndi:BPMNPlane></bpmndi:BPMNDiagram>` : ''}
  </definitions>`
  const base = '/api/processes/internal/definitions'
  const codes = {}
  for (const process_ref of ['Sender', 'Receiver']) {
    const created = await request.post(base, { headers, data: { agent_id: fixture.agent_id, title: process_ref, owner: 'user', xml, process_ref } })
    expect(created.ok(), await created.text()).toBeTruthy()
    codes[process_ref] = (await created.json()).code
  }
  if (intermediateThrow) {
    await page.goto(`/process/internal/${codes.Sender}`)
    const notification = page.getByRole('button', { name: 'Notify delivery and audit · send' })
    await expect(notification).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('multiple-throw-light.png'), animations: 'disabled' })
    await page.setViewportSize({ width: 760, height: 900 })
    await page.evaluate(() => localStorage.setItem('theme_mode', 'dark'))
    await page.reload()
    await expect(page.locator('body')).toHaveClass(/body--dark/)
    await expect(notification).toBeVisible()
    await page.screenshot({ path: testInfo.outputPath('multiple-throw-mobile-dark.png'), animations: 'disabled' })
  }
  await page.goto(`/process/internal/${codes.Sender}`)
  if (withCompensation) {
    await page.getByRole('button', { name: / · booking$/ }).click()
    await page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
      .getByRole('button', { name: /^(Edit subprocess|Éditer le sous-processus|Edit loop body|Éditer le corps de la boucle)$/ }).click()
  }
  await expect(page.getByRole('button', { name: / · send$/ })).toBeVisible()
  if (multipleStart) {
    await page.goto(`/process/internal/${codes.Receiver}`)
    await expect(page.getByRole('button', { name: / · delivery$/ })).toBeVisible()
  }
  const list = async () => {
    const response = await request.get(`/api/processes/internal/runs?code=${codes.Receiver}`, { headers })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).items
  }
  const sender = await request.post(`${base}/${codes.Sender}/runs`, { headers, data: { agent_id: fixture.agent_id } })
  expect(sender.ok(), await sender.text()).toBeTruthy()
  const sent = (await sender.json()).run_id
  const inspect = async id => (await request.get(`/api/processes/internal/runs/${id}`, { headers })).json()
  await expect.poll(async () => (await inspect(sent)).status, { timeout: withCompensation ? 55_000 : 20_000 }).toBe('success')
  if (intermediateThrow) {
    const nodes = (await inspect(sent)).nodes
    const path = ['send', ...(viaLink ? ['continueLink'] : []), 'afterSend']
    expect(nodes.filter(node => path.includes(node.node_key)).map(node => [node.node_key, node.status]))
      .toEqual(path.map(key => [key, 'success']))
  }
  await expect.poll(async () => (await list()).map(run => run.status), { timeout: 20_000 })
    .toEqual(Array.from({ length: localHandler ? 1 : 2 }, () => 'success'))
  const runs = await Promise.all((await list()).map(run => inspect(run.id)))
  const entries = runs.map(run => run.nodes.map(node => node.node_key))
  const delivery = ['delivery', 'recorded']
  if (multipleStart) {
    expect(entries).toEqual(runs.map(() => delivery))
    const outputs = runs.map(run => run.nodes.find(node => node.node_key === 'delivery').output)
    expect(outputs.flatMap(output => Object.keys(output)).sort()).toEqual(['message', 'signal'])
  } else expect(entries.sort()).toEqual(localHandler ? [delivery] : [repeated ? delivery : ['audit', 'recorded'], delivery])
  if (localHandler) {
    const local = (await inspect(sent)).nodes.filter(node => ['localAudit', 'auditFinished'].includes(node.node_key))
    expect(local.map(node => [node.node_key, node.status])).toEqual([['localAudit', 'success'], ['auditFinished', 'success']])
  }
  if (terminated) {
    const nodes = (await inspect(sent)).nodes
    expect(nodes.find(node => node.node_key === 'held')?.status).toBe('cancelled')
    expect(nodes.some(node => node.node_key === 'waited')).toBe(false)
  }
  if (withCompensation) {
    const nodes = (await inspect(sent)).nodes
    const continuation = cancelled ? 'afterCancel' : interruptsAfterCompensation ? 'escalationHandled' : 'afterCommit'
    expect(nodes.find(node => node.node_key === 'booking')?.status).toBe(cancelled || interruptsAfterCompensation ? 'cancelled' : 'success')
    expect(nodes.filter(node => ['released', continuation].includes(node.node_key)).map(node => [node.node_key, node.status]))
      .toEqual([['released', 'success'], [continuation, 'success']])
    expect(nodes.filter(node => ['afterCancel', 'afterCommit', 'escalationHandled'].includes(node.node_key)).map(node => node.node_key))
      .toEqual([continuation])
  }
})

test('the native editor persists a complex gateway condition and default BPMN flow', async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
      targetNamespace="urn:synthetic:complex">
    <process id="Quorum" isExecutable="true">
      <startEvent id="start"/><parallelGateway id="split"/>
      <intermediateThrowEvent id="confirm"/><complexGateway id="quorum" name="Quorum">
        <activationCondition id="checkQuorum">$one + $two >= 1</activationCondition>
      </complexGateway>
      <endEvent id="opened" name="Quorum reached"/><endEvent id="rearmed" name="Reset complete"/>
      <sequenceFlow id="enter" sourceRef="start" targetRef="split"/>
      <sequenceFlow id="one" sourceRef="split" targetRef="quorum"/>
      <sequenceFlow id="repeat" sourceRef="split" targetRef="confirm"/>
      <sequenceFlow id="two" sourceRef="confirm" targetRef="quorum"/>
      <sequenceFlow id="onStart" sourceRef="quorum" targetRef="opened"><conditionExpression>$waitingForStart</conditionExpression></sequenceFlow>
      <sequenceFlow id="onReset" sourceRef="quorum" targetRef="rearmed"><conditionExpression>not($waitingForStart)</conditionExpression></sequenceFlow>
    </process>
  </definitions>`
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic quorum', owner: 'user', xml,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const gateway = page.getByRole('button', { name: 'Quorum · quorum', exact: true })
  const condition = page.getByRole('textbox', { name: /^(Activation condition|Condition d’activation) \(XPath\)$/ })
  await gateway.click()
  await expect(condition).toHaveValue('$one + $two >= 1')
  await condition.fill('$one + $two >= 2')
  await selectOption(page, page.getByRole('combobox', { name: /^(Default flow|Flux par défaut)$/ }), 'Reset complete')
  const saved = page.waitForResponse(response => response.request().method() === 'PUT' && response.url().endsWith(path))
  await saveDiagram(page)
  const response = await saved
  expect(response.ok(), await response.text()).toBeTruthy()
  const revision = await response.json()
  const projected = revision.graph.nodes.find(node => node.id === 'quorum')
  expect(projected.complex_gateway).toEqual({ default_flow: 'onReset', activation: {
    expression: '$one + $two >= 2', expression_ref: 'checkQuorum',
  } })
  await testInfo.attach('complex-gateway-bpmn', { body: revision.xml, contentType: 'application/xml' })
  await page.reload()
  await gateway.click()
  await expect(condition).toHaveValue('$one + $two >= 2')
  await page.screenshot({ path: testInfo.outputPath('complex-gateway-light.png'), animations: 'disabled' })
  await page.evaluate(() => localStorage.setItem('theme_mode', 'dark'))
  await page.reload()
  await expect(page.locator('body')).toHaveClass(/body--dark/)
  await gateway.click()
  await expect(condition).toHaveValue('$one + $two >= 2')
  await page.screenshot({ path: testInfo.outputPath('complex-gateway-dark.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop => backdrop.click({ position: { x: 380, y: 150 } }))
  await page.reload()
  await expect(gateway).toBeVisible()
  await gateway.scrollIntoViewIfNeeded()
  await page.screenshot({ path: testInfo.outputPath('complex-gateway-mobile.png'), animations: 'disabled' })
})

test('a standard BPMN sequence flow cycle runs repeatedly and stops when terminated', async ({ page, request }, testInfo) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const xml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL" targetNamespace="urn:synthetic:cycle">
    <process id="repeat" isExecutable="true">
      <startEvent id="start"/>
      <parallelGateway id="split" gatewayDirection="Diverging"/>
      <intermediateCatchEvent id="repeat_wait" name="Repeat wait">
        <timerEventDefinition><timeDuration>PT1S</timeDuration></timerEventDefinition>
      </intermediateCatchEvent>
      <intermediateCatchEvent id="deadline">
        <timerEventDefinition><timeDuration>PT8S</timeDuration></timerEventDefinition>
      </intermediateCatchEvent>
      <endEvent id="stop"><terminateEventDefinition/></endEvent>
      <sequenceFlow id="enter" sourceRef="start" targetRef="split"/>
      <sequenceFlow id="enter_loop" sourceRef="split" targetRef="repeat_wait"/>
      <sequenceFlow id="again" sourceRef="repeat_wait" targetRef="repeat_wait"/>
      <sequenceFlow id="begin_deadline" sourceRef="split" targetRef="deadline"/>
      <sequenceFlow id="finish" sourceRef="deadline" targetRef="stop"/>
    </process>
  </definitions>`
  const imported = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic sequence flow cycle', owner: 'user', xml,
  } })
  expect(imported.ok(), await imported.text()).toBeTruthy()
  const { code } = await imported.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const activity = page.getByRole('button', { name: 'Repeat wait · repeat_wait', exact: true })
  await expect(activity).toBeVisible()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const response = await saving
  expect(response.ok(), await response.text()).toBeTruthy()
  const { xml: saved } = await response.json()
  expect(saved).toMatch(/<bpmn:sequenceFlow id="again" sourceRef="repeat_wait" targetRef="repeat_wait"\s*\/>/)
  await page.reload()
  await expect(activity).toBeVisible()
  await page.getByRole('button', { name: /^(Fit the diagram|Afficher tout le diagramme)$/ }).click()
  await page.getByRole('region', { name: /^(Process diagram|Diagramme du processus)$/ }).screenshot({ path: testInfo.outputPath('sequence-cycle.png') })

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 40_000 }).toBe('success')
  const run = await inspect()
  expect(run.nodes.filter(node => node.node_key === 'repeat_wait' && node.status === 'success').length).toBeGreaterThan(1)
  expect(run.node_statuses.stop).toBe('success')
})

test('an existing BPMN standard loop evaluates its edited XPath and respects its cap', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const integer = value => ({ type: 'int', value })
  const graph = { schema_version: 'galaris.bpmn/v2', variables: [
    { name: 'total', type: 'int', nullable: false, default: integer(0) },
  ], nodes: [{ id: 'start', kind: 'start' }, { id: 'count', kind: 'code', title: 'Count a cycle',
    inputs: ['total'], outputs: ['total'], config: { dataset_code: true, code: 'return {"total": total + 1}' },
    standard_loop: { condition: 'false()' },
  }, { id: 'end', kind: 'end', outputs: ['total'] }], flows: [
    { id: 'enter', source: 'start', target: 'count' }, { id: 'finish', source: 'count', target: 'end' },
  ] }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic conditional repetition', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const activity = page.getByRole('button', { name: /Count a cycle · count$/ })
  const condition = page.getByRole('textbox', { name: /^(XPath condition|Condition XPath)$/ })
  const before = page.getByRole('switch', { name: /^(Test before the first iteration|Tester avant la première itération)$/ })
  const maximum = page.getByRole('spinbutton', { name: /^(Maximum iterations|Nombre maximal d’itérations)$/ })
  await activity.click()
  await condition.fill('$total < 10')
  await before.click()
  await maximum.fill('2')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const persisted = await saved.json()
  expect(persisted.xml).toContain('<bpmn:standardLoopCharacteristics testBefore="true" loopMaximum="2">')
  await page.reload()
  await activity.click()
  await expect(condition).toHaveValue('$total < 10')
  await expect(before).toBeChecked()
  await expect(maximum).toHaveValue('2')

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  expect((await inspect()).output).toEqual({ total: integer(2) })
})

test('a multi-instance subprocess publishes its scoped outputs as an array', async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const integer = value => ({ type: 'int', value })
  const graph = { schema_version: 'galaris.bpmn/v2', variables: [
    { name: 'items', type: 'array', nullable: false, default: { type: 'array', value: [2, 4].map(integer) } },
    { name: 'current', type: 'int', nullable: false }, { name: 'row', type: 'int', nullable: false },
    { name: 'results', type: 'array', nullable: false },
  ], nodes: [
    { id: 'start', kind: 'start', inputs: ['items'] },
    { id: 'repeat', title: 'Evaluate rows', kind: 'for', multi_instance: {
      is_sequential: false, array_variable: 'items', item_variable: 'current',
    }, body: { schema_version: 'galaris.bpmn/v2', nodes: [
      { id: 'body_start', kind: 'start' },
      { id: 'calculate', kind: 'code', inputs: ['current'], outputs: ['row'],
        config: { dataset_code: true, code: 'return {"row": current * 3}' } },
      { id: 'body_end', kind: 'end' },
    ], flows: [{ id: 'calculate_flow', source: 'body_start', target: 'calculate' },
      { id: 'body_done', source: 'calculate', target: 'body_end' }] } },
    { id: 'end', kind: 'end', outputs: ['results', 'row'] },
  ], flows: [{ id: 'enter', source: 'start', target: 'repeat' }, { id: 'finish', source: 'repeat', target: 'end' }] }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic scoped result array', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = `/api/processes/internal/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  const subprocess = page.getByRole('button', { name: /Evaluate rows · repeat$/ })
  const resultArray = page.getByRole('combobox', { name: /^(Result array|Tableau de résultats)$/ })
  const outputItem = page.getByRole('combobox', { name: /^(Output per instance|Sortie par instance)$/ })
  await subprocess.click()
  await selectOption(page, resultArray, 'results')
  await selectOption(page, outputItem, 'row')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const persisted = await saved.json()
  expect(persisted.xml).toContain('<bpmn:loopDataOutputRef>')
  await page.reload()
  await subprocess.click()
  await expect(resultArray).toHaveValue('results')
  await expect(outputItem).toHaveValue('row')

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  expect((await inspect()).output).toEqual({ results: { type: 'array', value: [6, 12].map(integer) } })
})

test('a multi-instance work updates the total and publishes the per-instance result array', async ({ page, request }) => {
  const fixture = await seedAccount()
  const session = await processSession(page, fixture)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const integer = value => ({ type: 'int', value })
  const graph = { schema_version: 'galaris.bpmn/v2', variables: [
    { name: 'batches', type: 'array', nullable: false, default: { type: 'array', value: [2, 4, 2].map(integer) } },
    { name: 'current', type: 'int', nullable: false, default: integer(99) },
    { name: 'total', type: 'int', nullable: false, default: integer(0) },
    { name: 'row', type: 'int', nullable: false }, { name: 'results', type: 'array', nullable: false },
  ], nodes: [
    { id: 'start', kind: 'start', inputs: ['batches'] },
    { id: 'batch', kind: 'code', title: 'Count a batch', inputs: ['current', 'total'], outputs: ['total', 'row'],
      config: { dataset_code: true, code: 'return {"total": total + current, "row": current * 2}' },
      multi_instance: { cardinality: 1 } },
    { id: 'end', kind: 'end', outputs: ['total', 'current', 'results'] },
  ], flows: [
    { id: 'entry', source: 'start', target: 'batch' }, { id: 'finish', source: 'batch', target: 'end' },
  ] }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic multi-instance activity', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const path = `/api/processes/internal/definitions/${definition.code}`
  await page.goto(`/process/internal/${definition.code}`)
  const work = page.getByRole('button', { name: 'Count a batch · batch', exact: true })
  await work.click()
  const source = page.getByRole('combobox', { name: /^(Instance source|Source des instances)$/ })
  await selectOption(page, source, /^(One per array item|Une instance par élément du tableau)$/)
  await selectOption(page, page.getByRole('combobox', { name: /^(List to process|Liste à parcourir)$/ }), 'batches')
  await selectOption(page, page.getByRole('combobox', { name: /^(Current item variable|Variable de l’élément courant)$/ }), 'current')
  await selectOption(page, page.getByRole('combobox', { name: /^(Result array|Tableau de résultats)$/ }), 'results')
  await selectOption(page, page.getByRole('combobox', { name: /^(Output per instance|Sortie par instance)$/ }), 'row')
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const persisted = await saved.json()
  expect(persisted.graph.nodes.find(node => node.id === 'batch')).toMatchObject({
    kind: 'code', body: null, inputs: ['current', 'total'], outputs: ['total', 'row'],
    multi_instance: { array_variable: 'batches', item_variable: 'current',
      output: { array_variable: 'results', item_variable: 'row' } },
  })
  expect(persisted.xml).toContain('<bpmn:dataInputAssociation>')
  expect(persisted.xml).toContain('<bpmn:dataOutputAssociation>')
  await page.reload()
  await work.click()
  await expect(source).toHaveValue(/^(One per array item|Une instance par élément du tableau)$/)
  await page.screenshot({ path: test.info().outputPath('multi-instance-work-editor.png'), animations: 'disabled' })

  const launched = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toBe('success')
  const run = await inspect()
  expect(run.output).toEqual({ total: integer(8), current: integer(99), results: { type: 'array', value: [4, 8, 4].map(integer) } })
  expect(run.nodes.map(node => node.node_key)).toEqual(['start', 'batch', 'batch', 'batch', 'batch', 'end'])
})

test('a new FOREACH is saved, reopened and continues when its array is empty', { tag: '@process-journey' }, async ({ page, request }) => {
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const graph = { schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn', variables: [
    { name: 'batches', type: 'array', nullable: false, default: { type: 'array', value: [] } },
    { name: 'current', type: 'int', nullable: false },
  ], nodes: [
    { id: 'start', kind: 'start', inputs: ['batches'] },
    { id: 'repeat', kind: 'foreach', config: { array_variable: 'batches', item_variable: 'current' } },
    { id: 'batch', kind: 'work', inputs: ['current'], config: { prompt: 'Review the synthetic batch.' } },
    { id: 'end', kind: 'end' },
  ], flows: [
    { id: 'entry', source: 'start', target: 'repeat' }, { id: 'each', source: 'repeat', target: 'batch', foreach_branch: 'each' },
    { id: 'exit', source: 'repeat', target: 'end', foreach_branch: 'done' },
  ] }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic FOREACH', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  expect(definition.graph.flows.filter(flow => flow.source === 'repeat').map(flow => flow.foreach_branch)).toEqual(['each', 'done'])
  expect(definition.xml).toContain('foreachBranch')
  await page.goto(`/process/internal/${definition.code}`)
  const loop = page.getByRole('button', { name: /^(For each item|Pour chaque élément) · repeat$/ })
  await loop.click()
  await expect(page.getByRole('combobox', { name: /^(List to process|Liste à parcourir)$/ }).locator('..')).toContainText('batches')
  await expect(page.getByRole('combobox', { name: /^(Current item variable|Variable de l’élément courant)$/ }).locator('..')).toContainText('current')
  const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, { headers, data: {
    agent_id: fixture.agent_id, input: {},
  } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status).toBe('success')
  expect((await inspect()).nodes.map(node => node.node_key)).toEqual(['start', 'repeat', 'end'])
})

for (const mode of ['code', 'human']) {
test(`a real ${mode} IF follows its boolean branch after Dataset code execution`, { tag: '@process-journey' }, async ({ page, request }) => {
  const fixture = await seedAccount()
  const session = await processSession(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const user = await (await request.get('/api/auth/me', { headers })).json()
  const output = ['variable_1']
  const graph = { schema_version: 'galaris.bpmn/v2', variables: [
    { name: 'variable_1', type: 'int', nullable: false, default: { type: 'int', value: 123 } },
    { name: 'variable_2', type: 'string', nullable: false, default: { type: 'string', value: 'mon projet' } },
  ], actors: [{ id: 'executor', name: 'Executor', kind: 'agent', agent_id: fixture.agent_id },
    { id: 'reviewer', name: 'Reviewer', kind: 'human', user_id: user.id }], nodes: [
    { id: 'start', kind: 'start', inputs: ['variable_1', 'variable_2'] },
    { id: 'work', kind: 'code', title: 'Update the counter', inputs: ['variable_1'], outputs: output,
      config: { actor: 'reviewer', dataset_code: true, code: 'return {"variable_1": variable_1}' } },
    { id: 'check', kind: 'if', title: 'Synthetic project decision', inputs: ['variable_2'], config: { mode, actor: 'reviewer',
      prompt: 'Choose whether this invented project should continue.', code: 'return variable_2 != "pas mon projet"' } },
    { id: 'yes', kind: 'end', title: 'Approved', outputs: output }, { id: 'no', kind: 'end', title: 'Declined', outputs: output },
  ], flows: [{ id: 'a', source: 'start', target: 'work' }, { id: 'b', source: 'work', target: 'check' },
    { id: 'c', source: 'check', target: 'yes', condition: 'decision' }, { id: 'd', source: 'check', target: 'no' }] }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic sandbox and decision workflow',
    description: 'Synthetic decision workflow description', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  await page.goto(`/process/internal/${definition.code}`)
  if (mode === 'code') {
    const picker = page.getByRole('combobox', { name: /^(Owner|Propriétaire)$/, exact: true })
    await expect(picker.locator('.ellipsis')).toHaveText(/^(Me|Moi)$/)
    const options = await (await request.get('/api/processes/internal/owner-options', { headers })).json()
    const agentOwner = options.find(option => option.kind === 'agent' && option.id === fixture.agent_id)
    expect(agentOwner).toBeTruthy()
    await picker.click()
    await page.getByRole('textbox', { name: /^(Search owners|Rechercher un propriétaire)$/, exact: true }).fill(agentOwner.label)
    const transferring = page.waitForResponse(response => response.url().endsWith(`/definitions/${definition.code}/owner`) && response.request().method() === 'PATCH')
    await page.getByRole('option', { name: agentOwner.label, exact: true }).click()
    expect((await transferring).ok()).toBeTruthy()
    await page.reload()
    await expect(picker).toContainText(agentOwner.label)
    await picker.click()
    const returning = page.waitForResponse(response => response.url().endsWith(`/definitions/${definition.code}/owner`) && response.request().method() === 'PATCH')
    await page.getByRole('option', { name: /^(Me|Moi)$/, exact: true }).click()
    expect((await returning).ok()).toBeTruthy()
    await page.reload()
    await expect(picker.locator('.ellipsis')).toHaveText(/^(Me|Moi)$/)
    const persisted = await (await request.get(`/api/processes/internal/definitions/${definition.code}`, { headers })).json()
    expect(persisted.owner).toMatchObject({ kind: 'user', id: user.id })
    expect(persisted.graph).toEqual(definition.graph)
  }
  const description = page.getByRole('textbox', { name: 'Description', exact: true })
  await expect(description).toHaveValue('Synthetic decision workflow description')
  await description.fill('Updated synthetic decision workflow description')
  await expect(page.getByRole('button', { name: /^(Yes output of|Sortie Oui de) Synthetic project decision$/ })).toBeVisible()
  await expect(page.getByRole('button', { name: /^(No output of|Sortie Non de) Synthetic project decision$/ })).toBeVisible()
  await page.getByRole('button', { name: 'Update the counter · work', exact: true }).click()
  await page.getByRole('textbox', { name: /^(Python program|Programme Python)$/ }).fill('return {"variable_1": variable_1 + 1}')
  await closeProcessSettings(page, true)
  const saving = page.waitForResponse(response => response.url().endsWith(`/definitions/${definition.code}`) && response.request().method() === 'PUT')
  await saveDiagram(page)
  expect((await saving).ok()).toBeTruthy()
  await page.reload()
  await expect(description).toHaveValue('Updated synthetic decision workflow description')
  await page.screenshot({ path: test.info().outputPath('process-description.png'), fullPage: true, animations: 'disabled' })
  const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  let observer
  let pendingMetrics
  const notifications = []
  if (mode === 'human') {
    const room = await humanRequestRoom(request, fixture, headers, 'Synthetic project decision')
    await page.goto(`/process/internal/run/${identity}`)
    await expect(page.getByText(/^(Waiting for a reply in messaging|En attente d’une réponse dans la messagerie)$/)).toBeVisible()
    await page.getByRole('button', { name: /^(Pause admissions|Suspendre les admissions)$/ }).click()
    await expect(page.getByText(/^(New activities are paused|Les nouvelles activités sont suspendues)/)).toBeVisible()
    await page.getByRole('button', { name: /^(Resume|Reprendre)$/ }).click()
    await expect.poll(async () => (await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()).paused).toBe(false)
    observer = await page.context().newPage()
    await observer.route(`**/api/processes/internal/runs/${identity}/metrics`, route => {
      if (!pendingMetrics) { pendingMetrics = route; return }
      return route.continue()
    })
    observer.on('websocket', socket => socket.on('framereceived', ({ payload }) => {
      if (typeof payload === 'string' && payload.includes('process_run.update') && payload.includes(identity)) notifications.push(payload)
    }))
    await observer.goto(`/process/internal/run/${identity}`)
    await expect(observer.getByRole('button', { name: 'Synthetic project decision · check', exact: true })).toHaveAttribute('aria-current', 'step')
    await page.goto(`/chat?room=${room}`)
    await page.getByRole('region', { name: 'Synthetic project decision', exact: true }).getByRole('button', { name: /^(No|Non)$/ }).click()
  }
  await expect.poll(async () => (await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()).status,
    { timeout: 30_000 }).toBe('success')
  const run = await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  expect(run.output).toEqual({ variable_1: { type: 'int', value: 124 } })
  expect(run.nodes.map(node => node.node_key)).toContain(mode === 'human' ? 'no' : 'yes')
  expect(run.nodes.map(node => node.node_key)).not.toContain(mode === 'human' ? 'yes' : 'no')
  if (observer) {
    await expect(observer.getByRole('button', { name: 'Synthetic project decision · check', exact: true })).not.toHaveAttribute('aria-current', 'step')
    await expect(observer.getByRole('status').filter({ hasText: /^(Succeeded|Terminée)$/ }).first()).toBeVisible()
    expect(notifications.length).toBeGreaterThan(0)
    // Progress remains usable even while accounting has not responded.
    expect(pendingMetrics).toBeTruthy()
    await pendingMetrics.continue()
    await observer.close()
  }
  await page.goto(`/process/internal/run/${identity}`)
  await expect(page.getByRole('status').filter({ hasText: /^(Succeeded|Terminée)$/ }).first()).toBeVisible()
})
}

for (const fileOnly of [false, true]) {
test(fileOnly ? 'a file-only chat reply completes its pending process with the original attachment URI'
  : 'typed human activity validates defaults and preserves false and omitted nullable outputs', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  await page.setViewportSize({ width: 390, height: 844 })
  const fixture = await progressiveChat.seed()
  const session = await processSession(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const user = await (await request.get('/api/auth/me', { headers })).json()
  const outputs = fileOnly ? [{ name: 'report', type: 'File', nullable: false }] : [
    { name: 'accepted', type: 'bool', nullable: false, default: { type: 'bool', value: true } },
    { name: 'note', type: 'string', nullable: true },
  ]
  const response = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic typed review', owner: 'user', graph: {
      schema_version: 'galaris.bpmn/v2', variables: outputs,
      actors: [{ id: 'reviewer', name: 'Reviewer', kind: 'human', user_id: user.id }],
      nodes: [{ id: 'start', kind: 'start' }, { id: 'review', kind: 'human_task', title: 'Synthetic typed review',
        inputs: [], outputs: outputs.map(variable => variable.name), config: { prompt: 'Review this entirely invented case.', actor: 'reviewer' } },
        { id: 'end', kind: 'end', outputs: outputs.map(variable => variable.name) }],
      flows: [{ id: 'a', source: 'start', target: 'review' }, { id: 'b', source: 'review', target: 'end' }],
    },
  } })
  expect(response.ok(), await response.text()).toBeTruthy()
  const definition = await response.json()
  const invalid = structuredClone(definition.graph)
  invalid.variables[0].default = { type: fileOnly ? 'File' : 'bool', value: null }
  const rejected = await request.put(`/api/processes/internal/definitions/${definition.code}`, { headers,
    data: { graph: invalid, expected_revision: definition.revision } })
  expect(rejected.status()).toBe(422)
  const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, { headers,
    data: { agent_id: fixture.agent_id, input: {} } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  const requestRoom = await humanRequestRoom(request, fixture, headers, 'Synthetic typed review')
  await page.goto(`/chat?room=${requestRoom}`)
  await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop =>
    backdrop.click({ position: { x: 380, y: 200 } }))
  await expect(page.locator('.message-timeline')).toContainText('Synthetic typed review', { timeout: 30_000 })
  const composer = page.locator('.composer-fields textarea')
  if (fileOnly) {
    await page.locator('.composer-shell input[type=file]').setInputFiles({ name: 'synthetic-review.txt', mimeType: 'text/plain',
      buffer: Buffer.from('Entirely synthetic process review attachment.') })
    const uri = publishedFiles(page, requestRoom).then(files => files[0].uri)
    progressiveChat.reviewProcess(uri, 'report', report => ({ report }))
  } else {
    const refusal = 'Je refuse ce cas, sans commentaire supplémentaire.'
    progressiveChat.reviewProcess(refusal, 'accepted', () => ({ accepted: false }))
    await composer.fill(refusal)
  }
  await composer.press('Enter')
  await expect(page.locator('.message-timeline')).toContainText('Votre réponse a été enregistrée', { timeout: 30_000 })
  await expect.poll(async () => (await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()).status,
    { timeout: 30_000 }).toBe('success')
  const run = await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  if (fileOnly) {
    const history = await (await request.get(`/api/chat/rooms/${requestRoom}/messages`, { headers })).json()
    const original = history.items.find(message => message.files.some(file => file.name === 'synthetic-review.txt'))
    expect(original.text).toBe('')
    expect(run.output).toEqual({ report: { type: 'File', value: original.files[0].uri } })
  } else {
    // Uninitialized process variables remain absent, distinct from an explicit null.
    expect(run.output).toEqual({ accepted: { type: 'bool', value: false } })
    expect(run.output).not.toHaveProperty('note')
  }
  expect(run.data).toEqual(run.output)
})
}

test('an execution failure stops the run before its next work and displays the error code', { tag: '@process-journey' }, async ({ page, request }) => {
  const fixture = await seedAccount()
  const session = await processSession(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const create = activity => request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Invented failing process', owner: 'user', graph: {
      schema_version: 'galaris.bpmn/v2',
      variables: [{ name: 'kept', type: 'string', nullable: false }],
      nodes: [{ id: 'start', kind: 'start', inputs: ['kept'] },
        { id: 'fails', ...activity },
        { id: 'forbidden', kind: 'task', config: { prompt: 'This work item must never be admitted.' } }, { id: 'end', kind: 'end' }],
      flows: [{ id: 'a', source: 'start', target: 'fails' }, { id: 'b', source: 'fails', target: 'forbidden' }, { id: 'c', source: 'forbidden', target: 'end' }],
    },
  } })
  const unsupported = await create({ kind: 'program', config: { program_uri: 'document://00000000-0000-0000-0000-000000000001' } })
  expect(unsupported.status()).toBe(422)
  const created = await create({ kind: 'code', inputs: ['kept'], outputs: ['kept'],
    config: { dataset_code: true, code: 'return {"kept": 1 / 0}' } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const kept = { type: 'string', value: 'Invented data' }
  const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, { headers,
    data: { agent_id: fixture.agent_id, input: { kept }, files: [] } })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id: identity } = await launched.json()
  await page.goto(`/process/internal/run/${identity}`)
  await expect(page.getByRole('alert').filter({ hasText: 'isolated_code_failed' })).toBeVisible({ timeout: 30_000 })
  await expect(page.getByRole('status').filter({ hasText: /^(Error|En erreur)$/ }).first()).toBeVisible()
  const run = await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  expect(run.error_code).toBe('isolated_code_failed')
  expect(run.nodes.map(node => node.node_key)).toEqual(['start', 'fails'])
  expect(run.data).toEqual({ kept })
})

const processWork = test.extend({
  workAccount: async ({}, use) => {
    const provider = await startProvider()
    try {
      await use({ ...await provider.seed('mission'), activityMessages: provider.activityMessages })
    } finally {
      await provider.close()
    }
  },
})

processWork('a process created from the catalogue runs its first agent task exactly once', { tag: '@process-journey' }, async ({ page, request, workAccount: fixture }, testInfo) => {
  const errors = collectPageErrors(page)
  const session = await processSession(page, fixture)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  await page.goto('/process')
  await page.getByRole('link', { name: /^(Create an internal process|Créer un processus interne)$/ }).click()
  await page.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Synthetic catalogue review')
  await page.getByRole('button', { name: /^(Output of Start|Sortie de Début)$/ }).click()
  await page.getByRole('button', { name: /^(Task|Tâche)$/ }).click()
  const panel = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ })
  await panel.getByRole('textbox', { name: /^(Title|Titre)$/ }).fill('Prepare a note')
  await panel.getByLabel(/^(Task instructions|Instructions du travail)$/).fill('Prepare a short synthetic note.')
  const creation = page.waitForResponse(response => response.request().method() === 'POST'
    && new URL(response.url()).pathname === '/api/processes/internal/definitions')
  await saveDiagram(page)
  const created = await creation
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  await expect(page).toHaveURL(new RegExp(`/process/internal/${definition.code}$`))
  await page.reload()
  await expect(page.getByRole('button', { name: /^Prepare a note · task_/ })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('catalogue-task.png'), animations: 'disabled', fullPage: true })
  const launch = async () => {
    const response = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, {
      headers, data: { agent_id: fixture.agent_id, input: {}, idempotency_key: `review-${definition.id}` },
    })
    expect(response.ok(), await response.text()).toBeTruthy()
    return (await response.json()).run_id
  }
  const [id, replay] = await Promise.all([launch(), launch()])
  expect(replay).toBe(id)
  await page.goto(`/process/internal/run/${id}`)
  await expect(page.getByRole('status').filter({ hasText: /^(Succeeded|Terminée)$/ }).first()).toBeVisible({ timeout: 30_000 })
  const run = await (await request.get(`/api/processes/internal/runs/${id}`, { headers })).json()
  expect(run.nodes.map(step => step.node_key)).toEqual(['start', definition.graph.nodes.find(step => step.kind === 'task').id, 'end'])
  expect(run.nodes.every(step => step.status === 'success')).toBeTruthy()
  await errors.settle()
  expect(errors()).toEqual([])
})

processWork('a visually edited native process runs its saved Work and retains its own graph and data', { tag: '@process-journey' }, async ({ page, request, workAccount: fixture }) => {
  const session = await processSession(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Invented native workflow', owner: 'user', graph: {
      schema_version: 'galaris.bpmn/v2', variables: [{ name: 'subject', type: 'string', nullable: false }], actors: [
        { id: 'executor', name: 'Executor', kind: 'agent', agent_id: fixture.agent_id },
        { id: 'validator', name: 'Validator', kind: 'agent', color: 'cyan' },
      ], nodes: [
        { id: 'start', kind: 'start', inputs: ['subject'] },
        { id: 'work', kind: 'task', title: 'Draft note', inputs: ['subject'], config: { prompt: 'Invent a synthetic note.', actor: 'executor' } },
        { id: 'end', kind: 'end', outputs: ['subject'] },
      ], flows: [{ id: 'first', source: 'start', target: 'work' }, { id: 'last', source: 'work', target: 'end' }],
    },
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const definitionPath = `/api/processes/internal/definitions/${definition.code}`
  expect(definition).not.toHaveProperty('document_id')
  for (const kind of ['process', 'dataset']) {
    const invalidDocument = await request.post('/api/documents', { headers, data: {
      title: 'Synthetic invalid resource', owner_kind: 'agent', owner_id: fixture.agent_id,
      actor_agent_id: fixture.agent_id, document_format: kind,
    } })
    // Unknown formats are resolved through the active plugin catalogue.
    expect(invalidDocument.status()).toBe(409)
    expect(await invalidDocument.json()).toMatchObject({ detail: 'Document editor unavailable.' })
  }
  const invalidMemory = await request.post('/api/memory/items', { headers: { ...headers, 'X-Editorial-Profile-Version': '1' }, data: {
    owner_agent_id: fixture.agent_id, title: 'Synthetic invalid JSON document', node_kind: 'document',
    document_format: 'dataset', media_type: 'application/json', payload: { text: '{}' },
  } })
  expect(invalidMemory.status()).toBe(422)
  const documents = await request.post('/api/documents/library', { headers, data: { query: definition.title, limit: 50 } })
  expect(documents.ok(), await documents.text()).toBeTruthy()
  expect((await documents.json()).entries).toEqual([])
  await page.goto(`/process/internal/${definition.code}`)
  await page.getByRole('button', { name: 'Draft note · work', exact: true }).click()
  const instructions = page.getByLabel(/^(Task instructions|Instructions du travail)$/)
  await instructions.fill('Invent a synthetic note from the supplied input.')
  await closeProcessSettings(page, true)
  await expect(instructions).toHaveCount(0)
  await page.getByRole('button', { name: /^(Fit the diagram|Afficher tout le diagramme)$/ }).click()
  await page.getByRole('button', { name: 'Draft note · work', exact: true }).click()
  await selectOption(page, page.getByRole('combobox', { name: /^(Responsible actor|Acteur responsable)$/ }), 'Validator')
  await closeProcessSettings(page, true)
  // Actor assignment is checked in the persisted graph and the admitted Run below.
  const saved = page.waitForResponse(response => response.request().method() === 'PUT' && response.url().endsWith(definitionPath))
  await saveDiagram(page)
  const savedResponse = await saved
  expect(savedResponse.ok(), await savedResponse.text()).toBeTruthy()
  const savedGraph = (await savedResponse.json()).graph
  expect(savedGraph.nodes.find(node => node.id === 'work').config.actor).toBe('validator')
  await page.reload()
  await page.getByRole('button', { name: 'Draft note · work', exact: true }).click()
  await expect(instructions).toHaveText('Invent a synthetic note from the supplied input.')
  const supplied = { subject: { type: 'string', value: 'Invented example' } }
  for (const actor_assignments of [{ unknown: fixture.agent_id }, { validator: fixture.agent_id + 1 }]) {
    const denied = await request.post(`${definitionPath}/runs`, { headers,
      data: { agent_id: fixture.agent_id, input: supplied, actor_assignments } })
    expect(denied.status()).toBe(422)
  }
  const admission = await request.post(`${definitionPath}/runs`, { headers,
    data: { agent_id: fixture.agent_id, input: supplied, actor_assignments: { validator: fixture.agent_id } } })
  expect(admission.ok(), await admission.text()).toBeTruthy()
  const { run_id: runId } = await admission.json()
  await page.goto(`/process/internal/run/${runId}`)
  await expect(page.getByRole('button', { name: 'Draft note · work', exact: true })).toBeVisible()
  await expect(page.getByRole('status').filter({ hasText: /^(Succeeded|Terminée)$/ }).first()).toBeVisible({ timeout: 30_000 })
  let run
  await expect.poll(async () => {
    const runResponse = await request.get(`/api/processes/internal/runs/${runId}`, { headers })
    expect(runResponse.ok(), await runResponse.text()).toBeTruthy()
    run = await runResponse.json()
    return run.status
  }).toBe('success')
  expect(run.definition_revision).toBe(2)
  expect(run.graph.nodes.find(node => node.id === 'work').config.actor).toBe('validator')
  expect(run.graph.actors.find(role => role.id === 'validator').agent_id).toBe(fixture.agent_id)
  expect(run.nodes.map(node => node.status)).toEqual(['success', 'success', 'success'])
  expect(run.data).toEqual(supplied)
  expect(run.data).toEqual(run.output)
  const runData = page.getByRole('region', { name: /^(Process variables|Variables du processus)$/, exact: true })
  await expect(runData.getByText('subject', { exact: true })).toBeVisible()
  await expect(runData.getByText(supplied.subject.value, { exact: true })).toBeVisible()
  const changed = await request.put(definitionPath, { headers, data: { expected_revision: 2, title: 'Changed next launch',
    graph: { ...savedGraph, nodes: savedGraph.nodes.map(node => node.id === 'work'
      ? { ...node, config: { ...node.config, prompt: 'A different instruction for future launches.' } } : node) },
  } })
  expect(changed.ok(), await changed.text()).toBeTruthy()
  await page.reload()
  await expect(page.getByRole('status').filter({ hasText: /^(Succeeded|Terminée)$/ }).first()).toBeVisible()
  const frozen = await (await request.get(`/api/processes/internal/runs/${runId}`, { headers })).json()
  expect(frozen.graph.nodes.find(node => node.id === 'work').config.prompt).toBe('<p>Invent a synthetic note from the supplied input.</p>')
  expect(frozen.definition_revision).toBe(2)
})

test('an activity inserted from a handle waits for its human and resumes after one submitted result', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const fixture = await progressiveChat.seedReview()
  const session = await processSession(page, fixture)
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const headers = { Authorization: `Bearer ${session.access_token}` }
  const currentUser = await (await request.get('/api/auth/me', { headers })).json()
  expect(currentUser.id).toBeTruthy()
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Invented human review', owner: 'user', graph: {
      actors: [{ id: 'reviewer', name: 'Reviewer', kind: 'human', user_id: currentUser.id }],
      nodes: [{ id: 'start', kind: 'start' }, { id: 'end', kind: 'end' }],
      flows: [{ id: 'initial', source: 'start', target: 'end' }],
    },
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const path = `/api/processes/internal/definitions/${definition.code}`
  await page.goto(`/process/internal/${definition.code}`)
  await page.getByRole('button', { name: /^(Output of Start|Sortie de Début)$/ }).click()
  await page.getByRole('button', { name: /^(Task|Tâche)$/ }).click()
  await page.getByRole('combobox', { name: /^(Processing|Traitement)$/ }).press('ArrowDown')
  await page.getByRole('option', { name: /^(Human|Humain)$/ }).click()
  const activityTitle = page.getByRole('dialog', { name: /^(Activity settings|Paramètres de l’activité)$/ }).getByRole('textbox', { name: /^(Title|Titre)$/ })
  // Clicking waits for the newly opened inspector to settle before native paste.
  await activityTitle.click()
  await activityTitle.fill('Review invented note')
  await expect(page.getByRole('button', { name: /^Review invented note · task_/ })).toBeVisible()
  await page.getByLabel(/^(Task instructions|Instructions du travail)$/).fill('Review the invented note and respond.')
  await selectOption(page, page.getByRole('combobox', { name: /^(Responsible actor|Acteur responsable)$/ }), 'Reviewer')
  await closeProcessSettings(page, true)
  await expect(activityTitle).toHaveCount(0)
  const saved = page.waitForResponse(response => response.request().method() === 'PUT' && response.url().endsWith(path))
  await saveDiagram(page)
  const savedResponse = await saved
  expect(savedResponse.ok(), await savedResponse.text()).toBeTruthy()
  expect((await savedResponse.json()).graph.nodes.find(node => node.kind === 'human_task'))
    .toMatchObject({ title: 'Review invented note', config: { actor: 'reviewer' } })
  const admission = await request.post(`${path}/runs`, { headers, data: { agent_id: fixture.agent_id, input: {} } })
  expect(admission.ok(), await admission.text()).toBeTruthy()
  const { run_id: identity } = await admission.json()
  await page.goto(`/process/internal/run/${identity}`)
  await expect.poll(async () => {
    const reply = await request.get(`/api/processes/internal/runs/${identity}`, { headers })
    return (await reply.json()).node_statuses
  }).toMatchObject({ start: 'success' })
  const requestRoom = await humanRequestRoom(request, fixture, headers, 'Review invented note')
  await page.goto(`/chat?room=${requestRoom}`)
  await expect(page.locator('.message-timeline')).toContainText('Review invented note', { timeout: 30_000 })
  const incomplete = 'I will review the invented note tomorrow.'
  progressiveChat.reviewProcess(incomplete, undefined, text => ({ text }), false)
  await page.locator('.composer-fields textarea').fill(incomplete)
  await page.locator('.composer-fields textarea').press('Enter')
  await expect(page.locator('.message-timeline')).toContainText('La tâche attend encore votre avis.', { timeout: 30_000 })
  const pending = await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  expect(pending.nodes.map(node => node.status)).toEqual(['success', 'waiting'])
  progressiveChat.reviewProcess('Approved synthetic note', undefined, undefined, true, incomplete)
  await page.locator('.composer-fields textarea').fill('Approved synthetic note')
  await page.locator('.composer-fields textarea').press('Enter')
  await expect(page.locator('.message-timeline')).toContainText('Votre réponse a été enregistrée', { timeout: 30_000 })
  await expect.poll(async () => {
    const reply = await request.get(`/api/processes/internal/runs/${identity}`, { headers })
    return (await reply.json()).status
  }, { timeout: 30_000 }).toBe('success')
  await page.goto(`/process/internal/run/${identity}`)
  await expect(page.getByRole('button', { name: /^Review invented note · task_/ })).toBeVisible()
  const run = await (await request.get(`/api/processes/internal/runs/${identity}`, { headers })).json()
  expect(run.nodes.map(node => node.status)).toEqual(['success', 'success', 'success'])
  expect(run.output).toEqual({})
  expect(run.nodes.find(node => node.node_key.startsWith('task_')).output).toEqual({ text: 'Approved synthetic note' })
})

const counter = value => ({ type: 'int', value })
const throughChoice = [
  'start', 'sum', 'add_item_start', 'add_item', 'add_item_end', 'sum', 'add_item_start', 'add_item', 'add_item_end',
  'sum', 'finish', 'increment_start', 'increment', 'increment_end', 'finish', 'increment_start', 'increment',
  'increment_end', 'finish', 'choice',
]

function totalGraph(inputs, match) {
  const format = { schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn' }
  const body = (id, inputs, expression) => ({ ...format,
    nodes: [
      { id: id + '_start', kind: 'start' },
      { id, kind: 'code', inputs, outputs: ['total'],
        config: { dataset_code: true, code: 'return {"total": total + ' + expression + '}' } },
      { id: id + '_end', kind: 'end', outputs: ['total'] },
    ],
    flows: [
      { id: id + '_in', source: id + '_start', target: id },
      { id: id + '_out', source: id, target: id + '_end' },
    ],
  })
  return { ...format, variables: [
    { name: 'lines', type: 'array', nullable: false, default: { type: 'array', value: [counter(2), counter(3)] } },
    { name: 'current', type: 'int', nullable: false },
    { name: 'total', type: 'int', nullable: false, default: counter(0) },
  ], nodes: [
    { id: 'start', kind: 'start', inputs: [...inputs, 'lines', 'total'] },
    { id: 'sum', kind: 'for', inputs: ['lines'], config: { items: 'input.lines', item_variable: 'current' },
      body: body('add_item', ['total', 'current'], 'current') },
    { id: 'finish', kind: 'while', inputs: ['total'], config: { condition: 'input.total < 7' },
      body: body('increment', ['total'], '1') },
    { id: 'choice', kind: 'if', inputs: ['total'], config: { case_when: ['exact', 'positive'] },
      exclusive_gateway: { default_flow: 'fallback' } },
    match,
    { id: 'unexpected', kind: 'end' },
  ], flows: [
    { id: 'first', source: 'start', target: 'sum' },
    { id: 'second', source: 'sum', target: 'finish' },
    { id: 'third', source: 'finish', target: 'choice' },
    { id: 'positive', source: 'choice', target: 'unexpected', condition: 'input.total > 0' },
    { id: 'fallback', source: 'choice', target: 'unexpected' },
    { id: 'exact', source: 'choice', target: match.id, condition: 'input.total == 7' },
  ] }
}

test('FOR and WHILE hand their updated total to the first matching CASE without leaking the item', { tag: '@process-journey' }, async ({ page, request }) => {
  const errors = collectPageErrors(page)
  const fixture = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const graph = totalGraph([], { id: 'approved', kind: 'end', outputs: ['total'] })
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic stepped total', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, {
    headers, data: { agent_id: fixture.agent_id, input: {} },
  })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).not.toMatch(/^(pending|queued|running|waiting)$/)
  const run = await inspect()
  expect(run.status, JSON.stringify(run.nodes.map(n => [n.node_key, n.status, n.error_code]))).toBe('success')
  expect(run.nodes.map(n => n.node_key)).toEqual([...throughChoice, 'approved'])
  expect(run.output).toEqual({ total: counter(7) })
  expect(run.data).not.toHaveProperty('current')
  await page.goto(`/process/internal/run/${run_id}`)
  await expect(page.getByRole('region', { name: /^(Process diagram|Diagramme du processus)$/ })).toBeVisible()
  await errors.settle()
  expect(errors()).toEqual([])
})

test('one invoice goes from Chat through document search, correction, loops and human review to the agent result', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const approval = 'Synthetic expense approval'
  const graph = totalGraph(['amount', 'day', 'policy', 'invoice', 'note'], {
    id: 'review', kind: 'human_task', title: approval, inputs: ['total'], outputs: ['accepted'],
    config: { actor: '_conversation_participant', prompt: 'Do you approve this synthetic expense?' },
  })
  graph.variables.push({ name: 'accepted', type: 'bool', nullable: false })
  graph.nodes.push(
    { id: 'confirm', kind: 'if', inputs: ['accepted'], config: { mode: 'code', code: 'return accepted' } },
    { id: 'update', kind: 'task', title: 'Update the amount', inputs: ['total', 'amount'], outputs: ['amount'],
      config: { actor: '_launching_agent', prompt: 'Add the total to amount.' } },
    { id: 'done', kind: 'end', outputs: ['amount', 'total', 'accepted', 'invoice', 'policy', 'day', 'note'] },
  )
  graph.flows.push(
    { id: 'route', source: 'review', target: 'confirm' },
    { id: 'yes', source: 'confirm', target: 'update', condition: 'decision' },
    { id: 'no', source: 'confirm', target: 'unexpected' },
    { id: 'return_result', source: 'update', target: 'done' },
  )
  const { headers, room, agent, runs, inspect, send, completion, errors, id, policy, title, invoice } =
    await collectExpense({ page, request, progressiveChat }, {
      graph, correctInPanel: true,
      replies: [
        () => ({ tool: 'process_pending', args: {} }),
        ({ receipt }) => ({ tool: 'process_respond', args: {
          reference: receipt().items[0].reference, output: { accepted: true },
        } }),
        ({ last }) => {
          expect(last.content).toContain('human_message')
          expect(last.content).toContain('je valide le dossier de dépenses')
          return { decision: true }
        },
        ({ receipt }) => {
          expect(receipt().completed).toBe(true)
          return 'Réponse enregistrée.'
        },
      ],
      activities: [
        content => {
          expect(content).toContain('"total":{"type":"int","value":7}')
          return { tool: 'process_activity_complete', args: { output: { amount: 7 } } }
        },
        content => {
          expect(JSON.parse(content.find(item => item.type === 'tool_result').content[0].text)).toEqual({ accepted: true })
          return 'Completed.'
        },
      ],
    })
  const target = await humanRequestRoom(request, { agent_id: agent }, headers, approval)
  await page.goto(`/chat?room=${target}`)
  await expect(page.locator('.message-timeline')).toContainText('Do you approve')
  await send('Oui, je valide le dossier de dépenses.', 'Réponse enregistrée.')
  await expect.poll(async () => (await inspect(id)).status, { timeout: 30_000 }).toMatch(/^(success|error)$/)
  const run = await inspect(id)
  expect(run.status, run.error_code).toBe('success')
  expect(run.nodes.map(node => node.node_key)).toEqual([...throughChoice, 'review', 'confirm', 'update', 'done'])
  expect(run.data).not.toHaveProperty('current')
  expect(run.output).toEqual({
    total: counter(7), accepted: { type: 'bool', value: true }, amount: counter(7),
    day: { type: 'date', value: '2026-02-28' }, note: { type: 'string', value: null },
    policy: { type: 'Document', value: policy }, invoice: { type: 'File', value: invoice },
  })
  await page.goto(`/chat?room=${room}`)
  await completion(id, [{ name: title, uri: policy }, { name: 'invoice.txt', uri: invoice }])
  expect((await runs()).map(row => row.id)).toEqual([id])
  await errors.settle()
  expect(errors()).toEqual([])
})

processWork('FOREACH assigns one agent task per entry including zero and restores the outer scope', { tag: '@process-journey' }, async ({ page, request, workAccount: fixture }) => {
  const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
  const lines = { type: 'array', value: [0, 4].map(value => ({ type: 'int', value })) }
  const graph = { schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn',
    variables: [
      { name: 'batches', type: 'array', nullable: false, default: lines },
      { name: 'current', type: 'int', nullable: false },
    ], nodes: [
      { id: 'start', kind: 'start', inputs: ['batches'] },
      { id: 'repeat', kind: 'foreach', config: { array_variable: 'batches', item_variable: 'current' } },
      { id: 'process_entry', kind: 'task', inputs: ['current'], config: { prompt: 'Review the synthetic batch.' } },
      { id: 'end', kind: 'end', outputs: ['batches'] },
    ], flows: [
      { id: 'entry', source: 'start', target: 'repeat' },
      { id: 'each', source: 'repeat', target: 'process_entry', foreach_branch: 'each' },
      { id: 'exit', source: 'repeat', target: 'end', foreach_branch: 'done' },
    ],
  }
  const created = await request.post('/api/processes/internal/definitions', { headers, data: {
    agent_id: fixture.agent_id, title: 'Synthetic batch review', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const definition = await created.json()
  const launched = await request.post(`/api/processes/internal/definitions/${definition.code}/runs`, {
    headers, data: { agent_id: fixture.agent_id, input: {} },
  })
  expect(launched.ok(), await launched.text()).toBeTruthy()
  const { run_id } = await launched.json()
  const inspect = async () => (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()
  await expect.poll(async () => (await inspect()).status, { timeout: 30_000 }).toMatch(/^(success|error)$/)
  const run = await inspect()
  expect(run.status, run.error_code).toBe('success')
  expect(run.nodes.map(step => step.node_key)).toEqual([
    'start', 'repeat', 'process_entry', 'repeat', 'process_entry', 'repeat', 'end',
  ])
  expect(run.data).toEqual({ batches: lines })
  expect(run.output).toEqual(run.data)
  expect(fixture.activityMessages).toHaveLength(2)
  fixture.activityMessages.forEach((messages, index) => {
    const text = messages.flatMap(m => typeof m.content === 'string' ? [m.content]
      : m.content.filter(p => p.type === 'text').map(p => p.text)).join('\n')
    expect(text).toContain(JSON.stringify({ current: lines.value[index] }))
  })
})

for (const kind of ['for', 'while']) {
  test(`an existing ${kind.toUpperCase()} executes its edited body twice`, { tag: '@process-journey' }, async ({ page, request }) => {
    const errors = collectPageErrors(page)
    const fixture = await seedAccount()
    const headers = { Authorization: `Bearer ${(await processSession(page, fixture)).access_token}` }
    const cycle = {
      id: 'cycle', kind, title: '', inputs: kind === 'for' ? ['lines'] : [],
      config: kind === 'for' ? { items: '[]', item_variable: 'current' } : { condition: 'false' },
      body: { schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn',
        nodes: [{ id: 'body_start', kind: 'start' }, { id: 'body_end', kind: 'end' }],
        flows: [{ id: 'step', source: 'body_start', target: 'body_end' }],
      },
    }
    const graph = {
      schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn',
      variables: [
        { name: 'lines', type: 'array', nullable: false,
          default: { type: 'array', value: [0, 4].map(value => ({ type: 'int', value })) } },
        { name: 'current', type: 'int', nullable: false },
      ],
      nodes: [{ id: 'start', kind: 'start', inputs: ['lines'] }, cycle, { id: 'end', kind: 'end' }],
      flows: [{ id: 'initial', source: 'start', target: 'cycle' }, { id: 'exit', source: 'cycle', target: 'end' }],
    }
    const create = await request.post('/api/processes/internal/definitions', { headers, data: {
      agent_id: fixture.agent_id, title: 'Synthetic editor loop ' + kind, owner: 'user', graph,
    } })
    expect(create.ok(), await create.text()).toBeTruthy()
    const { code } = await create.json()
    const path = `/api/processes/internal/definitions/${code}`
    await page.goto(`/process/internal/${code}`)
    await page.getByRole('button', { name: / · cycle$/ }).click()
    if (kind === 'for') {
      await page.getByRole('textbox', { name: /^(Array expression|Expression du tableau)$/ }).fill('input.lines')
    } else {
      await page.getByRole('textbox', { name: /^(Condition for repeating|Condition pour continuer la boucle)$/ }).fill('index < 2')
    }
    await page.getByRole('button', { name: /^(Edit loop body|Éditer le corps de la boucle)$/ }).press('Enter')
    await expect(page.getByRole('button', { name: /^(Output of Start|Sortie de Début)$/ })).toBeVisible()
    const saving = page.waitForResponse(response => response.request().method() === 'PUT' && response.url().endsWith(path))
    await saveDiagram(page)
    const saved = await saving
    expect(saved.ok(), await saved.text()).toBeTruthy()
    const loop = (await saved.json()).graph.nodes.find(node => node.kind === kind)
    expect(loop.body.nodes.map(node => node.kind)).toEqual(['start', 'end'])
    await page.goto(`/process/internal/${code}`)
    await expect(page.getByRole('button', { name: new RegExp(' · ' + loop.id + '$') })).toBeVisible()
    const launch = await request.post(path + '/runs', { headers, data: { agent_id: fixture.agent_id, input: {} } })
    expect(launch.ok(), await launch.text()).toBeTruthy()
    const { run_id } = await launch.json()
    const inspect = async () => (await request.get(`/api/processes/internal/runs/${run_id}`, { headers })).json()
    await expect.poll(async () => (await inspect()).status).toBe('success')
    const body = loop.body.nodes.map(node => node.id)
    expect((await inspect()).nodes.map(node => node.node_key)).toEqual([
      'start', loop.id, ...body, loop.id, ...body, loop.id, 'end',
    ])
    await errors.settle()
    expect(errors()).toEqual([])
  })
}

test('a saved event wait consumes a matching delivery once then resumes after its timer', { tag: '@process-journey' }, async ({ page, request }) => {
  const account = await seedAccount()
  const headers = { Authorization: `Bearer ${(await processSession(page, account)).access_token}` }
  const api = '/api/processes/internal'
  const graph = {
    schema_version: 'galaris.bpmn/v2', variables: [{ name: 'order', type: 'string', nullable: false }],
    nodes: [
      { id: 'start', kind: 'start', inputs: ['order'] },
      { id: 'accept', kind: 'event_wait', title: 'Accept delivery', inputs: ['order'],
        config: { actor: '_launching_agent', event_name: 'order.delivered', correlation_variable: 'order' } },
      { id: 'delay', kind: 'timer', title: 'Check later', config: { actor: '_launching_agent', delay_seconds: 1 } },
      { id: 'finish', kind: 'end', outputs: ['order'] },
    ],
    flows: [
      { id: 'first', source: 'start', target: 'accept' },
      { id: 'second', source: 'accept', target: 'delay' },
      { id: 'third', source: 'delay', target: 'finish' },
    ],
  }
  const saved = await request.post(`${api}/definitions`, { headers, data: {
    agent_id: account.agent_id, title: 'Synthetic delivery', owner: 'user', graph,
  } })
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const { code } = await saved.json()
  const path = `${api}/definitions/${code}`
  await page.goto(`/process/internal/${code}`)
  await expect(page.getByRole('button', { name: 'Accept delivery · accept', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Check later · delay', exact: true })).toBeVisible()
  const saving = page.waitForResponse(response => response.url().endsWith(path) && response.request().method() === 'PUT')
  await saveDiagram(page)
  const updated = await saving
  expect(updated.ok(), await updated.text()).toBeTruthy()
  const { graph: edited } = await updated.json()
  expect(edited.nodes.find(node => node.id === 'accept').config).toMatchObject({
    event_name: 'order.delivered', correlation_variable: 'order',
  })
  expect(edited.nodes.find(node => node.id === 'delay').config).toMatchObject({ delay_seconds: 1 })
  const input = { order: { type: 'string', value: 'order-1' } }
  const started = await request.post(path + '/runs', { headers, data: { agent_id: account.agent_id, input } })
  expect(started.ok(), await started.text()).toBeTruthy()
  const { run_id } = await started.json()
  const endpoint = `${api}/runs/${run_id}`
  const inspect = async () => (await request.get(endpoint, { headers })).json()
  await expect.poll(async () => (await inspect()).node_statuses.accept).toBe('waiting')
  const deliver = (correlation, event_id = run_id) => request.post(endpoint + '/events', { headers, data: {
    name: 'order.delivered', correlation, event_id,
  } })
  expect((await deliver('other-order')).status()).toBe(422)
  const receipts = await Promise.all([deliver('order-1'), deliver('order-1')])
  for (const response of receipts) expect(response.ok(), await response.text()).toBeTruthy()
  expect(await receipts[0].json()).toEqual(await receipts[1].json())
  await expect.poll(async () => (await inspect()).status).toBe('success')
  const result = await inspect()
  expect(result.nodes.map(node => node.node_key)).toEqual(['start', 'accept', 'delay', 'finish'])
  expect(result.output).toEqual(input)
  expect((await deliver('order-1', '24800a1f-6a91-4312-a6a2-838fd2cc8603')).status()).toBe(422)
})

test('a saved IF and CASE follow each decision model answer exactly once', { tag: '@process-journey' }, async ({ page, request, progressiveChat }) => {
  const errors = collectPageErrors(page)
  const account = await progressiveChat.seedReview()
  const headers = { Authorization: 'Bearer ' + (await processSession(page, account)).access_token }
  const llm_profile = { model_field: 'decision_llm_id', profile_id: account.decisionProfileId }
  const config = prompt => ({ mode: 'ai', ai_mode: 'llm', llm_profile, prompt })
  const graph = {
    schema_version: 'galaris.bpmn/v2', variables: [{ name: 'amount', type: 'int', nullable: false }],
    nodes: [
      { id: 'start', kind: 'start', inputs: ['amount'] },
      { id: 'gate', kind: 'if', inputs: ['amount'], title: 'Positive value', config: config('Is the amount positive?') },
      { id: 'choice', kind: 'if', inputs: ['amount'], title: 'Pick a category',
        config: { ...config('Which category applies?'), case_when: ['medium', 'large'] },
        exclusive_gateway: { default_flow: 'fallback' } },
      ...['negative', 'standard', 'premium', 'other'].map(id => ({ id, kind: 'end', outputs: ['amount'] })),
    ],
    flows: [
      { id: 'first', source: 'start', target: 'gate' },
      { id: 'yes', source: 'gate', target: 'choice', condition: 'decision' },
      { id: 'no', source: 'gate', target: 'negative' },
      { id: 'large', source: 'choice', target: 'premium', condition: 'Above twenty' },
      { id: 'fallback', source: 'choice', target: 'other' },
      { id: 'medium', source: 'choice', target: 'standard', condition: 'Between ten and twenty' },
    ],
  }
  const base = '/api/processes/internal/definitions'
  const created = await request.post(base, { headers, data: {
    agent_id: account.agent_id, title: 'Synthetic decision thresholds', owner: 'user', graph,
  } })
  expect(created.ok(), await created.text()).toBeTruthy()
  const { code } = await created.json()
  const path = base + '/' + code
  await page.goto('/process/internal/' + code)
  await expect(page.getByRole('button', { name: 'Positive value · gate', exact: true })).toBeVisible()
  const saving = page.waitForResponse(item => item.request().method() === 'PUT' && item.url().endsWith(path))
  await saveDiagram(page)
  const saved = await saving
  expect(saved.ok(), await saved.text()).toBeTruthy()
  const cases = [
    [-1, ['false'], 'negative'],
    [12, ['true', 'case_medium'], 'standard'],
    [32, ['true', 'case_large'], 'premium'],
    [2, ['true', 'otherwise'], 'other'],
  ]
  progressiveChat.processSteps(cases.flatMap(([amount, answers]) => answers.map((answer, index) => ({ state, criteria }) => {
    const contract = JSON.parse(state.split('Process activity contract (JSON):\n').at(-1))
    expect(contract.input_variables[0].typed_value).toEqual({ type: 'int', value: amount })
    expect(Object.keys(criteria).sort()).toEqual(index === 0 ? ['false', 'true'] : ['case_large', 'case_medium', 'otherwise'])
    return answer
  })))
  for (const [amount, answers, finish] of cases) {
    const input = { amount: { type: 'int', value: amount } }
    const start = await request.post(path + '/runs', { headers, data: { agent_id: account.agent_id, input } })
    expect(start.ok(), await start.text()).toBeTruthy()
    const { run_id } = await start.json()
    const inspect = async () => (await request.get('/api/processes/internal/runs/' + run_id, { headers })).json()
    await expect.poll(async () => (await inspect()).status).toBe('success')
    const run = await inspect()
    expect(run.nodes.map(node => node.node_key)).toEqual(answers.length === 1
      ? ['start', 'gate', finish] : ['start', 'gate', 'choice', finish])
    expect(run.output).toEqual(input)
  }
  await errors.settle()
  expect(errors()).toEqual([])
})
