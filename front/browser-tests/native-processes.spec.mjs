import { test, expect, mount, jsonRoute, setPageHidden } from './fixtures.mjs'

async function closeProcessSettings(page, required = false) {
  const name = /^(Close window|Fermer la fenêtre)$/
  const activeClose = page.locator('[aria-modal="true"]').getByRole('button', { name })
  if (required || await activeClose.count()) await activeClose.click()
  await expect(page.getByRole('button', { name })).toHaveCount(0)
}

async function saveDiagram(page, name = 'Save') {
  await closeProcessSettings(page)
  await page.getByRole('button', { name, exact: true }).click()
}

const graph = () => ({ schema_version: 'galaris.bpmn/v1', input_schema: {}, output_schema: {}, files: {},
  nodes: ['start', 'work', 'end'].map((id, index) => ({ id, kind: id === 'work' ? 'task' : id,
    title: '', config: id === 'work' ? { prompt: 'Prepare an invented result' } : {}, body: null, x: 60 + index * 240, y: 100 })),
  flows: [{ id: 'f1', source: 'start', target: 'work', condition: null }, { id: 'f2', source: 'work', target: 'end', condition: null }] })

test('the diagram connects activities, supports keyboard movement and enforces read-only access', async ({ page }) => {
  const value = graph(); value.flows = []
  await mount(page, 'app/process/components/BpmnCanvas.vue', { props: { modelValue: value } })
  await page.getByRole('button', { name: 'Output of Start', exact: true })
    .dragTo(page.getByRole('button', { name: 'Input of Task', exact: true }))
  await expect(page.getByRole('menu')).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value.flows)).toMatchObject([{ source: 'start', target: 'work' }])
  async function dragLink(from, to, cancel = false) {
    const a = await page.getByRole('button', { name: from, exact: true }).boundingBox()
    const b = await page.getByRole('button', { name: to, exact: true }).boundingBox()
    await page.mouse.move(a.x + a.width / 2, a.y + a.height / 2); await page.mouse.down()
    await page.mouse.move(b.x + b.width / 2, b.y + b.height / 2, { steps: 8 })
    if (cancel) await page.keyboard.press('Escape')
    await page.mouse.up()
  }
  await page.getByRole('button', { name: 'Zoom out', exact: true }).click()
  await dragLink('Output of Task', 'Input of End', true)
  const flows = () => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value.flows)
  expect(await flows()).toHaveLength(1)
  await dragLink('Output of Task', 'Input of End')
  await expect.poll(flows).toHaveLength(2)
  expect(await flows()).toContainEqual(expect.objectContaining({ source: 'work', target: 'end' }))
  await dragLink('Input of End', 'Output of Task')
  expect(await flows()).toHaveLength(2)
  await dragLink('Output of Task', 'Input of Task')
  await expect.poll(flows).toContainEqual(expect.objectContaining({ source: 'work', target: 'work' }))
  await expect(page.getByRole('menu')).toHaveCount(0)
  const work = page.getByRole('button', { name: 'Task · work', exact: true })
  await work.focus(); await page.keyboard.press('ArrowRight')
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value.nodes.find(node => node.id === 'work').x)).toBeGreaterThan(300)
  await page.evaluate(() => { window.testApp.events.length = 0; return window.testApp.setProps({ readonly: true }) })
  await work.focus(); await page.keyboard.press('ArrowRight'); await page.keyboard.press('Delete')
  await expect(page.getByRole('button', { name: 'Output of Start', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Flow from work to end', exact: true }).press('Delete')
  expect(await page.evaluate(() => window.testApp.events.filter(event => ['update:modelValue', 'remove', 'removeFlow'].includes(event.name)))).toEqual([])
})

for (const readonly of [false, true]) test(`sequence arrows meet ${readonly ? 'element boundaries without handles' : 'visible connection handles'}`, async ({ page }) => {
  const value = graph()
  value.nodes = [
    { ...value.nodes[0], x: 60, y: 100 },
    { ...value.nodes[1], x: 300, y: 100 },
    { ...value.nodes[1], id: 'decision', kind: 'if', x: 600, y: 100, config: { mode: 'code' } },
    { ...value.nodes[1], id: 'parallel', kind: 'parallel', x: 850, y: 100, config: {} },
    { ...value.nodes[2], x: 1120, y: 100 },
  ]
  value.flows = [
    { id: 'start-work', source: 'start', target: 'work', condition: null },
    { id: 'work-decision', source: 'work', target: 'decision', condition: null },
    { id: 'yes', source: 'decision', target: 'parallel', condition: 'decision' },
    { id: 'no', source: 'decision', target: 'end', condition: null },
    { id: 'parallel-end', source: 'parallel', target: 'end', condition: null },
  ]
  await mount(page, 'app/process/components/BpmnCanvas.vue', { props: { modelValue: value, readonly, overlays: { work: '4 s · $0.375' } } })
  await page.getByRole('button', { name: 'Zoom out', exact: true }).click()
  const gaps = await page.locator('.diagram-editor').evaluate((diagram, { flows, readonly }) => {
    return flows.flatMap((flow, index) => {
      const line = diagram.querySelectorAll('.flow-surface .flow-line')[index]
      const length = line.getTotalLength(), matrix = line.getScreenCTM()
      const first = line.getPointAtLength(0), last = line.getPointAtLength(length)
      const before = line.getPointAtLength(Math.max(0, length - 0.1))
      const marker = diagram.querySelector('marker'), box = marker.querySelector('path').getBBox()
      const tipExtension = (box.x + box.width - marker.refX.baseVal.value) * marker.markerWidth.baseVal.value / marker.viewBox.baseVal.width * Number.parseFloat(getComputedStyle(line).strokeWidth)
      const tailLength = Math.hypot(last.x - before.x, last.y - before.y)
      const tip = new DOMPoint(last.x + tipExtension * (last.x - before.x) / tailLength, last.y + tipExtension * (last.y - before.y) / tailLength)
      return [['source', flow.source, first], ['target', flow.target, tip]].map(([side, id, point]) => {
        const node = diagram.querySelector(`[data-process-node="${id}"]`), card = node.querySelector('.node-card')
        const bounds = card.getBoundingClientRect(), screenPoint = new DOMPoint(point.x, point.y).matrixTransform(matrix)
        let expectedX
        if (!readonly) {
          const port = node.querySelector(side === 'target' ? '.port.input' : id === 'decision' ? `.port.output-${flow.condition !== null ? 'true' : 'false'}` : '.port.output')
          const handle = port.getBoundingClientRect(), scale = handle.width / port.offsetWidth
          const radius = Number.parseFloat(getComputedStyle(port, '::before').width) * scale / 2
          // Connections meet the circular handle in any direction, including a bottom exit.
          return { flow: flow.id, side, gap: Math.abs(Math.hypot(screenPoint.x - handle.x - handle.width / 2,
            screenPoint.y - handle.y - handle.height / 2) - radius) }
        } else if (node.classList.contains('if') || node.classList.contains('parallel')) {
          const halfWidth = bounds.width / 2 - Math.abs(screenPoint.y - (bounds.y + bounds.height / 2))
          expectedX = bounds.x + bounds.width / 2 + (side === 'source' ? halfWidth : -halfWidth)
        } else expectedX = side === 'source' ? bounds.right : bounds.left
        return { flow: flow.id, side, gap: Math.abs(screenPoint.x - expectedX) }
      })
    })
  }, { flows: value.flows, readonly })
  for (const result of gaps) expect(result.gap, `${result.flow} ${result.side}`).toBeLessThan(0.75)
  await page.screenshot({ path: test.info().outputPath(`sequence-arrows-${readonly ? 'elements' : 'handles'}.png`), animations: 'disabled' })
})

test('a new workflow can be built from its start handle and retains typed human assignments', async ({ page }) => {
  await jsonRoute(page, '**/api/processes/internal/agents', [{ id: 7, label: 'Synthetic agent' }])
  await jsonRoute(page, '**/api/processes/internal/owner-options', [
    { kind: 'user', id: 1, label: 'Synthetic owner', is_current_user: true },
    { kind: 'agent', id: 7, label: 'Synthetic agent', has_avatar: false },
  ])
  await jsonRoute(page, '**/api/processes/internal/humans?**', [{ id: 11, label: 'Synthetic human' }])
  let sharing = { lock_version: 1, can_manage: true, grants: [], owner_groups: [], level: 'private', can_write: false,
    owner: { kind: 'user', id: 1, label: 'Synthetic owner', can_write: true },
    options: [{ kind: 'user', id: 11, label: 'Synthetic human', can_write: false }, { kind: 'agent', id: 7, label: 'Synthetic agent', can_write: false }] }
  await page.route('**/api/processes/internal/sharing-options?**', route => route.fulfill({ json: sharing }))
  await jsonRoute(page, '**/api/processes/internal/runs?**', { items: [], total: 0, page: 1, page_size: 50 })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await expect(page.getByRole('button', { name: 'Start · start', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'End · end', exact: true })).toBeVisible()
  await page.getByRole('combobox', { name: 'Sharing', exact: true }).click()
  await page.getByRole('button', { name: 'Synthetic human: Write', exact: true }).click()
  await page.getByRole('button', { name: 'Synthetic agent: Read', exact: true }).click()
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Add an actor', exact: true }).click()
  await page.getByRole('combobox', { name: 'Actor type', exact: true }).click()
  await page.getByRole('option', { name: 'Human', exact: true }).click()
  await page.getByRole('textbox', { name: 'Role name', exact: true }).fill('Reviewer')
  await page.getByRole('combobox', { name: 'Assigned human' }).click()
  await page.getByRole('option', { name: 'Synthetic human', exact: true }).click()
  await page.getByRole('button', { name: 'Output of Start', exact: true }).click()
  await page.getByRole('button', { name: 'Task', exact: true }).click()
  await page.getByRole('combobox', { name: 'Processing', exact: true }).click()
  await page.getByRole('option', { name: 'Human', exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Responsible actor', exact: true })).toHaveValue('Human in conversation with the agent')
  await page.getByRole('combobox', { name: 'Responsible actor', exact: true }).click()
  await page.getByRole('option', { name: 'Reviewer', exact: true }).click()
  await page.getByRole('dialog', { name: 'Activity settings', exact: true }).getByRole('textbox', { name: 'Title', exact: true }).fill('Review invented result')
  const instructions = page.getByLabel('Task instructions', { exact: true })
  await instructions.fill('Approve an invented result.')
  await instructions.press('ControlOrMeta+a')
  await instructions.press('ControlOrMeta+b')
  await expect(instructions.locator('strong')).toHaveText('Approve an invented result.')
  await closeProcessSettings(page, true)
  const writes = []
  const shareWrites = []
  let definition
  await page.route('**/api/processes/internal/definitions', async route => {
    writes.push(route.request().postDataJSON())
    definition = { ...writes[0], owner: sharing.owner, can_manage: true, lock_version: 1, id: 1, code: 'synthetic_saved',
      revision: 1, can_write: true, archived: false, xml: '', diagnostics: [] }
    await route.fulfill({ status: 201, json: definition })
  })
  await page.route('**/api/processes/internal/definitions/synthetic_saved', async route => {
    const update = route.request().postDataJSON()
    if (update.expected_revision !== definition.revision) return route.fulfill({ status: 409, json: { detail: 'Synthetic revision conflict' } })
    definition = { ...definition, ...update, revision: definition.revision + 1 }
    await route.fulfill({ json: definition })
  })
  await page.route('**/api/processes/internal/definitions/synthetic_saved/sharing', async route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: sharing })
    const update = route.request().postDataJSON(); shareWrites.push(update)
    if (shareWrites.length < 3) return route.fulfill({ status: 500, json: { detail: 'Synthetic sharing failure' } })
    sharing = { ...sharing, ...update, grants: update.grants.map(grant => ({ ...sharing.options.find(option => option.kind === grant.kind && option.id === grant.id), ...grant })), lock_version: 2 }
    return route.fulfill({ json: sharing })
  })
  await page.locator('.editor-content').getByRole('textbox', { name: 'Title', exact: true }).fill('Synthetic review')
  await page.getByRole('textbox', { name: 'Description', exact: true }).fill('Review an entirely invented result.')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  await expect(page.getByRole('alert')).toContainText('Synthetic sharing failure')
  await expect(page.getByRole('combobox', { name: 'Sharing', exact: true })).toContainText('Synthetic human')
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect.poll(() => shareWrites.length).toBe(2)
  await expect(page.getByRole('alert')).toContainText('Synthetic sharing failure')
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect.poll(() => shareWrites.length).toBe(3)
  expect(writes).toHaveLength(1)
  expect(writes[0].description).toBe('Review an entirely invented result.')
  await expect(page.getByRole('textbox', { name: 'Description', exact: true })).toHaveValue('Review an entirely invented result.')
  expect(shareWrites[2]).toMatchObject({ level: 'private', grants: [{ kind: 'user', id: 11, can_write: true }, { kind: 'agent', id: 7, can_write: false }] })
  await expect(page.getByRole('alert')).toHaveCount(0)
  const submitted = writes[0].graph
  expect(submitted.actors[0]).toMatchObject({ name: 'Reviewer', kind: 'human', user_id: 11, agent_id: null })
  const work = submitted.nodes.find(node => node.kind === 'human_task')
  expect(work.config).toMatchObject({ actor: submitted.actors[0].id, prompt_media_type: 'text/html', prompt: '<p><strong>Approve an invented result.</strong></p>' })
  expect(submitted.flows).toEqual([expect.objectContaining({ source: 'start', target: work.id }),
    expect.objectContaining({ source: work.id, target: submitted.nodes.find(node => node.kind === 'end').id })])
})

for (const [label, kind, config] of [
  ['Task', 'task', { prompt: '' }], ['Decision', 'if', {}],
  ['Wait for a deadline', 'timer', { delay_seconds: 60 }],
  ['Wait for an event', 'event_wait', {}],
]) {
  test(`the diagram can insert a dedicated ${label} activity`, async ({ page }) => {
    const value = { ...graph(), schema_version: 'galaris.bpmn/v2' }
    await mount(page, 'app/process/components/BpmnCanvas.vue', { props: { modelValue: value } })
    await page.getByRole('button', { name: 'Output of Start', exact: true }).click()
    await page.getByRole('button', { name: label, exact: true }).click()
    const lastGraph = () => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value)
    await expect.poll(async () => (await lastGraph())?.nodes.at(-1)).toMatchObject({ kind, config })
  })
}

test('an error branch preserves the normal flow', async ({ page }) => {
  const value = { ...graph(), schema_version: 'galaris.bpmn/v2' }
  value.nodes[1].kind = 'rest'
  await mount(page, 'app/process/components/BpmnCanvas.vue', { props: { modelValue: value } })
  const lastGraph = () => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value)
  await page.getByRole('button', { name: 'Output of API call', exact: true }).click()
  await page.getByRole('button', { name: 'Add an error branch', exact: true }).click()
  await expect.poll(async () => (await lastGraph())?.nodes.at(-1)?.kind).toBe('error_boundary')
  const handled = await lastGraph(), boundary = handled.nodes.at(-1)
  expect(handled.flows.filter(flow => flow.source === 'work').map(flow => flow.target)).toEqual(['end', boundary.id])
})

test('the event choice draws a direct link and edits its event on the link', async ({ page }) => {
  const value = { ...graph(), schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn', variables: [] }
  const work = value.nodes.find(node => node.id === 'work')
  Object.assign(work, { title: 'Review request', x: 760, y: 250 })
  Object.assign(value.nodes.find(node => node.id === 'end'), { x: 990, y: 250 })
  value.nodes.push(
    { id: 'choice', kind: 'event_choice', title: '', config: {}, body: null, x: 280, y: 100 },
    { id: 'deadline', kind: 'timer', title: '', config: { delay_seconds: 300 }, body: null, x: 500, y: 100 },
    { id: 'received', kind: 'event_wait', title: '', config: { event_name: 'synthetic.received' }, body: null, x: 500, y: 220 },
  )
  value.flows.push(
    { id: 'choice_in', source: 'start', target: 'choice', condition: null },
    { id: 'timeout', source: 'choice', target: 'deadline', condition: null },
    { id: 'message', source: 'choice', target: 'received', condition: null },
    { id: 'timeout_done', source: 'deadline', target: 'end', condition: null },
    { id: 'message_done', source: 'received', target: 'end', condition: null },
  )
  const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' },
    privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await open()
  const source = page.getByRole('button', { name: 'Output of First event wins', exact: true })
  const destination = page.getByRole('button', { name: 'Review request · work', exact: true })
  const direct = page.getByRole('button', { name: 'Flow from choice to work', exact: true })
  const branchEvent = page.getByRole('combobox', { name: 'Branch event', exact: true })
  await source.dragTo(destination)
  await expect(direct).toBeVisible()
  await expect(branchEvent).toBeVisible()
  const save = page.getByRole('button', { name: 'Save', exact: true })
  await closeProcessSettings(page)
  await save.click()
  await expect(page.getByText('Choose the event on the link to start this branch.', { exact: true }).first()).toBeVisible()
  expect(writes).toHaveLength(0)

  await direct.click()
  await branchEvent.click()
  await page.getByRole('option', { name: 'Wait for a deadline', exact: true }).click()
  const delay = page.getByRole('spinbutton', { name: 'Delay in seconds', exact: true })
  await delay.fill('8')
  await expect(page.getByRole('button', { name: /^Wait for a deadline · / })).toHaveCount(1)
  const title = page.getByRole('dialog').getByRole('textbox', { name: 'Title', exact: true })
  await title.fill('Synthetic branch deadline')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const added = writes[0].graph.nodes.filter(node => !value.nodes.some(original => original.id === node.id))
  expect(added).toHaveLength(1)
  expect(added[0]).toMatchObject({ kind: 'timer', title: 'Synthetic branch deadline', config: { delay_seconds: 8 } })
  expect(writes[0].graph.flows).toEqual([...value.flows,
    expect.objectContaining({ source: 'choice', target: added[0].id }),
    expect.objectContaining({ source: added[0].id, target: 'work' }),
  ])
  await open()
  await direct.click()
  await expect(delay).toHaveValue('8')
  await expect(title).toHaveValue('Synthetic branch deadline')
  await expect(page.getByRole('button', { name: `Synthetic branch deadline · ${added[0].id}`, exact: true })).toHaveCount(0)
})

test('handle menus insert into an existing flow without losing its condition or destination', async ({ page }) => {
  const value = graph()
  value.nodes[1].kind = 'if'; value.flows[1].condition = 'input.ready'
  await mount(page, 'app/process/components/BpmnCanvas.vue', { props: { modelValue: value } })
  await page.getByRole('button', { name: 'Yes output of Decision', exact: true }).click()
  await page.getByRole('button', { name: 'Task', exact: true }).click()
  await expect(page.getByText('Continue the process', { exact: true })).toHaveCount(0)
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value.flows)).toMatchObject([
    { source: 'start', target: 'work' }, { id: 'f2', source: 'work', condition: 'input.ready' }, { target: 'end', condition: null },
  ])
  const saved = await page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1).value)
  expect(saved.flows[1].target).toBe(saved.nodes.at(-1).id)
  expect(saved.flows[2].source).toBe(saved.nodes.at(-1).id)
  await page.evaluate(graph => window.testApp.setProps({ modelValue: graph }), value)
  await page.getByRole('button', { name: 'Input of End', exact: true }).click()
  await page.getByRole('button', { name: 'Task', exact: true }).click()
  const before = await page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1).value)
  // The decision's condition stays on work -> inserted, followed by inserted -> end.
  expect(before.flows.find(flow => flow.id === 'f2')).toMatchObject({ source: 'work', target: before.nodes.at(-1).id, condition: 'input.ready' })
  expect(before.flows.at(-1)).toMatchObject({ source: before.nodes.at(-1).id, target: 'end', condition: null })
})

test('ordinary activities can branch and converge directly without a dedicated gateway', async ({ page }) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'; value.variables = []
  await mount(page, 'app/process/components/BpmnCanvas.vue', { props: { modelValue: value } })
  const lastGraph = () => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value)
  await page.getByRole('button', { name: 'Output of Task', exact: true }).click()
  await page.getByRole('button', { name: 'Add a branch', exact: true }).click()
  await page.getByRole('button', { name: 'Task', exact: true }).last().click()
  await expect.poll(lastGraph).toBeTruthy()
  const branched = await lastGraph(), branch = branched.nodes.at(-1)
  expect(branch.kind).toBe('task')
  expect(branched.flows.filter(flow => flow.source === 'work').map(flow => flow.target).sort()).toEqual([branch.id, 'end'].sort())
  await page.keyboard.press('Escape')
  await expect(page.getByText('Continue the process', { exact: true })).toHaveCount(0)
  await page.evaluate(modelValue => window.testApp.setProps({ modelValue }), branched)
  await page.locator(`[data-process-node="${branch.id}"]`).getByRole('button', { name: 'Output of Task', exact: true })
    .dragTo(page.getByRole('button', { name: 'Input of End', exact: true }))
  await expect.poll(async () => (await lastGraph()).flows.filter(flow => flow.target === 'end').map(flow => flow.source).sort()).toEqual(['work', branch.id].sort())
  const joined = await lastGraph()
  expect(joined.nodes.every(node => node.kind !== 'parallel')).toBe(true)
  await page.evaluate(modelValue => window.testApp.setProps({ modelValue }), joined)
  await page.screenshot({ path: test.info().outputPath('ordinary-parallel-branches.png'), animations: 'disabled' })
})

test('shared actor assignments survive editing and saving', async ({ page }) => {
  const writes = await definitionFixtures(page, true)
  const value = graph()
  value.actors = [
    { id: 'executor', name: 'Executor', kind: 'agent', agent_id: null, user_id: null, color: 'cyan' },
    { id: 'reviewer', name: 'Reviewer', kind: 'human', user_id: 11, agent_id: null, color: 'orange' },
  ]
  value.nodes[1].config.actor = 'executor'; value.nodes[1].title = 'Prepare a synthetic business decision'
  value.nodes.splice(2, 0, { id: 'review', kind: 'human_task', title: 'Review the proposed decision', config: { actor: 'reviewer', prompt: 'Review invented data.' }, body: null, x: 780, y: 0 })
  value.nodes.at(-1).x = 1060
  value.flows[1].target = 'review'; value.flows.push({ id: 'f3', source: 'review', target: 'end', condition: null })
  await page.route('**/api/processes/internal/definitions/invented_process', async route => {
    const saving = route.request().method() === 'PUT'
    const update = saving ? route.request().postDataJSON() : {}
    if (saving) writes.push(update)
    await route.fulfill({ json: { id: 1, code: 'invented_process', title: 'Synthetic actor workflow',
      revision: saving ? 2 : 1, archived: false, can_write: true,
      graph: value, xml: '<synthetic/>', diagnostics: [], ...update } })
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.getByRole('combobox', { name: 'Assigned agent', exact: true }).click()
  await page.getByRole('option', { name: 'Synthetic agent', exact: true }).click()
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await page.getByRole('button', { name: 'Prepare a synthetic business decision · work', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Activity settings', exact: true })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('actor-editor-light.png'), fullPage: true, animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await page.screenshot({ path: test.info().outputPath('actor-editor-dark.png'), fullPage: true, animations: 'disabled' })
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'View process in full screen', exact: true }).click()
  await page.getByRole('button', { name: 'Prepare a synthetic business decision · work', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Activity settings', exact: true })).toBeVisible()
  await page.getByRole('combobox', { name: 'Responsible actor' }).click()
  await expect(page.getByRole('option', { name: 'Reviewer', exact: true })).toHaveCount(0)
  await page.getByRole('option', { name: 'Agent launching the process', exact: true }).click()
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes.find(node => node.id === 'work').config.actor).toBe('_launching_agent')
  expect(writes[0].graph.actors.find(actor => actor.id === 'executor').agent_id).toBe(7)
  await page.getByRole('button', { name: 'Exit full screen', exact: true }).click()
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Prepare a synthetic business decision · work', exact: true }).click()
  await expect(page.getByRole('dialog', { name: 'Activity settings', exact: true }).getByRole('textbox', { name: 'Title', exact: true })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('actor-form-mobile.png'), fullPage: true, animations: 'disabled' })
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Output of Start', exact: true }).click()
  await expect(page.getByText('Continue the process', { exact: true })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('actor-editor-mobile.png'), fullPage: true, animations: 'disabled' })
})

async function definitionFixtures(page, writable, kind = 'task', typed = false, declarations = {}, definitionRevision = 1) {
  const definition = { id: 1, code: 'invented_process', title: 'Invented workflow', description: 'Synthetic existing description',
    owner: { kind: 'agent', id: 7, label: 'Synthetic agent', has_avatar: false }, can_manage: writable, lock_version: 1,
    revision: definitionRevision, archived: false, can_write: writable, graph: graph(), xml: '<synthetic/>', diagnostics: [] }
  const writes = []
  definition.graph.nodes[1].kind = kind
  if (typed) {
    definition.graph.schema_version = 'galaris.bpmn/v2'
    definition.graph.variables = declarations.variables ?? []
  }
  if (kind === 'tool_call') definition.graph.nodes[1].config = { tool: 'synthetic_tool' }
  if (declarations.graph) definition.graph = declarations.graph
  if (declarations.savedXml) Object.assign(definition, { graph: null, xml: declarations.savedXml })
  await jsonRoute(page, '**/api/processes/internal/agents', [{ id: 7, label: 'Synthetic agent' }])
  await jsonRoute(page, '**/api/processes/internal/owner-options', [
    { kind: 'user', id: 1, label: 'Synthetic owner', is_current_user: true },
    { kind: 'agent', id: 7, label: 'Synthetic agent', has_avatar: false },
  ])
  await jsonRoute(page, '**/api/processes/internal/humans?**', [{ id: 11, label: 'Synthetic human' }])
  await jsonRoute(page, '**/api/processes/internal/definitions/invented_process/sharing', { lock_version: 1, can_manage: writable, can_write: writable,
    grants: [], options: [], level: 'private', owner: { kind: 'agent', id: 7, label: 'Synthetic agent', can_write: true }, owner_groups: [] })
  await jsonRoute(page, '**/api/processes/internal/runs?*', { items: [], total: 0, page: 1, page_size: 50 })
  await page.route('**/api/processes/internal/definitions/invented_process', async route => {
    if (route.request().method() === 'GET') return route.fulfill({ json: writes.length ? { ...definition, ...writes.at(-1), revision: 2 } : definition })
    writes.push(route.request().postDataJSON())
    return route.fulfill({ json: { ...definition, ...writes.at(-1), revision: 2 } })
  })
  return writes
}

test('saved BPMN without an editable graph shows the original diagram without enabling writes', async ({ page }, testInfo) => {
  const savedXml = `<definitions xmlns="http://www.omg.org/spec/BPMN/20100524/MODEL"
    xmlns:d="http://www.omg.org/spec/BPMN/20100524/DI" xmlns:c="http://www.omg.org/spec/DD/20100524/DC">
    <process id="example"><startEvent id="begin" name="Begin"/>
      <task id="review" name="Review sample"/><endEvent id="end" name="Done"/>
      <sequenceFlow id="enter" sourceRef="begin" targetRef="review"/>
      <sequenceFlow id="leave" sourceRef="review" targetRef="end"/>
    </process>
    <d:BPMNDiagram><d:BPMNPlane bpmnElement="example">
      <d:BPMNShape bpmnElement="begin"><c:Bounds x="60" y="80" width="50" height="50"/></d:BPMNShape>
      <d:BPMNShape bpmnElement="review"><c:Bounds x="310" y="80" width="180" height="70"/></d:BPMNShape>
      <d:BPMNShape bpmnElement="end"><c:Bounds x="580" y="80" width="50" height="50"/></d:BPMNShape>
    </d:BPMNPlane></d:BPMNDiagram></definitions>`
  const writes = await definitionFixtures(page, true, 'task', true, { savedXml }, 3)
  const historyUrl = '**/api/processes/internal/definitions/invented_process/history'
  await jsonRoute(page, historyUrl + '?**', {
    items: [2, 1].map(revision => ({ revision, created_at: `2026-01-0${revision}T12:00:00Z` })), total: 2,
  })
  await jsonRoute(page, historyUrl + '/2', { detail: { content: savedXml.replace('Review sample', 'Previous review') } })
  await jsonRoute(page, historyUrl + '/1', { detail: { content: savedXml.replace('targetRef="review"', 'targetRef="missing"') } })
  await page.route('**/api/processes/internal/validate', route => route.fulfill({ status: 422, json: { valid: false } }))
  await mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  const diagram = page.getByRole('region', { name: 'Process diagram' })
  const review = diagram.getByRole('button', { name: 'Review sample · review' })
  await expect(review).toBeVisible()
  await review.press('Delete')
  await expect(review).toBeVisible()
  await expect(page.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Download process XML' })).toBeVisible()
  await diagram.screenshot({ path: testInfo.outputPath('saved-bpmn.png') })
  await page.setViewportSize({ width: 390, height: 900 })
  await page.evaluate(() => window.testApp.dark(true))
  await diagram.getByRole('button', { name: 'Fit the diagram' }).click()
  await expect(review).toBeInViewport()
  await diagram.screenshot({ path: testInfo.outputPath('saved-bpmn-mobile.png') })
  await page.getByText('Process history', { exact: true }).click()
  const comparison = page.getByRole('region', { name: 'Revision diagram' })
  await page.getByRole('button', { name: /Jan 2, 2026/ }).click()
  await expect(comparison.getByRole('button', { name: 'Previous review · review' })).toBeVisible()
  await expect(comparison.getByRole('button', { name: 'Download process XML' })).toBeVisible()
  await page.getByRole('button', { name: /Jan 1, 2026/ }).click()
  await expect(comparison.getByRole('region', { name: 'Process diagram' })).toHaveCount(0)
  await expect(comparison.getByRole('button', { name: 'Download process XML' })).toBeVisible()
  expect(writes).toEqual([])
})

test('validation and save retries preserve the draft and show the impacted callers', async ({ page }) => {
  const writes = await definitionFixtures(page, true)
  const validated = []
  await page.route('**/api/processes/internal/validate', async route => {
    const payload = route.request().postDataJSON()
    validated.push(payload)
    if (validated.length === 1) return route.fulfill({ status: 422, json: { detail: 'Synthetic node error', diagnostics: [
      { node: 'work', body_path: [], code: 'invalid_graph', severity: 'error', message: 'Synthetic node error' },
    ] } })
    return route.fulfill({ json: { valid: true, graph: payload.graph, diagnostics: [] } })
  })
  let saves = 0
  await page.route('**/api/processes/internal/definitions/invented_process', async route => {
    if (route.request().method() === 'GET') return route.fallback()
    if (++saves === 1) return route.fulfill({ status: 503, json: { detail: 'Synthetic network error' } })
    const review = route.request().postDataJSON().confirm_call_impact
    if (review !== 'b'.repeat(64)) {
      const changed = review === 'a'.repeat(64)
      return route.fulfill({ status: 409, json: { detail: {
        code: 'process_call_impact', review: (changed ? 'b' : 'a').repeat(64), truncated: false,
        callers: [{ code: 'synthetic_parent', title: changed ? 'New synthetic parent' : 'Synthetic parent', node: 'Load the result', reason: 'Incompatible output variable result' }],
      } } })
    }
    return route.fallback()
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  const settings = page.getByRole('dialog', { name: 'Activity settings' })
  await settings.getByRole('textbox', { name: 'Title', exact: true }).fill('Unsaved report')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Validate', exact: true }).click()
  await page.getByRole('button', { name: 'Open the node' }).click()
  await expect(settings.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue('Unsaved report')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect.poll(() => validated.length).toBe(2)
  expect(validated[1].graph.nodes.find(node => node.id === 'work').title).toBe('Unsaved report')
  await saveDiagram(page)
  await expect(page.getByRole('alert').filter({ hasText: 'Synthetic network error' })).toBeVisible()
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  const impact = page.getByRole('dialog', { name: 'Save', exact: true }).and(page.locator('[aria-modal="true"]'))
  await expect(impact).toContainText('Synthetic parent › Load the result')
  expect(writes).toHaveLength(0)
  await impact.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(impact).toContainText('New synthetic parent › Load the result')
  expect(writes).toHaveLength(0)
  await impact.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => writes[0]?.graph.nodes.find(node => node.id === 'work').title).toBe('Unsaved report')
})

test('draft simulation uses typed values and compares versions without saving the draft', async ({ page }, testInfo) => {
  const current = graph()
  current.schema_version = 'galaris.bpmn/v2'
  current.variables = [{ name: 'amount', label: 'Synthetic amount', type: 'int', nullable: false }]
  current.nodes[0].inputs = ['amount']
  const writes = await definitionFixtures(page, true, 'task', true, { graph: current })
  const cases = []
  const datasets = [], datasetId = '21111111-1111-4111-8111-111111111111'
  await jsonRoute(page, '**/api/processes/internal/validate', { graph: current, diagnostics: [{
    code: 'variable_missing_on_path', severity: 'warning', node: 'work', body_path: [], title: 'Unsaved synthetic simulation',
    variable: 'amount', path: ['Start', 'Declined', 'Unsaved synthetic simulation'],
  }] })
  await page.route('**/api/processes/internal/simulate', async route => {
    const payload = route.request().postDataJSON()
    cases.push(payload)
    const events = [{ kind: 'service_refused' }]
    if (payload.events?.work) {
      const refused = { status: 'error', output: null, error: 'Synthetic Service refusal', error_code: 'node_failed',
        steps: [{ node: 'work', title: 'Synthetic example', events }] }
      await route.fulfill({ json: { draft: refused, saved: refused, difference: null } })
      return
    }
    const saved = { status: 'success', output: { result: 'synthetic original' }, error: null,
      steps: [{ node: 'work', title: 'Saved synthetic path', events }] }
    const draft = cases.length === 1
      ? { status: 'error', output: null, error: 'Synthetic response required', steps: [],
        request: { node: 'work', title: 'Synthetic work', variables: [{ name: 'answer', type: 'bool', nullable: false }] } }
      : { status: 'success', output: { result: 'synthetic changed' }, error: null, steps: [{ node: 'work', title: 'Draft synthetic path' }] }
    if (payload.expected) { saved.exact_check = true; draft.exact_check = false }
    const difference = draft.output && { kind: 'path',
      saved: { node: 'work', title: 'Synthetic decision', route: { title: 'Saved branch', tests: [] } },
      draft: { node: 'work', title: 'Synthetic decision', route: { title: 'Draft branch', tests: [{ condition: 'Synthetic condition', matched: false, values: { amount: 27 } }] } } }
    await route.fulfill({ json: { draft, saved, difference } })
  })
  await page.route('**/api/evaluation/process-campaigns/datasets', async route => {
    datasets.push(route.request().postDataJSON())
    await route.fulfill({ json: { dataset_uri: `data://${datasetId}`, dataset_id: datasetId } })
  })
  await page.route('**/api/evaluation/process-campaigns/tests?**', route => route.fulfill({ json: {
    items: datasets.length ? [{ id: datasetId, title: datasets[0].title }] : [], total: datasets.length,
  } }))
  await page.route(`**/api/evaluation/process-campaigns/datasets/${datasetId}`, route => route.fulfill({ json: [
    { ...datasets[0].cases[0], input: { ...datasets[0].cases[0].input, former_input: 'Synthetic original input' } },
  ] }))
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' },
    privileges: ['PROCESS_READ', 'PROCESS_EDIT', 'PROCESS_EVALUATION_EDIT'] })
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  const settings = page.getByRole('dialog', { name: 'Activity settings' })
  await settings.getByRole('textbox', { name: 'Title', exact: true }).fill('Unsaved synthetic simulation')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Simulate', exact: true }).click()
  const dialog = page.getByRole('dialog', { name: 'Simulate', exact: true })
  await dialog.getByRole('textbox', { name: 'Synthetic amount' }).fill('27')
  await dialog.getByRole('button', { name: 'Simulate', exact: true }).click()
  await dialog.getByRole('combobox', { name: 'answer' }).click()
  await page.getByRole('option', { name: 'False', exact: true }).click()
  await dialog.getByRole('button', { name: 'Simulate', exact: true }).click()
  await expect(dialog.getByText('Draft synthetic path', { exact: true })).toBeVisible()
  await expect(dialog.getByRole('listitem').filter({ hasText: 'Saved synthetic path' })).toBeVisible()
  await expect(dialog.getByText('First difference in the path', { exact: true })).toBeVisible()
  await expect(dialog.getByText('Synthetic condition', { exact: true })).toBeVisible()
  expect(cases[1]).toMatchObject({ definition: { code: 'invented_process', revision: 1 }, input: { amount: 27 }, responses: { work: { answer: false } } })
  expect(cases[1].graph.nodes.find(node => node.id === 'work').title).toBe('Unsaved synthetic simulation')
  const keepAsTest = async title => {
    await dialog.getByRole('button', { name: 'Expand "Keep as a test"', exact: true }).click()
    await dialog.getByRole('textbox', { name: 'Title', exact: true }).fill(title)
    const save = dialog.getByRole('button', { name: 'Keep as a test', exact: true })
    // On mobile the expanding section can still clip the entire button
    // after its title field accepts input.
    await expect(save).toBeInViewport({ ratio: 1 })
    await save.click()
  }
  await keepAsTest('Synthetic regression case')
  await expect(dialog.getByRole('textbox', { name: 'Saved Lab Dataset URI', exact: true })).toHaveValue(`data://${datasetId}`)
  expect(datasets[0].cases).toEqual([{
    input: { amount: 27 }, responses: { work: { answer: false } }, simulation_context: { start_event_id: 'start' },
    expected: { result: 'synthetic original' },
  }])
  await dialog.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(dialog).toHaveCount(0)
  await page.getByRole('button', { name: 'Simulate', exact: true }).click()
  await dialog.getByRole('button', { name: 'Expand "Load a test"', exact: true }).click()
  await dialog.getByRole('combobox', { name: 'Linked Lab tests', exact: true }).click()
  await page.getByRole('option', { name: 'Synthetic regression case', exact: true }).click()
  await dialog.getByRole('button', { name: 'Load a test', exact: true }).last().click()
  await expect(dialog.getByText('Matches the expected outputs', { exact: true })).toBeVisible()
  await expect(dialog.getByText('Expected outputs were not obtained', { exact: true })).toBeVisible()
  expect(cases[2]).toMatchObject({ input: { amount: 27, former_input: 'Synthetic original input' },
    responses: { work: { answer: false } }, expected: { result: 'synthetic original' } })
  expect(writes).toEqual([])
  await dialog.screenshot({ path: testInfo.outputPath('draft-simulation.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.evaluate(() => window.testApp.dark(true))
  await dialog.screenshot({ path: testInfo.outputPath('draft-simulation-mobile-dark.png'), animations: 'disabled' })
  await dialog.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Unsaved synthetic simulation · work', exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Validate', exact: true }).click()
  const warning = page.getByRole('status').filter({ hasText: 'amount may be missing along Start → Declined' })
  await warning.getByRole('button', { name: 'Open the node' }).click()
  await expect(settings.getByRole('textbox', { name: 'Title', exact: true })).toHaveValue('Unsaved synthetic simulation')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Run linked tests', exact: true }).click()
  const regression = page.getByRole('dialog', { name: 'Run linked tests', exact: true })
  await regression.getByRole('button', { name: 'Expand "Synthetic regression case"', exact: true }).click()
  await expect(regression.getByText('First difference in the path', { exact: true })).toBeVisible()
  await regression.screenshot({ path: testInfo.outputPath('regression-results.png'), animations: 'disabled' })
  await regression.getByRole('button', { name: 'Close window', exact: true }).click()
  await saveDiagram(page)
  const confirmation = page.getByRole('dialog', { name: 'Save', exact: true })
  await expect(confirmation).toContainText('Some linked tests did not pass')
  await confirmation.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(confirmation).toHaveCount(0)
  expect(writes).toHaveLength(0)
  await saveDiagram(page)
  await confirmation.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => writes.length).toBe(1)
  await expect(confirmation).toHaveCount(0)
  await page.getByRole('button', { name: 'Simulate', exact: true }).click()
  await dialog.getByRole('button', { name: 'Simulate', exact: true }).click()
  await dialog.getByRole('button', { name: 'Expand "Simulate an unexpected event"', exact: true }).click()
  await dialog.getByRole('combobox', { name: 'Saved synthetic path', exact: true }).click()
  await page.getByRole('option', { name: 'Service refused before dispatch', exact: true }).click()
  await dialog.getByRole('button', { name: 'Simulate', exact: true }).click()
  await expect(dialog.getByText('Synthetic Service refusal', { exact: true }).first()).toBeVisible()
  await keepAsTest('Synthetic refusal test')
  await expect.poll(() => datasets[1]?.cases[0].simulation_context).toMatchObject({ expected_error: 'node_failed', events: { work: { kind: 'service_refused' } } })
})

test('the editor saves stepped resizing and manual routing with the same actor and endpoints', async ({ page }, testInfo) => {
  const value = graph()
  value.actors = [{ id: 'executor', name: 'Synthetic executor', kind: 'agent', agent_id: 7 }]
  value.nodes[1].config.actor = 'executor'
  value.nodes[1].title = 'Prepare an invented result'
  value.nodes[2].x += 160
  const writes = await definitionFixtures(page, true, 'task', false, { graph: value })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' },
    privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await open()
  const work = page.getByRole('button', { name: 'Prepare an invented result · work', exact: true })
  await expect(work).toHaveAttribute('aria-description', 'Responsible actor: Synthetic executor')
  await work.click()
  await closeProcessSettings(page, true)
  const grip = page.getByRole('button', { name: 'Resize Prepare an invented result', exact: true })
  const original = await work.boundingBox(), resize = await grip.boundingBox()
  await page.mouse.move(resize.x + resize.width / 2, resize.y + resize.height / 2)
  await page.mouse.down()
  await page.mouse.move(resize.x + resize.width / 2 + 37, resize.y + resize.height / 2, { steps: 7 })
  await page.mouse.up()
  await expect.poll(async () => (await work.boundingBox()).width).toBe(original.width + 40)

  // The test starts with a straight edge. Grab that segment halfway between its ports.
  const output = await page.getByRole('button', { name: 'Output of Prepare an invented result', exact: true }).boundingBox()
  const input = await page.getByRole('button', { name: 'Input of End', exact: true }).boundingBox()
  const x = (output.x + output.width / 2 + input.x + input.width / 2) / 2, y = output.y + output.height / 2
  await page.mouse.move(x, y); await page.mouse.down()
  await page.mouse.move(x, y + 54, { steps: 8 }); await page.mouse.up()

  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const saved = writes[0].graph
  expect(saved.nodes.find(node => node.id === 'work')).toMatchObject({ diagram_width: 240, config: { actor: 'executor' } })
  const flow = saved.flows.find(flow => flow.id === 'f2')
  expect(flow).toMatchObject({ source: 'work', target: 'end', condition: null })
  expect(flow.waypoints.length).toBeGreaterThan(2)
  expect(Math.max(...flow.waypoints.map(point => point.y))).toBe(Math.round((flow.waypoints[0].y + 54) / 5) * 5)

  await open()
  await expect.poll(async () => (await work.boundingBox()).width).toBe(original.width + 40)
  await page.getByRole('button', { name: 'Flow from work to end', exact: true }).press('Enter')
  await expect(page.getByRole('button', { name: 'Restore automatic routing', exact: true })).toBeVisible()
  await page.screenshot({ path: testInfo.outputPath('saved-diagram-layout.png'), animations: 'disabled' })
  await page.getByRole('button', { name: 'Restore automatic routing', exact: true }).click()
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(2)
  expect(writes[1].graph.flows.find(flow => flow.id === 'f2')).toEqual(value.flows[1])
  await work.hover()
  const { x: nodeX, y: nodeY, width: nodeWidth, height: nodeHeight } = await work.boundingBox()
  await page.mouse.move(nodeX + nodeWidth / 2, nodeY + nodeHeight / 2)
  await page.mouse.down()
  await page.mouse.move(nodeX + nodeWidth / 2 + 50, nodeY + nodeHeight / 2, { steps: 6 })
  await page.mouse.up()
  await expect.poll(async () => (await work.boundingBox()).x).toBeGreaterThan(nodeX)
  await expect(page.getByRole('dialog', { name: 'Activity settings', exact: true })).toHaveCount(0)
})

test('Delete removes the selected link and clears its default routing when saved', async ({ page }) => {
  const value = graph()
  value.token_semantics = 'bpmn'
  value.nodes[1].default_flow = 'f2'
  value.nodes[2].x += 240
  value.nodes.push({ id: 'review', kind: 'task', title: 'Review', config: { prompt: 'Review a synthetic result' },
    body: null, x: 540, y: 250 })
  value.flows.push(
    { id: 'review_path', source: 'work', target: 'review', condition: 'true()' },
    { id: 'review_done', source: 'review', target: 'end', condition: null },
  )
  const writes = await definitionFixtures(page, true, 'task', false, { graph: value })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' },
    privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })

  const reviewPath = page.getByRole('button', { name: 'Flow from work to review', exact: true })
  await reviewPath.click()
  const condition = page.getByRole('textbox', { name: 'XPath condition', exact: true })
  await condition.press('Home')
  await condition.press('Delete')
  await expect(condition).toHaveValue('rue()')
  await condition.fill('true()')
  await closeProcessSettings(page)

  const defaultFlow = page.getByRole('button', { name: 'Flow from work to end', exact: true })
  const point = await page.locator('[data-route-flow="f2"]').evaluate(path => {
    const point = path.getPointAtLength(path.getTotalLength() / 2).matrixTransform(path.getScreenCTM())
    return { x: point.x, y: point.y }
  })
  await page.mouse.click(point.x, point.y)
  await expect(page.getByRole('dialog', { name: 'Flow settings', exact: true })
    .getByRole('group', { name: 'Move the window with the arrow keys' })).toBeFocused()
  await page.keyboard.press('Delete')
  await expect(defaultFlow).toHaveCount(0)
  await expect(reviewPath).toBeAttached()
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.flows).toEqual(value.flows.filter(flow => flow.id !== 'f2'))
  expect(writes[0].graph.nodes.find(node => node.id === 'work').default_flow).toBeUndefined()
})

test('a return-to-test link replaces the body continuation and keeps its pause after reopening', async ({ page }, testInfo) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'; value.variables = []
  value.nodes.splice(1, 0, { id: 'decision', kind: 'if', title: 'More batches?', config: { mode: 'code', code: 'return True' }, body: null, x: 430, y: 100 })
  value.nodes[2].x = 660; value.nodes[3].x = 880
  value.flows = [
    { id: 'enter', source: 'start', target: 'decision', condition: null },
    { id: 'yes', source: 'decision', target: 'work', condition: 'decision' },
    { id: 'no', source: 'decision', target: 'end', condition: null },
    { id: 'continue', source: 'work', target: 'end', condition: null },
  ]
  const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.setViewportSize({ width: 1440, height: 1050 })
  await open()
  await page.getByRole('button', { name: 'Output of Task', exact: true })
    .dragTo(page.getByRole('button', { name: 'Input of More batches?', exact: true }))
  const link = page.getByRole('region', { name: 'Process diagram' })
    .getByRole('button', { name: 'Return to test', exact: true })
  await expect(link).toBeVisible()
  await page.getByRole('spinbutton', { name: 'Pause between iterations' }).fill('2')
  await page.getByRole('combobox', { name: 'Time unit' }).click()
  await page.getByRole('option', { name: 'Months', exact: false }).click()
  await expect(link).toHaveText('Pause · 2 months')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.flows).toEqual([...value.flows.slice(0, 3), {
    id: 'continue', source: 'work', target: 'decision', condition: null, loop_return: { amount: 2, unit: 'months' },
  }])

  await open()
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await expect(link).toBeVisible()
  await page.getByRole('region', { name: 'Process diagram' }).screenshot({ path: testInfo.outputPath('return-to-test-light.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await link.click()
  await expect(page.getByRole('spinbutton', { name: 'Pause between iterations' })).toHaveValue('2')
  await expect(page.getByRole('combobox', { name: 'Time unit' }).locator('..')).toContainText('months')
  await page.getByRole('region', { name: 'Process diagram' }).screenshot({ path: testInfo.outputPath('return-to-test-mobile-dark.png') })
})

for (const variant of ['named', 'default', 'complex']) test(`changing a multi-instance count preserves the imported ${variant} completion signal`, async ({ page }) => {
  const implicit = variant === 'default'
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'
  value.variables = [{ name: 'instance_count', type: 'int', nullable: false }]
  const event = { namespace: 'urn:synthetic:progress', id: 'InstanceFinished' }
  const signal = { reference: { namespace: event.namespace, id: 'Progress' }, name: 'Progress' }
  const notification = variant === 'complex' ? { behavior: 'Complex', rules: [{ condition: { expression: 'true()' }, signal }] }
    : implicit ? { behavior: 'One' } : { behavior: 'One', event, signal }
  value.nodes[1].multi_instance = { cardinality: 3, notification }
  const completionSignal = { reference: { namespace: event.namespace, id: 'CompletionCatch' } }
  if (implicit) {
    value.nodes.push({ id: 'notice', kind: 'signal_boundary', title: 'First completion', cancel_activity: false,
      config: {}, x: 435, y: 245, completion_signal: completionSignal })
    value.flows.push({ id: 'attach', source: 'work', target: 'notice' }, { id: 'notify', source: 'notice', target: 'end' })
  }
  const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  await open()
  await page.getByRole('button', { name: 'Sequential multi-instance activity · work', exact: true }).click()
  if (variant === 'complex') await expect(page.getByRole('combobox', { name: 'Completion signals' })).toHaveValue('XPath rules (Complex)')
  await page.getByRole('combobox', { name: 'Instance source', exact: true }).click()
  await page.getByRole('option', { name: 'Integer variable', exact: true }).click()
  await page.getByRole('combobox', { name: 'Instance count variable', exact: true }).click()
  await page.getByRole('option', { name: 'instance_count', exact: true }).click()
  await saveDiagram(page)
  await expect.poll(() => writes.at(-1)?.graph.nodes.find(node => node.id === 'work').multi_instance)
    .toEqual({ count_variable: 'instance_count', notification })
  if (variant === 'named') {
    await open()
    await page.getByRole('button', { name: 'Sequential multi-instance activity · work', exact: true }).click()
    await page.getByRole('combobox', { name: 'Completion signals', exact: true }).click()
    await page.getByRole('option', { name: 'On every completion', exact: true }).click()
    await saveDiagram(page)
    await expect.poll(() => writes.at(-1)?.graph.nodes.find(node => node.id === 'work').multi_instance)
      .toEqual({ count_variable: 'instance_count', notification: { ...notification, behavior: 'None' } })
  }
  if (implicit) {
    expect(writes.at(-1).graph.nodes.find(node => node.id === 'notice').completion_signal).toEqual(completionSignal)
    await open()
    await page.getByRole('button', { name: 'First completion · notice', exact: true }).click()
    const field = page.getByRole('combobox', { name: 'Process signal', exact: true })
    await expect(page.getByText('Default multi-instance completion signal', { exact: true })).toBeVisible()
    await page.evaluate(() => window.testApp.dark(true))
    await page.setViewportSize({ width: 390, height: 844 })
    await expect(field).toBeVisible()
  }
})

test('editing imported completion rules preserves event references and discards cancelled drafts', async ({ page }) => {
  const value = graph()
  const namespace = 'urn:synthetic:progress'
  const item = { item_ref: 'Counter', structure: 'integer' }
  const signal = { reference: { namespace, id: 'Progress' }, name: 'Synthetic typed signal', item }
  const rule = { id: 'First', event_id: 'Report', event_name: 'Synthetic completion',
    condition: { expression: '$numberOfCompletedInstances = 1', expression_ref: 'FirstCondition', namespaces: { spec: 'http://www.omg.org/spec/BPMN/20100524/MODEL' } },
    definition_ref: { namespace, id: 'SharedProgress' }, signal,
    data: { ...item, port_ref: 'Sent', transformation: { expression: '$loopCounter', properties: [], association_ref: 'ReportCounter' } },
  }
  const message = { reference: { namespace, id: 'Dispatch' }, name: 'Synthetic delivery' }
  const messageRule = { id: 'Second', event_id: 'Send', condition: { expression: 'true()' }, message,
    definition_id: 'SharedDispatch', data: { ...rule.data, port_ref: 'DispatchValue' } }
  const error = { reference: { namespace, id: 'Failure' }, name: null, code: 'BATCH_FAILED' }
  const errorRule = { id: 'Third', event_id: 'Raise', condition: { expression: 'false()' }, error,
    definition_ref: { namespace, id: 'SharedError' } }
  const escalation = { reference: { namespace, id: 'Review' }, code: 'REVIEW_REQUIRED', name: 'Synthetic review', item }
  const escalationRule = { id: 'Fourth', event_id: 'Escalate', condition: { expression: 'true()' }, escalation,
    definition_ref: { namespace, id: 'SharedEscalation' }, data: { ...rule.data, port_ref: 'EscalationValue' } }
  const other = { id: 'Fifth', condition: { expression: 'false()' }, signal }
  value.nodes[1].multi_instance = { cardinality: 3, notification: { behavior: 'Complex', rules: [rule, messageRule, errorRule, escalationRule, other] } }
  const writes = await definitionFixtures(page, true, 'task', false, { graph: value })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  await page.getByRole('button', { name: 'Sequential multi-instance activity · work', exact: true }).click()
  const edit = page.getByRole('button', { name: 'Edit completion rules', exact: true })
  const dialog = page.getByRole('dialog', { name: 'Edit completion rules', exact: true })
  const first = dialog.getByRole('group', { name: 'Rule 1', exact: true })
  const condition = first.getByRole('textbox', { name: 'XPath condition', exact: true })
  await edit.click()
  await condition.fill('false()')
  await dialog.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(dialog).toBeHidden()
  await edit.click()
  await expect(condition).toHaveValue(rule.condition.expression)
  await expect(first.getByRole('textbox', { name: 'Emitted Signal', exact: true })).toHaveValue(signal.name)
  const changed = "spec:getActivityInstanceAttribute('work', 'numberOfCompletedInstances') = 2"
  await condition.fill(changed)
  const second = dialog.getByRole('group', { name: 'Rule 2', exact: true })
  await expect(second.getByRole('textbox', { name: 'Emitted Message', exact: true })).toHaveValue(message.name)
  await second.getByRole('textbox', { name: 'XPath condition', exact: true }).fill('false()')
  const third = dialog.getByRole('group', { name: 'Rule 3', exact: true })
  await expect(third.getByRole('textbox', { name: 'Emitted Error', exact: true })).toHaveValue(error.code)
  await third.getByRole('textbox', { name: 'XPath condition', exact: true }).fill('true()')
  const fourth = dialog.getByRole('group', { name: 'Rule 4', exact: true })
  await expect(fourth.getByRole('textbox', { name: 'Emitted Escalation', exact: true })).toHaveValue(escalation.name)
  await fourth.getByRole('textbox', { name: 'XPath condition', exact: true }).fill('false()')
  await dialog.getByRole('button', { name: 'Remove rule 5', exact: true }).click()
  await dialog.getByRole('button', { name: 'Add a rule', exact: true }).click()
  const apply = dialog.getByRole('button', { name: 'Apply rules', exact: true })
  const fifth = dialog.getByRole('group', { name: 'Rule 5', exact: true })
  await fifth.getByRole('textbox', { name: 'XPath condition', exact: true }).fill('true()')
  await fifth.getByRole('combobox', { name: 'Emitted event type', exact: true }).press('ArrowDown')
  await page.getByRole('option', { name: 'Escalation', exact: true }).click()
  await expect(apply).toBeDisabled()
  await fifth.getByRole('textbox', { name: 'Escalation code', exact: true }).fill(escalation.code)
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await apply.click()
  await expect(dialog).toBeHidden()
  await saveDiagram(page)
  await expect.poll(() => writes.at(-1)?.graph.nodes[1].multi_instance.notification.rules).toEqual([
    { ...rule, condition: { ...rule.condition, expression: changed } }, { ...messageRule, condition: { expression: 'false()' } },
    { ...errorRule, condition: { expression: 'true()' } }, { ...escalationRule, condition: { expression: 'false()' } },
    { id: expect.any(String), condition: { expression: 'true()' }, escalation },
  ])
})

test('a default completion boundary stays intact until its invalid signal is repaired', async ({ page }) => {
  const value = graph()
  value.nodes[1].multi_instance = { cardinality: 3, notification: { behavior: 'None' } }
  value.nodes.push({ id: 'notice', kind: 'signal_boundary', title: 'Completion handler', config: {}, completion_signal: {}, x: 460, y: 175 })
  value.flows.push({ id: 'attached', source: 'work', target: 'notice' }, { id: 'handled', source: 'notice', target: 'end' })
  const writes = await definitionFixtures(page, true, 'task', false, { graph: value })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  const activity = page.getByRole('button', { name: 'Sequential multi-instance activity · work', exact: true })
  await activity.click()
  await page.getByRole('combobox', { name: 'Completion signals', exact: true }).click()
  await page.getByRole('option', { name: 'No completion signal', exact: true }).click()
  await saveDiagram(page)
  await expect(page.getByText('Enable a default completion signal on the attached activity, or change its Signal boundary.', { exact: true })).toBeVisible()
  expect(writes).toHaveLength(0)
  await page.getByRole('button', { name: 'Completion handler · notice', exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Process signal', exact: true })).toBeVisible()
  const createSignal = page.getByRole('button', { name: 'Create a Signal', exact: true })
  await createSignal.click()
  await page.getByRole('textbox', { name: 'Signal name', exact: true }).fill('Synthetic separate signal')
  await createSignal.click()
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const retained = writes[0].graph
  expect(retained.nodes.find(node => node.id === 'work').multi_instance).toEqual({ cardinality: 3 })
  const boundary = retained.nodes.find(node => node.id === 'notice')
  expect(boundary.signal.name).toBe('Synthetic separate signal')
  expect(boundary.completion_signal).toBeUndefined()
  expect(retained.flows).toEqual(value.flows)
})

for (const [option, settings] of [
  ['First arrival', { mode: 'predecessors', minimum: 1 }],
  ['At least…', { mode: 'predecessors', minimum: 3 }],
  ['All predecessors', { mode: 'predecessors' }],
]) test(`the editor creates and reopens synchronization with ${option}`, async ({ page }, testInfo) => {
  const initial = graph()
  initial.flows.push({ id: 'direct', source: 'start', target: 'end', condition: null })
  initial.nodes.push({ ...initial.nodes[1], id: 'review', title: 'Review', y: 260 })
  initial.flows.push({ id: 'review_in', source: 'start', target: 'review', condition: null },
    { id: 'review_done', source: 'review', target: 'end', condition: null })
  const writes = await definitionFixtures(page, true, 'task', true, { graph: initial })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  await open()
  await page.getByRole('button', { name: 'Input of End', exact: true }).click()
  await expect(page.getByRole('button', { name: /^(Exclusive gateway|First event wins)$/ })).toHaveCount(0)
  await page.getByRole('button', { name: 'Synchronization', exact: true }).click()
  const waitFor = page.getByRole('combobox', { name: 'Wait for', exact: true })
  const minimum = page.getByRole('combobox', { name: 'Minimum number of predecessors', exact: true })
  await waitFor.click()
  await page.getByRole('option', { name: option, exact: true }).click()
  if (option === 'At least…') {
    await minimum.click()
    await page.getByRole('option', { name: '3', exact: true }).click()
  }
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const saved = writes[0].graph
  const gateway = saved.nodes.find(node => node.synchronization)
  expect(gateway.synchronization).toEqual(settings)
  expect(saved.flows.filter(flow => flow.target === gateway.id).map(flow => flow.source).sort()).toEqual(['review', 'start', 'work'])
  expect(saved.flows.some(flow => flow.source === gateway.id && flow.target === 'end')).toBe(true)
  await open()
  const savedNode = page.getByRole('button', { name: `Synchronization · ${gateway.id}`, exact: true })
  await expect(savedNode).toBeVisible()
  await savedNode.click()
  await expect(waitFor).toHaveValue(option)
  if (option === 'At least…') await expect(minimum).toHaveValue('3')
  const diagram = page.getByRole('region', { name: 'Process diagram' })
  await diagram.screenshot({ path: testInfo.outputPath('synchronization-light.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await closeProcessSettings(page)
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await savedNode.click()
  await expect(waitFor).toBeVisible()
  await diagram.screenshot({ path: testInfo.outputPath('synchronization-mobile-dark.png') })
})

test('the editor can populate the body of an imported empty subprocess', async ({ page }, testInfo) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'
  value.nodes[1] = { ...value.nodes[1], kind: 'subprocess', title: 'Review', config: {},
    body: { schema_version: 'galaris.bpmn/v2', nodes: [], flows: [] } }
  const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  await page.getByRole('button', { name: 'Review · work', exact: true }).click()
  await page.getByRole('button', { name: 'Edit subprocess', exact: true }).press('Enter')
  const initialize = page.getByRole('button', { name: 'Add start and end events', exact: true })
  await initialize.press('Enter')
  await expect(initialize).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Output of Start', exact: true })).toBeVisible()
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const subprocess = writes[0].graph.nodes.find(node => node.kind === 'subprocess')
  expect(subprocess.body.nodes.map(node => node.kind)).toEqual(['start', 'end'])
  expect(subprocess.body.flows).toHaveLength(1)
  await page.getByRole('region', { name: 'Process diagram' }).screenshot({ path: testInfo.outputPath('subprocess-body.png') })
})

test('the editor creates and reopens a standard BPMN sequence flow cycle', async ({ page }, testInfo) => {
  const initial = { ...graph(), token_semantics: 'bpmn' }
  initial.nodes.find(node => node.id === 'work').title = 'Review request'
  const writes = await definitionFixtures(page, true, 'task', true, { graph: initial })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  await open()
  await page.getByRole('button', { name: 'Output of Review request', exact: true })
    .dragTo(page.getByRole('button', { name: 'Input of Review request', exact: true }))
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const graphSaved = writes[0].graph
  const returning = graphSaved.flows.find(flow => flow.source === 'work' && flow.target === 'work')
  expect(returning).toBeDefined()
  expect(returning.loop_return).toBeUndefined()
  expect(graphSaved.flows.some(flow => flow.source === 'work' && flow.target === 'end')).toBe(true)
  await open()
  await expect(page.getByRole('button', { name: 'Flow from work to work', exact: true })).toBeAttached()
  const diagram = page.getByRole('region', { name: 'Process diagram' })
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await diagram.screenshot({ path: testInfo.outputPath('sequence-cycle-light.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await diagram.screenshot({ path: testInfo.outputPath('sequence-cycle-mobile-dark.png') })
})

test('an existing multi-instance work keeps its data bindings when edited and reopened', async ({ page }, testInfo) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'
  value.variables = [{ name: 'batches', type: 'array', nullable: false },
    { name: 'current', type: 'int', nullable: false }, { name: 'result', type: 'int', nullable: false },
    { name: 'results', type: 'array', nullable: false }]
  value.nodes[1] = { ...value.nodes[1], title: 'Check batches', inputs: ['current'], outputs: ['result'],
    multi_instance: { cardinality: 1 } }
  const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  const work = page.getByRole('button', { name: 'Check batches · work', exact: true })
  await page.setViewportSize({ width: 1440, height: 1020 })
  await open()
  await work.click()
  const choose = async (label, option) => {
    await page.getByRole('combobox', { name: label, exact: true }).click()
    await page.getByRole('option', { name: option, exact: true }).click()
  }
  await choose('Instance execution', 'Parallel')
  await choose('Instance source', 'One per array item')
  await choose('List to process', 'batches')
  await choose('Current item variable', 'current')
  const diagram = page.getByRole('region', { name: 'Process diagram' })
  const settings = page.getByRole('dialog', { name: 'Activity settings', exact: true })
  await settings.getByRole('combobox', { name: 'Output variables', exact: true }).click()
  await expect(page.getByRole('option', { name: 'result', exact: true })).toBeVisible()
  await expect(page.getByRole('option', { name: 'current', exact: true })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(page.getByRole('option', { name: 'results', exact: true })).toHaveCount(0)
  await choose('Result array', 'results')
  await saveDiagram(page)
  await expect(page.getByText('Select an output per instance for each configured result array.')).toBeVisible()
  expect(writes).toHaveLength(0)
  await work.click()
  await choose('Output per instance', 'result')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes.find(node => node.id === 'work')).toMatchObject({
    kind: 'task', body: null, inputs: ['current'], outputs: ['result'],
    multi_instance: { is_sequential: false, array_variable: 'batches', item_variable: 'current',
      output: { array_variable: 'results', item_variable: 'result' } },
  })
  expect(writes[0].graph.flows).toEqual(value.flows)

  await open()
  await work.click()
  await expect(page.getByRole('combobox', { name: 'Result array', exact: true })).toHaveValue('results')
  await expect(page.getByRole('combobox', { name: 'Output per instance', exact: true })).toHaveValue('result')
  await expect(page.getByRole('button', { name: 'Edit loop body', exact: true })).toHaveCount(0)
  await diagram.screenshot({ path: testInfo.outputPath('multi-instance-work.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await closeProcessSettings(page)
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await work.click()
  await diagram.screenshot({ path: testInfo.outputPath('multi-instance-work-mobile.png') })
})

test('a FOREACH inserted from the diagram keeps its branches and bindings after saving', async ({ page }, testInfo) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'
  value.token_semantics = 'bpmn'
  value.variables = [{ name: 'batches', type: 'array', nullable: false }, { name: 'samples', type: 'array', nullable: false },
    { name: 'current', type: 'int', nullable: false }]
  value.nodes = value.nodes.filter(node => node.id !== 'work')
  value.flows = [{ id: 'initial', source: 'start', target: 'end', condition: null }]
  const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
  const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.setViewportSize({ width: 1440, height: 1020 })
  await open()
  await page.getByRole('button', { name: 'Output of Start', exact: true }).click()
  await expect(page.getByRole('group', { name: 'Subprocesses', exact: true })).toHaveCount(0)
  await expect(page.getByRole('group', { name: 'Events', exact: true })).toHaveCount(0)
  await expect(page.getByText('Call process', { exact: true })).toBeVisible()
  await page.getByRole('group', { name: 'Loops', exact: true }).getByRole('button', { name: 'For each item', exact: true }).click()
  await page.getByRole('combobox', { name: 'List to process', exact: true }).click()
  await expect(page.getByRole('option', { name: 'current', exact: true })).toHaveCount(0)
  await page.getByRole('option', { name: 'batches', exact: true }).click()
  await page.getByRole('combobox', { name: 'Current item variable', exact: true }).click()
  await page.getByRole('option', { name: 'current', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Input of For each item', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'List complete output of For each item', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Process item output of For each item', exact: true })).toBeVisible()
  await closeProcessSettings(page)
  await page.getByRole('button', { name: 'Process item output of For each item', exact: true }).click()
  await page.getByRole('button', { name: 'Task', exact: true }).click()
  await page.getByLabel('Task instructions', { exact: true }).fill('Process the current synthetic batch.')
  const diagram = page.getByRole('region', { name: 'Process diagram' })
  await page.getByRole('dialog', { name: 'Activity settings', exact: true }).getByRole('combobox', { name: 'Input variables', exact: true }).click()
  await page.getByRole('option', { name: 'current', exact: true }).click()
  await page.keyboard.press('Escape')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const saved = writes[0].graph
  const foreach = saved.nodes.find(node => node.kind === 'foreach')
  const work = saved.nodes.find(node => node.kind === 'task')
  expect(foreach).toMatchObject({ config: { array_variable: 'batches', item_variable: 'current' }, body: null })
  expect(work.inputs).toEqual(['current'])
  expect(saved.flows.filter(flow => flow.source === foreach.id)).toEqual(expect.arrayContaining([
    expect.objectContaining({ foreach_branch: 'each', target: work.id }), expect.objectContaining({ foreach_branch: 'done', target: 'end' }),
  ]))
  expect(saved.flows.filter(flow => flow.source === foreach.id)).toHaveLength(2)
  await open()
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await page.getByRole('button', { name: `For each item · ${foreach.id}`, exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Current item variable' }).locator('..')).toContainText('current')
  await diagram.screenshot({ path: testInfo.outputPath('foreach-light.png') })
  await page.evaluate(() => window.testApp.dark(true))
  await page.setViewportSize({ width: 390, height: 844 })
  await closeProcessSettings(page)
  await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
  await page.getByRole('button', { name: `For each item · ${foreach.id}`, exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'List to process' }).locator('..')).toContainText('batches')
  await diagram.screenshot({ path: testInfo.outputPath('foreach-mobile-dark.png') })
})

test('choosing Python saves the title, bindings and program with existing input preparation', async ({ page }) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'
  value.variables = [{ name: 'source', type: 'int', nullable: false }, { name: 'result', type: 'int', nullable: false }]
  value.nodes[1].kind = 'tool_call'
  const mapping = { source: { $expr: 'data.source' } }
  value.nodes[1].config = { tool: 'synthetic_tool', input_mapping: mapping, preprocess: 'return input' }
  const writes = await definitionFixtures(page, true, 'tool_call', true, { graph: value })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' },
    privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.getByRole('button', { name: 'MCP call · work', exact: true }).click()
  await page.getByRole('textbox', { name: 'Prepare inputs (JSON mapping)', exact: true }).fill('{')
  await page.getByRole('combobox', { name: 'Processing', exact: true }).click()
  await page.getByRole('option', { name: 'Python', exact: true }).click()
  const settings = page.getByRole('dialog', { name: 'Activity settings', exact: true })
  const program = 'return {"result": source + 1}'
  await expect(settings.getByRole('textbox')).toHaveCount(2)
  await expect(settings.getByRole('checkbox')).toHaveCount(0)
  await settings.getByRole('textbox', { name: 'Title', exact: true }).fill('Increment')
  await settings.getByRole('combobox', { name: 'Input variables', exact: true }).click()
  await page.getByRole('option', { name: 'source', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('listbox')).toHaveCount(0)
  await settings.getByRole('combobox', { name: 'Output variables', exact: true }).click()
  await page.getByRole('option', { name: 'result', exact: true }).click()
  await page.keyboard.press('Escape')
  await settings.getByRole('textbox', { name: 'Python', exact: true }).fill(program)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes.find(node => node.id === 'work')).toMatchObject({
    kind: 'python', title: 'Increment', inputs: ['source'], outputs: ['result'],
    config: { dataset_code: true, code: program, input_mapping: mapping, preprocess: 'return input' },
  })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('button', { name: 'Increment · work', exact: true }).click()
  await expect(settings.getByRole('textbox', { name: 'Python', exact: true })).toHaveValue(program)
})

test('a deadline edited in the inspector is saved with its time zone', async ({ page }) => {
  const writes = await definitionFixtures(page, true, 'timer', true)
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' },
    privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.getByRole('button', { name: 'Wait for a deadline · work', exact: true }).click()
  await page.getByRole('combobox', { name: 'Deadline type', exact: true }).click()
  await page.getByRole('option', { name: 'Date and time with a time zone', exact: true }).click()
  const date = page.getByRole('textbox', { name: 'Date and time with a time zone', exact: true })
  await date.fill('2026-12-01T09:00:00+01:00')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes.find(node => node.id === 'work').config).toMatchObject({ at: '2026-12-01T09:00:00+01:00' })
  expect(writes[0].graph.nodes.find(node => node.id === 'work').config).not.toHaveProperty('delay_seconds')
})


test('decision IF preserves its model and instructions after catalogue errors, saving and reopening', async ({ page }) => {
  const writes = await definitionFixtures(page, true, 'if', true)
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'; value.variables = []
  value.nodes[1].kind = 'if'
  value.nodes[1].config = { mode: 'ai', prompt: 'Does the synthetic request match this project?' }
  value.flows[1].condition = 'decision'
  value.flows.push({ id: 'false_branch', source: 'work', target: 'end', condition: null })
  await page.route('**/api/processes/internal/definitions/invented_process', route => {
    if (route.request().method() !== 'GET') return route.fallback()
    return route.fulfill({ json: { id: 1, code: 'invented_process', title: 'Invented workflow', revision: 2,
      can_write: true, can_manage: true, lock_version: 1, archived: false, diagnostics: [], graph: value,
      owner: { kind: 'agent', id: 7, label: 'Synthetic agent', has_avatar: false }, ...writes.at(-1) } })
  })
  let unavailable = true
  await page.route('**/api/processes/internal/llm-profiles', route => route.fulfill(unavailable
    ? { status: 503, json: { detail: 'Synthetic catalogue failure' } }
    : { json: { profiles: [{ id: 45, label: 'Synthetic principal' }, { id: 46, label: 'Synthetic fallback' }],
      current_profile_id: 45, default_fallback_profile_id: 46 } }))
  const open = () => page.getByRole('button', { name: 'Decision · work', exact: true }).click()
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await open()
  const mode = page.getByRole('combobox', { name: 'Processing', exact: true })
  await expect(mode).toHaveValue('Agentic AI')
  await mode.click(); await page.getByRole('option', { name: 'Decision AI', exact: true }).click()
  await expect(page.getByText('Unable to load LLM profiles.', { exact: true })).toBeVisible()
  unavailable = false
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  const model = page.getByRole('combobox', { name: 'Primary profile', exact: true })
  await model.click(); await page.getByRole('option', { name: 'Synthetic principal', exact: true }).click()
  await page.getByRole('combobox', { name: 'Fallback profile', exact: true }).click()
  await page.getByRole('option', { name: 'Synthetic fallback', exact: true }).click()
  await mode.click(); await page.getByRole('option', { name: 'Python', exact: true }).click()
  await expect(model).toHaveCount(0)
  await mode.click(); await page.getByRole('option', { name: 'Decision AI', exact: true }).click()
  await expect(model).toHaveValue('Synthetic principal')
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes[1].config).toMatchObject({ mode: 'ai', ai_mode: 'llm',
    llm_profile: { model_field: 'decision_llm_id', profile_id: 45, fallback_profile_id: 46 },
    prompt: 'Does the synthetic request match this project?' })
  await page.setViewportSize({ width: 390, height: 844 })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ'] })
  await open()
  const inspector = page.getByRole('dialog', { name: 'Activity settings', exact: true })
  await expect(inspector.getByText('Decision AI', { exact: true })).toBeVisible()
  await expect(inspector.getByText('Synthetic principal', { exact: true })).toBeVisible()
  await mode.click()
  await expect(page.getByRole('listbox')).toHaveCount(0)
  await inspector.scrollIntoViewIfNeeded()
  await page.screenshot({ path: test.info().outputPath('simple-llm-if-mobile.png'), fullPage: true, animations: 'disabled' })
})

test('process owner options refresh on reopening after five minutes without losing the draft', async ({ page }) => {
  await page.clock.install()
  await definitionFixtures(page, true)
  let reads = 0
  await page.route('**/api/processes/internal/owner-options', route => {
    reads++
    return route.fulfill({ json: [
      { kind: 'user', id: 1, label: 'Synthetic owner', is_current_user: true },
      { kind: 'agent', id: 7, label: `Synthetic agent ${reads}`, has_avatar: false },
    ] })
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_EDIT'] })
  const picker = page.getByRole('combobox', { name: 'Owner', exact: true })
  const title = page.locator('.editor-content').getByRole('textbox', { name: 'Title', exact: true })
  await expect(picker).toBeEnabled()
  await title.fill('Synthetic unsaved draft')
  for (let opening = 0; opening < 3; opening++) {
    await picker.click()
    await expect(page.getByRole('option', { name: 'Synthetic agent 1', exact: true })).toBeVisible()
    await page.keyboard.press('Escape')
  }
  expect(reads).toBe(1)
  await page.clock.fastForward(300_001)
  await picker.click()
  await expect(page.getByRole('option', { name: 'Synthetic agent 2', exact: true })).toBeVisible()
  expect(reads).toBe(2)
  await page.keyboard.press('Escape')
  await expect(title).toHaveValue('Synthetic unsaved draft')
})

test('process owner conflicts preserve drafts and a successful transfer refreshes sharing without changing the diagram', async ({ page }) => {
  const writes = await definitionFixtures(page, true)
  let fail = true
  const original = { kind: 'agent', id: 7, label: 'Synthetic agent', has_avatar: false }
  const target = { kind: 'user', id: 1, label: 'Synthetic owner', is_current_user: true }
  let currentOwner = original, lockVersion = 1
  const transfers = [], sharingReads = []
  await page.route('**/api/processes/internal/definitions/invented_process/owner', route => {
    transfers.push(route.request().postDataJSON())
    if (fail) return route.fulfill({ status: 409, json: { detail: 'Synthetic ownership conflict' } })
    // Another editor saves content after the ownership transaction commits,
    // before the API rereads the definition for its response.
    currentOwner = target; lockVersion += 2
    const remoteGraph = graph(); remoteGraph.nodes[1].config.prompt = 'A newer synthetic saved instruction'
    return route.fulfill({ json: { id: 1, code: 'invented_process', title: 'Invented workflow', description: 'Synthetic existing description',
      revision: 2, archived: false, can_write: true, can_manage: true, lock_version: lockVersion,
      owner: currentOwner, graph: remoteGraph, xml: '<synthetic/>', diagnostics: [] } })
  })
  await page.route('**/api/processes/internal/definitions/invented_process/sharing', route => {
    sharingReads.push(lockVersion)
    return route.fulfill({ json: { lock_version: lockVersion, can_manage: true, can_write: false,
      grants: currentOwner === original ? [] : [{ ...original, can_write: true }], options: [], level: 'private', owner: currentOwner, owner_groups: [] } })
  })
  await page.route('**/api/processes/internal/definitions/invented_process', route => {
    if (route.request().method() !== 'PUT') return route.fallback()
    writes.push(route.request().postDataJSON())
    return route.fulfill({ status: 409, json: { detail: 'Synthetic graph revision changed' } })
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_EDIT'] })
  const picker = page.getByRole('combobox', { name: 'Owner', exact: true })
  const title = page.locator('.editor-content').getByRole('textbox', { name: 'Title', exact: true })
  let pendingPrivileges
  await page.route('**/api/authorize/my-privileges', route => { pendingPrivileges = route })
  await page.evaluate(() => { window.testApp.privileges.clearPrivileges(); void window.testApp.privileges.loadPrivileges() })
  await expect.poll(() => Boolean(pendingPrivileges)).toBe(true)
  await expect(picker).toBeDisabled()
  await pendingPrivileges.fulfill({ json: ['PROCESS_EDIT'] })
  await expect(picker).toBeEnabled()
  await title.fill('Unsaved synthetic title')
  await page.getByRole('textbox', { name: 'Description', exact: true }).fill('Unsaved synthetic description')
  await picker.click(); await page.getByRole('option', { name: 'Me', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: 'Synthetic ownership conflict' })).toBeVisible()
  await expect(picker).toContainText(original.label)
  await expect(title).toHaveValue('Unsaved synthetic title')
  fail = false
  await picker.click(); await page.getByRole('option', { name: 'Me', exact: true }).click()
  await expect(picker).toContainText('Me')
  await expect.poll(() => sharingReads).toContain(3)
  await expect(title).toHaveValue('Unsaved synthetic title')
  await expect(page.getByRole('textbox', { name: 'Description', exact: true })).toHaveValue('Unsaved synthetic description')
  expect(transfers).toEqual([{ kind: 'user', id: 1, expected_lock_version: 1 }, { kind: 'user', id: 1, expected_lock_version: 1 }])
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  await expect(page.getByRole('alert').filter({ hasText: 'Synthetic graph revision changed' })).toBeVisible()
  await expect(title).toHaveValue('Unsaved synthetic title')
  expect(writes[0]).toMatchObject({ title: 'Unsaved synthetic title', description: 'Unsaved synthetic description', expected_revision: 1 })
  expect(writes[0].graph.nodes.map(node => ({ id: node.id, config: node.config }))).toEqual(graph().nodes.map(node => ({ id: node.id, config: node.config })))
})

for (const width of [1440, 390]) {
test(`process history paginates saved revisions and retries without losing the editing draft at ${width}px`, async ({ page }) => {
  await page.setViewportSize({ width, height: 1000 })
  const writes = await definitionFixtures(page, true, 'task', false, {}, 76)
  const requests = []
  let rejectNextPage = true
  let rejectNextRevision = true
  await page.route('**/api/processes/internal/definitions/invented_process/history/11', async route => {
    if (rejectNextRevision) {
      rejectNextRevision = false
      return route.fulfill({ status: 503, json: { detail: 'Synthetic revision unavailable' } })
    }
    return route.fulfill({ json: { detail: { content: '<synthetic-saved-revision/>' } } })
  })
  const savedGraph = graph()
  savedGraph.nodes[1].title = 'Previous synthetic activity'
  await jsonRoute(page, '**/api/processes/internal/validate', { graph: savedGraph, xml: '<synthetic-saved-revision/>' })
  await page.route('**/api/processes/internal/definitions/invented_process/history?**', async route => {
    const url = new URL(route.request().url())
    const pageNumber = Number(url.searchParams.get('page')), pageSize = Number(url.searchParams.get('page_size'))
    requests.push({ page: pageNumber, pageSize })
    if (pageNumber === 2 && rejectNextPage) {
      rejectNextPage = false
      return route.fulfill({ status: 503, json: { detail: 'Synthetic history unavailable' } })
    }
    const start = (pageNumber - 1) * pageSize
    return route.fulfill({ json: {
      items: Array.from({ length: Math.min(pageSize, 75 - start) }, (_, index) => ({
        revision: start + index + 1, author_agent_id: 7, created_at: new Date(Date.UTC(2026, 0, start + index + 1, 12)).toISOString(),
      })), total: 75, has_more: start + pageSize < 75,
    } })
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  const title = page.getByRole('textbox', { name: 'Title', exact: true })
  await title.fill('Unsaved synthetic process title')
  expect(requests).toEqual([])
  await page.getByText('Process history', { exact: true }).click()
  const history = page.getByLabel('Process history', { exact: true })
  await expect(history.getByRole('row')).toHaveCount(50)
  expect(requests).toEqual([{ page: 1, pageSize: 50 }])
  await history.getByRole('combobox').click()
  await page.getByRole('option', { name: '10', exact: true }).click()
  await expect(history.getByText('1–10 of 75', { exact: true })).toBeVisible()
  await expect(history.getByRole('row')).toHaveCount(10)
  await history.getByRole('button', { name: 'Next page', exact: true }).click()
  const error = page.getByRole('alert').filter({ hasText: 'Unable to complete this action' })
  await expect(error).toBeVisible()
  await expect(title).toHaveValue('Unsaved synthetic process title')
  await error.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(history.getByText('11–20 of 75', { exact: true })).toBeVisible()
  await expect(history.getByRole('button', { name: /Jan 11, 2026/ })).toBeVisible()
  await expect(error).toHaveCount(0)
  expect(requests.slice(-2)).toEqual([{ page: 2, pageSize: 10 }, { page: 2, pageSize: 10 }])
  const comparison = page.getByRole('region', { name: 'Revision diagram', exact: true })
  await expect(comparison).toContainText('Select a revision')
  const inspect = history.getByRole('button', { name: /Jan 11, 2026/ })
  if (width === 1440) await inspect.click()
  else { await inspect.focus(); await page.keyboard.press('Enter') }
  await expect(comparison.getByRole('alert')).toBeVisible()
  await comparison.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(comparison.getByRole('button', { name: 'Previous synthetic activity · work', exact: true })).toBeVisible()
  await expect(inspect).toHaveAttribute('aria-pressed', 'true')
  await expect(comparison.getByRole('alert')).toHaveCount(0)
  await page.locator('.history-workspace').screenshot({ path: test.info().outputPath('process-history-comparison.png'), animations: 'disabled' })
  await history.getByRole('button', { name: 'Previous page', exact: true }).click()
  await expect(history.getByText('1–10 of 75', { exact: true })).toBeVisible()
  await expect(title).toHaveValue('Unsaved synthetic process title')
  expect(writes).toEqual([])
})
}

test('saved process states require confirmation, preserve drafts on failure and keep mutations separate from inspection', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 1000 })
  await definitionFixtures(page, true, 'task', false, {}, 3)
  let entries = [2, 1].map(revision => ({ revision, author_agent_id: 7, created_at: `2026-01-0${revision}T12:00:00Z` }))
  const deletes = [], restores = [], inspections = []
  let failDelete = true
  await page.route('**/api/processes/internal/definitions/invented_process/history?**', route => {
    expect(new URL(route.request().url()).searchParams.get('exclude_current')).toBe('true')
    return route.fulfill({ json: { items: entries, total: entries.length, has_more: false } })
  })
  await page.route('**/api/processes/internal/definitions/invented_process/history/2', route => {
    if (route.request().method() === 'GET') {
      inspections.push(2)
      return route.fulfill({ json: { detail: { content: '<synthetic-history/>' } } })
    }
    expect(route.request().method()).toBe('DELETE')
    deletes.push(2)
    if (failDelete) {
      failDelete = false
      return route.fulfill({ status: 503, json: { detail: 'Synthetic deletion unavailable' } })
    }
    entries = entries.filter(entry => entry.revision !== 2)
    return route.fulfill({ status: 204 })
  })
  const historical = graph()
  historical.nodes[1].title = 'Historical synthetic activity'
  await jsonRoute(page, '**/api/processes/internal/validate', { graph: historical, xml: '<synthetic-history/>' })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  const saved = await page.evaluate(async () => (await fetch('/api/processes/internal/definitions/invented_process')).json())
  await page.route('**/api/processes/internal/definitions/invented_process/restore', route => {
    const payload = route.request().postDataJSON()
    restores.push(payload)
    if (!payload.confirm_call_impact) return route.fulfill({ status: 409, json: { detail: {
      code: 'process_call_impact', review: 'a'.repeat(64), truncated: false,
      callers: [{ code: 'synthetic_caller', title: 'Synthetic caller', node: 'Use the result', reason: 'Incompatible output variable result' }],
    } } })
    entries = [{ revision: 3, author_agent_id: 7, created_at: '2026-01-03T12:00:00Z' }, ...entries]
    return route.fulfill({ json: { ...saved, revision: 4, graph: historical } })
  })
  const title = page.getByRole('textbox', { name: 'Title', exact: true })
  await title.fill('Unsaved synthetic history draft')
  await page.getByText('Process history', { exact: true }).click()
  const history = page.getByLabel('Process history', { exact: true })
  const state = history.getByRole('button', { name: /Jan 2, 2026/ })
  const comparison = page.getByRole('region', { name: 'Revision diagram', exact: true })
  await state.click()
  await expect(comparison.getByRole('button', { name: 'Historical synthetic activity · work', exact: true })).toBeVisible()
  const restore = state.getByRole('button', { name: 'Return to this state', exact: true })
  await restore.focus(); await page.keyboard.press('Enter')
  const restoreDialog = page.getByRole('dialog', { name: 'Return to this state', exact: true }).and(page.locator('[aria-modal="true"]'))
  await expect(restoreDialog).toContainText('Unsaved changes will be lost.')
  await expect(restoreDialog).toContainText('Existing history and runs will be preserved.')
  expect(restores).toEqual([])
  expect(inspections).toEqual([2])
  await restoreDialog.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(title).toHaveValue('Unsaved synthetic history draft')
  const remove = state.getByRole('button', { name: 'Delete this saved state', exact: true })
  const deleteDialog = page.getByRole('dialog', { name: 'Delete this saved state', exact: true })
  await remove.click()
  await expect(deleteDialog).toContainText('permanently deleted')
  expect(deletes).toEqual([])
  await deleteDialog.getByRole('button', { name: 'Close window', exact: true }).click()
  await remove.click()
  await deleteDialog.getByRole('button', { name: 'Delete this saved state', exact: true }).click()
  const error = page.getByRole('alert').filter({ hasText: 'Unable to complete this action' })
  await expect(error).toBeVisible()
  await expect(title).toHaveValue('Unsaved synthetic history draft')
  await expect(state).toBeVisible()
  await error.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect(error).toHaveCount(0)
  await remove.click()
  await deleteDialog.getByRole('button', { name: 'Delete this saved state', exact: true }).click()
  await expect(state).toHaveCount(0)
  await expect(comparison).toContainText('Select a revision')
  await expect(title).toHaveValue('Unsaved synthetic history draft')
  expect(deletes).toEqual([2, 2])
  expect(inspections).toEqual([2])
  const first = history.getByRole('button', { name: /Jan 1, 2026/ })
  await first.getByRole('button', { name: 'Return to this state', exact: true }).click()
  await restoreDialog.screenshot({ path: test.info().outputPath('confirm-process-state-restore.png'), animations: 'disabled' })
  await restoreDialog.getByRole('button', { name: 'Return to this state', exact: true }).click()
  await expect(restoreDialog).toContainText('Synthetic caller › Use the result')
  await restoreDialog.getByRole('button', { name: 'Cancel', exact: true }).click()
  await expect(title).toHaveValue('Unsaved synthetic history draft')
  await first.getByRole('button', { name: 'Return to this state', exact: true }).click()
  await restoreDialog.getByRole('button', { name: 'Return to this state', exact: true }).click()
  await expect(restoreDialog).toContainText('Synthetic caller › Use the result')
  await restoreDialog.getByRole('button', { name: 'Return to this state', exact: true }).click()
  await expect(title).toHaveValue('Invented workflow')
  expect(restores).toEqual([
    { revision: 1, expected_revision: 3 }, { revision: 1, expected_revision: 3 },
    { revision: 1, expected_revision: 3, confirm_call_impact: 'a'.repeat(64) },
  ])
})

test('decision CASE saves the question, selected data and distinct choices without rewiring', async ({ page }) => {
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'
  value.variables = [{ name: 'amount', type: 'int', nullable: false }]
  value.nodes[1] = { ...value.nodes[1], kind: 'if', title: 'Classify', config: { case_when: ['f2', 'medium'] },
    exclusive_gateway: { default_flow: 'other' } }
  for (const [id, y] of [['medium', 310], ['other', 520]]) {
    value.nodes.push({ id: id + 'End', kind: 'end', title: id, config: {}, body: null, x: 620, y })
    value.flows.push({ id, source: 'work', target: id + 'End', condition: null })
  }
  const writes = await definitionFixtures(page, true, 'if', true, { graph: value })
  await jsonRoute(page, '**/api/processes/internal/llm-profiles', {
    profiles: [], current_profile_id: null, default_fallback_profile_id: null,
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
  })
  const gate = page.getByRole('button', { name: 'Classify · work', exact: true })
  await gate.click()
  await page.getByRole('combobox', { name: 'Processing', exact: true }).click()
  await page.getByRole('option', { name: 'Decision AI', exact: true }).click()
  await page.getByLabel('Task instructions', { exact: true }).fill('Classify the amount')
  await page.getByRole('dialog', { name: 'Activity settings' }).getByRole('combobox', { name: 'Input variables' }).click()
  await page.getByRole('option', { name: 'amount' }).click()
  await page.keyboard.press('Escape')
  const criteria = page.getByRole('textbox', { name: /When to choose/ })
  await criteria.first().fill('Above twenty')
  // Keep typing while the previously dismissed variable menu would refocus.
  await criteria.last().pressSequentially('Ten to twenty', { delay: 25 })
  await expect(criteria.last()).toBeFocused()
  await expect(criteria.last()).toHaveValue('Ten to twenty')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  const saved = writes[0].graph
  expect(saved.nodes.find(node => node.id === 'work')).toMatchObject({ inputs: ['amount'],
    config: { ai_mode: 'llm', prompt: expect.stringContaining('Classify the amount'),
      llm_profile: { model_field: 'decision_llm_id' }, case_when: ['f2', 'medium'] } })
  expect(saved.flows.slice(1)).toMatchObject([{ id: 'f2', condition: 'Above twenty' },
    { id: 'medium', condition: 'Ten to twenty' }, { id: 'other', condition: null }])
  await expect(page.getByText('Ten to twenty', { exact: true })).toBeVisible()
  await gate.click()
  await expect(criteria.last()).toHaveValue('Ten to twenty')
})

for (const initialMode of ['ai', null]) {
test(`binary IF preserves its processing when moved to a human lane (${initialMode ?? 'historical expression'})`, async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1400 })
  const writes = await definitionFixtures(page, true)
  await jsonRoute(page, '**/api/processes/internal/llm-profiles', {
    profiles: [], current_profile_id: null, default_fallback_profile_id: null,
  })
  const value = graph()
  value.schema_version = 'galaris.bpmn/v2'; value.variables = []
  value.actors = [{ id: 'executor', name: 'Executor', kind: 'agent', agent_id: 7, user_id: null },
    { id: 'reviewer', name: 'Reviewer', kind: 'human', agent_id: null, user_id: 11 }]
  value.nodes[1] = { ...value.nodes[1], kind: 'if', title: 'Check project', config: { actor: 'executor', ...(initialMode ? { mode: initialMode } : {}), prompt: 'Check the project name.' } }
  value.nodes.push({ id: 'declined', kind: 'end', title: '', config: {}, body: null, x: 780, y: 300 })
  value.flows[1].condition = initialMode ? 'decision' : 'input.ready'; value.flows.push({ id: 'no', source: 'work', target: 'declined', condition: null })
  await page.route('**/api/processes/internal/definitions/invented_process', async route => {
    const saving = route.request().method() === 'PUT', update = saving ? route.request().postDataJSON() : {}
    if (saving) writes.push(update)
    await route.fulfill({ json: { id: 1, code: 'invented_process', title: 'Synthetic decision', revision: saving ? 2 : 1,
      archived: false, can_write: true, graph: value, xml: '<synthetic/>', diagnostics: [], ...update } })
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await expect(page.getByRole('button', { name: 'Yes output of Check project', exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'No output of Check project', exact: true })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('binary-if-diagram.png'), fullPage: true, animations: 'disabled' })
  for (const [branch, destination] of [['Yes', 'End · declined'], ['No', 'End · end']]) {
    await page.getByRole('button', { name: `${branch} output of Check project`, exact: true })
      .dragTo(page.getByRole('button', { name: destination, exact: true }))
  }
  const activity = page.getByRole('button', { name: 'Check project · work', exact: true })
  await activity.click()
  const mode = page.getByRole('combobox', { name: 'Processing', exact: true })
  await mode.click(); await page.getByRole('option', { name: 'Python', exact: true }).click()
  const code = page.getByRole('textbox', { name: 'Python program', exact: true })
  await code.fill('return variable_2 != "pas mon projet"')
  await mode.click(); await page.getByRole('option', { name: 'Decision AI', exact: true }).click()
  await expect(page.getByLabel('Task instructions', { exact: true })).toHaveText('Check the project name.')
  await mode.click(); await page.getByRole('option', { name: 'Python', exact: true }).click()
  await expect(code).toHaveValue('return variable_2 != "pas mon projet"')
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes.find(node => node.id === 'work').config).toMatchObject({ mode: 'code', code: 'return variable_2 != "pas mon projet"' })
  expect(writes[0].graph.flows.filter(flow => flow.source === 'work')).toEqual([
    { id: 'f2', source: 'work', target: 'declined', condition: 'decision' },
    { id: 'no', source: 'work', target: 'end', condition: null },
  ])
  expect(writes[0].graph.nodes.find(node => node.id === 'work').config).not.toHaveProperty('actor')
})
}

test('typed work_items preserve their settings across all six processing modes', async ({ page }) => {
  const writes = await definitionFixtures(page, true, 'task', true)
  await jsonRoute(page, '**/api/processes/internal/llm-profiles', {
    profiles: [{ id: 45, label: 'Synthetic current profile' }, { id: 46, label: 'Synthetic explicit profile' }],
    current_profile_id: 45, default_fallback_profile_id: 46,
  })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.getByRole('button', { name: 'Add an actor', exact: true }).click()
  await page.getByRole('combobox', { name: 'Actor type', exact: true }).click()
  await page.getByRole('option', { name: 'Human', exact: true }).click()
  await page.getByRole('textbox', { name: 'Role name', exact: true }).fill('Synthetic reviewer')
  await page.getByRole('combobox', { name: 'Assigned human', exact: true }).click()
  await page.getByRole('option', { name: 'Synthetic human', exact: true }).click()
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  const mode = page.getByRole('combobox', { name: 'Processing', exact: true })
  await mode.click(); await page.getByRole('option', { name: 'Python', exact: true }).click()
  const code = page.getByRole('textbox', { name: 'Python', exact: true })
  await expect(code).toHaveValue(/# Example:/)
  await code.fill('return {"variable_1": variable_1 + 1}')
  await mode.press('Enter')
  await page.getByRole('option', { name: 'Agentic AI', exact: true }).press('Enter')
  await expect(page.getByLabel('Task instructions', { exact: true })).toHaveText('Prepare an invented result')
  await mode.click(); await page.getByRole('option', { name: 'AI LLM call', exact: true }).click()
  const model = page.getByRole('combobox', { name: 'Primary profile', exact: true })
  await model.click()
  await page.getByRole('option', { name: 'Synthetic explicit profile', exact: true }).click()
  await page.getByRole('combobox', { name: 'Text tier', exact: true }).click()
  await page.getByRole('option', { name: 'Text low', exact: true }).click()
  await page.getByRole('combobox', { name: 'Responsible actor', exact: true }).click()
  await page.getByRole('option', { name: 'Synthetic reviewer', exact: true }).click()
  await expect(mode).toHaveValue('AI LLM call')
  await mode.click(); await page.getByRole('option', { name: 'Human', exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Responsible actor', exact: true })).toHaveValue('Synthetic reviewer')
  await expect(page.getByLabel('Task instructions', { exact: true })).toHaveText('Prepare an invented result')
  await mode.click(); await page.getByRole('option', { name: 'MCP call', exact: true }).click()
  await expect(page.getByRole('combobox', { name: 'Responsible actor', exact: true })).toHaveCount(0)
  const tool = page.getByRole('textbox', { name: 'Declared MCP operation', exact: true })
  await tool.fill('synthetic_lookup')
  await page.getByRole('textbox', { name: 'Tool arguments (JSON)', exact: true }).fill('{"sample": 1}')
  await mode.click(); await page.getByRole('option', { name: 'API call', exact: true }).click()
  await page.getByRole('textbox', { name: 'REST request (JSON)', exact: true }).fill('{')
  await mode.click(); await page.getByRole('option', { name: 'MCP call', exact: true }).click()
  await expect(tool).toHaveValue('synthetic_lookup')
  await expect(page.getByRole('textbox', { name: 'Tool arguments (JSON)', exact: true })).toHaveValue('{"sample": 1}')
  await mode.click(); await page.getByRole('option', { name: 'AI LLM call', exact: true }).click()
  await expect(model).toHaveValue('Synthetic explicit profile')
  await page.getByRole('combobox', { name: 'Responsible actor', exact: true }).click()
  await page.getByRole('option', { name: 'Synthetic reviewer', exact: true }).click()
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.nodes.find(node => node.id === 'work')).toMatchObject({ kind: 'task', config: { ai_mode: 'llm',
    llm_profile: { model_field: 'text_low_llm_id', profile_id: 46, fallback_profile_id: null },
    actor: writes[0].graph.actors.find(actor => actor.kind === 'human').id } })
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await expect(mode).toHaveValue('AI LLM call')
  await expect(model).toHaveValue('Synthetic explicit profile')
  await mode.click(); await page.getByRole('option', { name: 'Python', exact: true }).click()
  await expect(code).toHaveValue('return {"variable_1": variable_1 + 1}')
  await page.getByRole('dialog').screenshot({ path: test.info().outputPath('dataset-code-work.png'), animations: 'disabled' })
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(2)
  expect(writes[1].graph.nodes.find(node => node.id === 'work')).toMatchObject({ kind: 'python', config: { dataset_code: true, prompt: 'Prepare an invented result', code: 'return {"variable_1": variable_1 + 1}' } })
})

test('process variables preserve defaults and invalid drafts through activity reopening', async ({ page }) => {
  const writes = await definitionFixtures(page, true, 'task', true)
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  const outputs = page.getByRole('region', { name: 'Process variables', exact: true })
  await outputs.getByRole('button', { name: 'Add a variable', exact: true }).click()
  await outputs.getByRole('textbox', { name: 'Name', exact: true }).fill('accepted')
  await outputs.getByRole('combobox', { name: 'Type', exact: true }).click()
  await page.getByRole('option', { name: 'Boolean', exact: true }).click()
  await outputs.getByRole('switch', { name: 'Nullable', exact: true }).uncheck()
  const value = outputs.getByRole('textbox', { name: 'Default value', exact: true })
  await value.fill('{')
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await closeProcessSettings(page, true)
  await expect(value).toHaveValue('{')
  await saveDiagram(page)
  await expect(page.getByRole('alert').filter({ has: page.getByRole('button', { name: 'Retry', exact: true }) })).toBeVisible()
  expect(writes).toHaveLength(0)
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await closeProcessSettings(page, true)
  await value.fill('false')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.variables).toEqual([
    { name: 'accepted', type: 'bool', nullable: false, default: { type: 'bool', value: false } },
  ])
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await closeProcessSettings(page, true)
  await expect(value).toHaveValue('false')
  await expect(outputs.getByRole('switch', { name: 'Nullable', exact: true })).not.toBeChecked()
  await outputs.screenshot({ path: test.info().outputPath('process-variables.png'), animations: 'disabled' })
  await value.fill('')
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await closeProcessSettings(page, true)
  await expect(value).toHaveValue('')
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(2)
  expect(writes[1].graph.variables).toEqual([
    { name: 'accepted', type: 'bool', nullable: false },
  ])
})

test('process and step variable bindings can be edited from either side and survive saving and renaming', async ({ page }) => {
  const variables = [{ name: 'source', type: 'string', nullable: true }, { name: 'accepted', type: 'bool', nullable: true }]
  const writes = await definitionFixtures(page, true, 'task', true, { variables })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  const registry = page.getByRole('region', { name: 'Process variables', exact: true })
  async function closeOptions() { await page.keyboard.press('Escape'); await expect(page.getByRole('listbox')).toHaveCount(0) }
  await registry.getByRole('combobox', { name: 'Input uses of source', exact: true }).click()
  await expect(page.getByRole('option', { name: 'End · end', exact: true })).toHaveCount(0)
  await expect(page.getByRole('option', { name: 'Process', exact: true })).toHaveCount(0)
  await page.getByRole('option', { name: 'Start · start', exact: true }).click()
  await closeOptions()
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  const inspector = page.getByRole('dialog', { name: 'Activity settings', exact: true })
  await inspector.getByRole('combobox', { name: 'Input variables', exact: true }).click()
  await page.getByRole('option', { name: 'source', exact: true }).click()
  await closeOptions()
  await inspector.getByRole('combobox', { name: 'Output variables', exact: true }).click()
  await page.getByRole('option', { name: 'accepted', exact: true }).click()
  await closeOptions()
  await closeProcessSettings(page, true)
  await expect(registry.getByRole('combobox', { name: 'Input uses of source', exact: true }).locator('..')).toContainText('Task · work')
  await registry.getByRole('combobox', { name: 'Output uses of accepted', exact: true }).click()
  await expect(page.getByRole('option', { name: 'Start · start', exact: true })).toHaveCount(0)
  await expect(page.getByRole('option', { name: 'Process', exact: true })).toHaveCount(0)
  await page.getByRole('option', { name: 'End · end', exact: true }).click()
  await closeOptions()
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.outputs).toBeUndefined()
  expect(writes[0].graph.nodes.find(node => node.id === 'end').outputs).toEqual(['accepted'])
  expect(writes[0].graph.inputs).toBeUndefined()
  expect(writes[0].graph.nodes.find(node => node.id === 'start').inputs).toEqual(['source'])
  expect(writes[0].graph.nodes.find(node => node.id === 'work')).toMatchObject({ inputs: ['source'], outputs: ['accepted'] })
  await registry.getByRole('textbox', { name: 'Name', exact: true }).first().fill('accepted')
  await saveDiagram(page)
  await expect(page.getByRole('alert').filter({ has: page.getByRole('button', { name: 'Retry', exact: true }) })).toBeVisible()
  expect(writes).toHaveLength(1)
  await registry.getByRole('textbox', { name: 'Name', exact: true }).first().fill('renamed')
  await page.getByRole('button', { name: 'Start · start', exact: true }).click()
  await expect(inspector.getByRole('combobox', { name: 'Output variables', exact: true })).toHaveCount(0)
  await inspector.getByRole('combobox', { name: 'Input variables', exact: true }).click()
  await page.getByRole('option', { name: 'renamed', exact: true }).click()
  await closeOptions()
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(2)
  expect(writes[1].graph.inputs).toBeUndefined()
  expect(writes[1].graph.nodes.find(node => node.id === 'work').inputs).toEqual(['renamed'])
  expect(writes[1].graph.nodes.find(node => node.id === 'work').outputs).toEqual(['accepted'])
  expect(writes[1].graph.nodes.find(node => node.id === 'start').inputs).toEqual([])
  expect(writes[1].graph.nodes.find(node => node.id === 'start').outputs ?? []).toEqual([])
  expect(writes[1].graph.variables).toEqual([{ ...variables[0], name: 'renamed' }, variables[1]])
  await page.screenshot({ path: test.info().outputPath('process-variable-bindings-light.png'), fullPage: true, animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await registry.screenshot({ path: test.info().outputPath('process-variable-bindings-dark.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await registry.screenshot({ path: test.info().outputPath('process-variable-bindings-mobile.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 1440, height: 1000 })
  await registry.getByRole('button', { name: 'Remove variable renamed', exact: true }).click()
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(3)
  expect(writes[2].graph.inputs).toBeUndefined()
  expect(writes[2].graph.nodes.find(node => node.id === 'work').inputs).toEqual([])
  expect(writes[2].graph.nodes.find(node => node.id === 'start').outputs ?? []).toEqual([])
  expect(writes[2].graph.outputs).toBeUndefined()
  expect(writes[2].graph.nodes.find(node => node.id === 'end').outputs).toEqual(['accepted'])
})

test('control nodes only expose their permitted variable directions in both editors', async ({ page }) => {
  const variables = [{ name: 'source', type: 'string', nullable: true }]
  await mount(page, 'app/process/components/ProcessVariableBindings.vue', { props: { variables, kind: 'start' } })
  for (const kind of ['start', 'if', 'end']) {
    await page.evaluate(kind => window.testApp.setProps({ kind }), kind)
    const allowed = kind === 'end' ? 'Output variables' : 'Input variables'
    const forbidden = kind === 'end' ? 'Input variables' : 'Output variables'
    await expect(page.getByRole('combobox', { name: forbidden, exact: true })).toHaveCount(0)
    await page.getByRole('combobox', { name: allowed, exact: true }).click()
    await page.getByRole('option', { name: 'source', exact: true }).click()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('listbox')).toHaveCount(0)
  }
  const value = graph()
  value.variables = variables
  value.nodes.push({ ...value.nodes[1], id: 'check', kind: 'if' })
  await mount(page, 'app/process/components/ProcessVariableUsage.vue', { props: { graph: value, name: 'source' } })
  await page.getByRole('combobox', { name: 'Input uses of source', exact: true }).click()
  await expect(page.getByRole('option', { name: 'End · end', exact: true })).toHaveCount(0)
  await expect(page.getByRole('option', { name: 'Process', exact: true })).toHaveCount(0)
  await expect(page.getByRole('option', { name: 'Decision · check', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')
  await expect(page.getByRole('listbox')).toHaveCount(0)
  await page.getByRole('combobox', { name: 'Output uses of source', exact: true }).click()
  await expect(page.getByRole('option', { name: 'Start · start', exact: true })).toHaveCount(0)
  await expect(page.getByRole('option', { name: 'Decision · check', exact: true })).toHaveCount(0)
  await page.getByRole('option', { name: 'End · end', exact: true }).click()
  await page.keyboard.press('Escape')
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:graph').at(-1)?.value.nodes.find(node => node.id === 'end').outputs)).toEqual(['source'])
})

test('run variables distinguish missing and null values and refresh from the selected run data', async ({ page }, testInfo) => {
  const variables = [
    { name: 'count', type: 'int', nullable: false },
    { name: 'accepted', type: 'bool', nullable: false },
    { name: 'note', type: 'string', nullable: true },
    { name: 'details', type: 'object', nullable: false },
    { name: 'description', type: 'string', nullable: false },
    { name: 'later', type: 'object', nullable: false },
  ]
  const data = { count: { type: 'int', value: 0 }, accepted: { type: 'bool', value: false }, note: { type: 'string', value: null },
    description: { type: 'string', value: '' }, details: { type: 'object', value: {
      status: { type: 'string', value: 'ready' }, flags: { type: 'array', value: [{ type: 'bool', value: false }, { type: 'int', value: 0 }] },
    } } }
  await page.route('**/api/processes/internal/runs/synthetic-variable-run/variables/history?**', route => route.fulfill({ json: {
    before: null, items: [{ id: 2, origin: 'run', at: '2026-01-02T03:04:05Z', previous: { type: 'int', value: 0 },
      value: { type: 'int', value: 42 }, node_key: 'synthetic-step', title: 'Synthetic calculation', body_path: [], iteration: 2,
      occurrence_id: 'synthetic-occurrence' }],
  } }))
  await mount(page, 'app/process/components/ProcessRunVariables.vue', { props: { variables, data, runId: 'synthetic-variable-run' } })
  const card = name => page.locator('.run-variable').filter({ has: page.getByText(name, { exact: true }) })
  await expect(card('later')).toContainText('Not set')
  await expect(card('count')).toContainText('0')
  await expect(card('accepted')).toContainText('false')
  await expect(card('note')).toContainText('null')
  await expect(card('description')).toContainText('""')
  await page.getByRole('button', { name: 'details', exact: true }).click()
  await expect(page.getByRole('dialog')).toContainText(JSON.stringify({ status: 'ready', flags: [false, 0] }, null, 2))
  await page.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await page.screenshot({ path: test.info().outputPath('run-variables-light.png'), fullPage: true })
  await page.evaluate(({ variables }) => window.testApp.setProps({ variables, data: { count: { type: 'int', value: 42 } } }), { variables })
  await expect(card('count')).toContainText('42')
  await expect(card('note')).toContainText('Not set')
  await page.evaluate(() => window.testApp.dark(true))
  await page.screenshot({ path: test.info().outputPath('run-variables-dark.png'), fullPage: true })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.screenshot({ path: test.info().outputPath('run-variables-mobile.png'), fullPage: true })
  await page.getByRole('button', { name: 'History of count', exact: true }).click()
  const history = page.getByRole('dialog', { name: 'History of count', exact: true })
  await expect(history.getByText('Synthetic calculation', { exact: true })).toBeVisible()
  await expect(history.getByText('Iteration 3', { exact: false })).toBeVisible()
  await expect(history.getByText('42', { exact: true })).toBeVisible()
  await history.screenshot({ path: testInfo.outputPath('variable-history-mobile-dark.png'), animations: 'disabled' })
  await history.getByRole('button', { name: 'Open the step' }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.some(event => event.name === 'openStep'))).toBe(true)
})

test('direct input editing preserves a draft and its original revision after a concurrent refresh', async ({ page }) => {
  const requests = []
  await page.route('**/api/processes/internal/runs/synthetic-input-run/inputs', route => {
    requests.push(route.request().postDataJSON())
    return route.fulfill({ status: 409, json: { detail: 'Synthetic concurrent update' } })
  })
  await mount(page, 'app/process/components/ProcessInputEditor.vue', { props: {
    runId: 'synthetic-input-run', variable: { name: 'birth', label: 'Beneficiary birth date', type: 'date', nullable: false },
    value: undefined, revision: 1,
  } })
  await page.getByLabel('Beneficiary birth date', { exact: true }).fill('2000-02-29')
  await page.screenshot({ path: test.info().outputPath('input-editor-light.png'), fullPage: true, animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await page.screenshot({ path: test.info().outputPath('input-editor-dark.png'), fullPage: true, animations: 'disabled' })
  await page.evaluate(() => window.testApp.setProps({ revision: 2, value: { type: 'date', value: '2001-03-01' } }))
  await page.getByRole('button', { name: 'Save input', exact: true }).click()
  await expect(page.getByRole('alert')).toContainText('Unable to save')
  await expect(page.getByLabel('Beneficiary birth date', { exact: true })).toHaveValue('2000-02-29')
  expect(requests).toEqual([{ values: { birth: '2000-02-29' }, expected_revision: 1, start: false }])
})

test('direct input editing uploads the selected file without inventing a resource URI', async ({ page }) => {
  let uploaded = ''
  await page.route('**/api/processes/internal/runs/synthetic-input-run/inputs/scan/file?**', route => {
    uploaded = route.request().postDataBuffer().toString()
    expect(new URL(route.request().url()).searchParams.get('expected_revision')).toBe('3')
    return route.fulfill({ json: {} })
  })
  await mount(page, 'app/process/components/ProcessInputEditor.vue', { props: {
    runId: 'synthetic-input-run', variable: { name: 'scan', type: 'File', nullable: false, mime_type: 'application/pdf' }, revision: 3,
  } })
  const chooser = page.waitForEvent('filechooser')
  await page.getByRole('button', { name: 'Choose a file' }).click()
  await (await chooser).setFiles({ name: 'Synthetic.pdf', mimeType: 'application/pdf', buffer: Buffer.from('Synthetic upload bytes') })
  await page.getByRole('button', { name: 'Save input', exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.events.some(event => event.name === 'saved'))).toBe(true)
  expect(uploaded).toContain('Synthetic.pdf')
  expect(uploaded).toContain('Synthetic upload bytes')
})

test('choosing an internal file replaces a pending local process input with its URI', async ({ page }) => {
  const uri = 'file://00000000-0000-4000-8000-000000000008'
  await jsonRoute(page, '**/api/file-share/browser/schemes?*', [{ scheme: 'file', label: 'Managed files', capabilities: ['list'], native: true }])
  await jsonRoute(page, '**/api/file-share/browser/entries?*', {
    entries: [{ uri, name: 'Input.txt', media_type: 'text/plain', size: 12, is_collection: false, capabilities: ['read'] }],
    next_cursor: null, truncated: false,
  })
  await page.route('**/api/file-share/browser/thumbnail?*', route => route.fulfill({ status: 404 }))
  const requests = []
  await page.route('**/api/processes/internal/runs/synthetic-input-run/inputs', route => {
    requests.push(route.request().postDataJSON())
    return route.fulfill({ json: {} })
  })
  await mount(page, 'app/process/components/ProcessInputEditor.vue', { props: {
    runId: 'synthetic-input-run', variable: { name: 'scan', type: 'File' }, revision: 3, agentId: 7,
  } })
  await page.locator('input[type=file]').setInputFiles({ name: 'Original.txt', mimeType: 'text/plain', buffer: Buffer.from('Original') })
  await expect(page.getByRole('button', { name: 'Remove Original.txt' })).toBeVisible()
  await page.getByRole('button', { name: 'Add an internal attachment' }).click()
  await page.getByRole('button', { name: 'Managed files', exact: true }).click()
  await page.getByRole('button', { name: 'Select Input.txt' }).click()
  await page.getByRole('button', { name: 'Select', exact: true }).click()
  await page.getByRole('button', { name: 'Save input' }).click()
  await expect.poll(() => requests).toEqual([{ values: { scan: uri }, expected_revision: 3, start: false }])
})

for (const width of [390, 1440]) {
test(`waiting run accepts only the selected start's inputs and starts the same run (${width}px)`, async ({ page }) => {
  await page.setViewportSize({ width, height: 1000 })
  const value = { schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn', variables: [
    { name: 'contact', label: 'Contact name', type: 'string', nullable: false },
    { name: 'birth', label: 'Beneficiary birth date', description: 'The beneficiary’s date, not the requester’s.', type: 'date', nullable: false },
  ], nodes: [
    { id: 'start', kind: 'start', title: 'New contact', config: {}, inputs: ['contact'], x: 0, y: 0, body: null },
    { id: 'resume', kind: 'start', title: 'Reopen a case', config: {}, inputs: ['birth'], x: 0, y: 120, body: null },
    { id: 'end', kind: 'end', title: '', config: {}, x: 250, y: 0, body: null },
  ], flows: [
    { id: 'done', source: 'start', target: 'end', condition: null },
    { id: 'reopened', source: 'resume', target: 'end', condition: null },
  ] }
  const run = { id: 'synthetic-input-run', status: 'waiting', graph: value, definition_revision: 1, can_control: true,
    node_statuses: {}, data: {}, files: [], data_revision: 1, paused: false, breakpoints: [],
    output: null, error: null, parent_run_id: null, nodes: [], total: 0, event_cursor: 0, events: [], duration_seconds: null,
    operational: { phase: 'waiting', last_activity_at: '2026-01-01T12:00:00Z', progress: { occurrences: 0, completed: 0, active: 0, ready: 0, failed: 0, cancelled: 0 },
      activities: [], activities_truncated: false, blocker: null, available_actions: ['cancel'],
      input_preparation: { status: 'collecting', missing: ['birth'], names: ['birth'], issues: {}, question: 'Provide the beneficiary birth date.' } } }
  await page.route('**/api/processes/internal/runs/synthetic-input-run?**', route => route.fulfill({ json: run }))
  const accounting = { calls: 0, cost: 0, inference_cost: 0, tokens: 0, estimated_calls: 0 }
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-input-run/metrics', { direct: accounting, inclusive: accounting, nodes: {}, work_items: {}, partial: false })
  const writes = []
  await page.route('**/api/processes/internal/runs/synthetic-input-run/inputs', route => {
    const body = route.request().postDataJSON(); writes.push(body)
    if (body.start) { run.status = 'queued'; run.operational.input_preparation = null }
    else {
      run.data = { birth: { type: 'date', value: body.values.birth } }; run.data_revision++
      run.operational.input_preparation = { ...run.operational.input_preparation, status: 'ready', missing: [], question: '' }
    }
    return route.fulfill({ json: { id: run.id, status: run.status } })
  })
  await mount(page, 'app/process/components/NativeRunPanel.vue', { props: { runId: run.id }, privileges: ['PROCESS_READ', 'PROCESS_LAUNCH'] })
  await expect(page.getByRole('button', { name: 'Complete Contact name', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Complete Beneficiary birth date', exact: true }).click()
  await page.getByLabel('Beneficiary birth date', { exact: true }).fill('2000-02-29')
  await page.getByRole('button', { name: 'Save input', exact: true }).click()
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Start this process', exact: true })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath(`waiting-input-ready-${width}.png`), fullPage: true })
  await page.getByRole('button', { name: 'Start this process', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Complete Beneficiary birth date', exact: true })).toHaveCount(0)
  expect(writes).toEqual([{ values: { birth: '2000-02-29' }, expected_revision: 1, start: false }, { values: {}, expected_revision: 2, start: true }])
})
}

for (const locale of ['en', 'fr']) {
test(`variable resource constraints save and reopen with localized selectors (${locale})`, async ({ page }) => {
  const variables = [
    { name: 'attachment', type: 'File', nullable: true },
    { name: 'report', type: 'Document', nullable: true },
    { name: 'participant', type: 'User', nullable: true },
    { name: 'birth_date', type: 'string', nullable: true },
    { name: 'appointment', type: 'string', nullable: true },
  ]
  const writes = await definitionFixtures(page, true, 'task', true, { variables })
  await mount(page, 'app/process/components/NativeProcessEditor.vue', {
    props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'], locale,
  })
  const region = page.getByRole('region', { name: locale === 'fr' ? 'Variables du processus' : 'Process variables', exact: true })
  const rows = region.locator('tbody tr')
  const mime = rows.nth(0).getByRole('combobox', { name: locale === 'fr' ? 'Format de fichier attendu (facultatif)' : 'Expected file format (optional)', exact: true })
  await rows.nth(0).getByRole('textbox', { name: locale === 'fr' ? 'Libellé' : 'Display label', exact: true }).fill('Beneficiary portrait')
  await rows.nth(0).getByRole('textbox', { name: locale === 'fr' ? 'Description métier' : 'Business description', exact: true }).fill('The beneficiary’s portrait, not the requester’s.')
  await mime.fill('application/pdf')
  await page.getByRole('option', { name: 'PDF (application/pdf)', exact: true }).click()
  await rows.nth(1).getByRole('combobox', { name: locale === 'fr' ? 'Format de document (facultatif)' : 'Document format (optional)', exact: true }).click()
  await page.getByRole('option', { name: locale === 'fr' ? 'Format Data' : 'Data format', exact: true }).click()
  await rows.nth(2).getByRole('combobox', { name: 'Type', exact: true }).fill('Agent')
  await page.getByRole('option', { name: 'Agent', exact: true }).click()
  for (const [index, label] of [[3, 'Date'], [4, locale === 'fr' ? 'Date et heure' : 'Date and time']]) {
    await rows.nth(index).getByRole('combobox', { name: 'Type', exact: true }).fill(label)
    await page.getByRole('option', { name: label, exact: true }).click()
    await expect(page.getByRole('listbox')).toHaveCount(0)
  }
  await saveDiagram(page, locale === 'fr' ? 'Enregistrer' : 'Save')
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].graph.variables).toEqual([
    { ...variables[0], label: 'Beneficiary portrait', description: 'The beneficiary’s portrait, not the requester’s.', mime_type: 'application/pdf' }, { ...variables[1], document_format: 'data' }, { ...variables[2], type: 'Agent' },
    { ...variables[3], type: 'date' }, { ...variables[4], type: 'datetime' },
  ])
  await expect(rows.nth(0)).toContainText('PDF')
  await expect(rows.nth(1)).toContainText(locale === 'fr' ? 'Format Data' : 'Data format')
  await expect(page.locator('.q-notification')).toHaveCount(0)
  await page.screenshot({ path: test.info().outputPath(`process-variable-layout-${locale}.png`), fullPage: true, animations: 'disabled' })
  await region.screenshot({ path: test.info().outputPath(`variable-resource-types-${locale}-light.png`), animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await region.screenshot({ path: test.info().outputPath(`variable-resource-types-${locale}-dark.png`), animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await region.screenshot({ path: test.info().outputPath(`variable-resource-types-${locale}-mobile.png`), animations: 'disabled' })
  await page.setViewportSize({ width: 1440, height: 1000 })
  const stringLabel = locale === 'fr' ? 'Chaîne de caractères' : 'Text string'
  await rows.nth(1).getByRole('combobox', { name: 'Type', exact: true }).fill(stringLabel)
  await page.getByRole('option', { name: stringLabel, exact: true }).click()
  await mime.fill('image/*')
  await page.getByRole('option', { name: 'Images (image/*)', exact: true }).click()
  await saveDiagram(page, locale === 'fr' ? 'Enregistrer' : 'Save')
  await expect.poll(() => writes.length).toBe(2)
  expect(writes[1].graph.variables[0].mime_type).toBe('image/*')
  expect(writes[1].graph.variables[0].label).toBe('Beneficiary portrait')
  expect(writes[1].graph.variables[0].description).toBe('The beneficiary’s portrait, not the requester’s.')
  expect(writes[1].graph.variables[1]).toEqual({ ...variables[1], type: 'string' })
  await mime.fill('invalid-format')
  await mime.press('Enter')
  await saveDiagram(page, locale === 'fr' ? 'Enregistrer' : 'Save')
  await expect(page.getByRole('alert').filter({ has: page.getByRole('button', { name: locale === 'fr' ? 'Réessayer' : 'Retry', exact: true }) })).toBeVisible()
  expect(writes).toHaveLength(2)
  await mime.fill('application/vnd.synthetic+json')
  await mime.press('Enter')
  await saveDiagram(page, locale === 'fr' ? 'Enregistrer' : 'Save')
  await expect.poll(() => writes.length).toBe(3)
  expect(writes[2].graph.variables[0].mime_type).toBe('application/vnd.synthetic+json')
})
}

test('variable defaults preserve explicit JSON values and clear to omission', async ({ page }) => {
  const values = [
    { name: 'count', type: 'int', value: 0 }, { name: 'accepted', type: 'bool', value: false },
    { name: 'title', type: 'string', value: '' }, { name: 'items', type: 'array', value: [] },
    { name: 'details', type: 'object', value: {} }, { name: 'optional', type: 'string', value: null },
    { name: 'birth_date', type: 'date', value: '2000-02-29' },
    { name: 'appointment', type: 'datetime', value: '2026-11-08T14:30:00+01:00' },
  ]
  const variables = values.map(({ name, type }) => ({ name, type, nullable: true }))
  await mount(page, 'app/process/components/ProcessVariableDeclarations.vue', {
    props: { modelValue: variables, label: 'Output variables' }, containerStyle: { width: '608px', maxWidth: '100%' },
  })
  const fields = page.getByRole('textbox', { name: 'Default value', exact: true })
  const last = () => page.evaluate(() => window.testApp.events.filter(event => event.name === 'update:modelValue').at(-1)?.value)
  for (const [index, variable] of values.entries()) await fields.nth(index).fill(JSON.stringify(variable.value))
  await expect.poll(last).toEqual(values.map(({ value, ...variable }) => ({ ...variable, nullable: true, default: { type: variable.type, value } })))
  await page.getByRole('region', { name: 'Output variables' }).screenshot({ path: test.info().outputPath('variable-table-light.png'), animations: 'disabled' })
  await page.evaluate(() => window.testApp.dark(true))
  await page.getByRole('region', { name: 'Output variables' }).screenshot({ path: test.info().outputPath('variable-table-dark.png'), animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.getByRole('region', { name: 'Output variables' }).screenshot({ path: test.info().outputPath('variable-table-mobile.png'), animations: 'disabled' })
  await fields.first().fill('{')
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'validity').at(-1)?.value)).toBe(false)
  await fields.first().fill(' ')
  await expect.poll(last).toEqual(values.map(({ value, ...variable }, index) => ({ ...variable, nullable: true, ...(index ? { default: { type: variable.type, value } } : {}) })))
  await expect.poll(() => page.evaluate(() => window.testApp.events.filter(event => event.name === 'validity').at(-1)?.value)).toBe(true)
  await page.evaluate(() => window.testApp.setProps({ readonly: true }))
  await expect(fields.first()).toHaveAttribute('readonly', '')
  await expect(page.getByRole('switch', { name: 'Nullable', exact: true }).first()).toBeDisabled()
})

for (const [side, label] of [['variables', 'Process variables']]) {
  test(`${label} can be reordered without losing drafts, defaults or saved order`, async ({ page }) => {
    const variables = [
      { name: 'count', type: 'int', nullable: false, default: { type: 'int', value: 0 } },
      { name: 'accepted', type: 'bool', nullable: false, default: { type: 'bool', value: false } },
      { name: 'title', type: 'string', nullable: true, default: { type: 'string', value: '' } },
    ]
    const writes = await definitionFixtures(page, true, 'task', true, { [side]: variables })
    await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
    const open = async () => {
      await page.getByRole('button', { name: 'Task · work', exact: true }).click()
      await closeProcessSettings(page, true)
    }
    await open()
    const region = page.getByRole('region', { name: label, exact: true })
    const names = region.getByRole('textbox', { name: 'Name', exact: true })
    const defaults = region.getByRole('textbox', { name: 'Default value', exact: true })
    const expectNames = expected => expect.poll(() => names.evaluateAll(inputs => inputs.map(input => input.value))).toEqual(expected)
    await defaults.first().fill('{')
    async function dragCount(cancel = false) {
      const handle = region.getByRole('button', { name: 'Reorder variable count', exact: true })
      await handle.scrollIntoViewIfNeeded()
      const source = await handle.boundingBox(), target = await region.getByRole('button', { name: 'Reorder variable title', exact: true }).boundingBox()
      await page.mouse.move(source.x + source.width / 2, source.y + source.height / 2)
      await page.mouse.down()
      await page.mouse.move(target.x + target.width / 2, target.y + target.height / 2, { steps: 8 })
      await expectNames(['count', 'accepted', 'title'])
      if (cancel) await page.keyboard.press('Escape')
      await page.mouse.up()
    }
    await dragCount(true)
    await expectNames(['count', 'accepted', 'title'])
    await expect(defaults.first()).toHaveValue('{')
    await dragCount()
    await expectNames(['accepted', 'title', 'count'])
    await expect.poll(() => defaults.evaluateAll(inputs => inputs.map(input => input.value))).toEqual(['false', '""', '{'])
    await open()
    await expect(defaults.last()).toHaveValue('{')
    await saveDiagram(page)
    expect(writes).toHaveLength(0)
    await open()
    await defaults.last().fill('0')
    await region.screenshot({ path: test.info().outputPath(`reordered-${side}.png`), animations: 'disabled' })
    await saveDiagram(page)
    await expect.poll(() => writes.length).toBe(1)
    expect(writes[0].graph[side]).toEqual([variables[1], variables[2], variables[0]])
    await open()
    const handle = region.getByRole('button', { name: 'Reorder variable count', exact: true })
    await handle.focus(); await page.keyboard.press('ArrowUp')
    await expectNames(['accepted', 'count', 'title'])
    await expect(handle).toBeFocused()
    await saveDiagram(page)
    await expect.poll(() => writes.length).toBe(2)
    expect(writes[1].graph[side]).toEqual([variables[1], variables[0], variables[2]])
  })
}

test('invalid tool argument drafts survive node changes and prevent saving until repaired', async ({ page }) => {
  await page.setViewportSize({ width: 1200, height: 920 })
  const writes = await definitionFixtures(page, true, 'tool_call')
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await page.getByRole('button', { name: 'MCP call · work', exact: true }).click()
  const mapping = page.getByRole('textbox', { name: 'Tool arguments (JSON)', exact: true })
  await mapping.fill('{')
  await closeProcessSettings(page, true)
  await expect(mapping).toHaveCount(0)
  await page.getByRole('button', { name: 'MCP call · work', exact: true }).click()
  await expect(mapping).toHaveValue('{')
  await page.getByRole('dialog', { name: 'Activity settings', exact: true }).getByRole('textbox', { name: 'Title', exact: true }).focus()
  await page.keyboard.press('Escape')
  await expect(mapping).toHaveCount(0)
  await page.getByRole('button', { name: 'MCP call · work', exact: true }).click()
  await expect(mapping).toHaveValue('{')
  const activitySettings = page.getByRole('dialog', { name: 'Activity settings', exact: true })
  const handle = activitySettings.getByRole('group', { name: 'Move the window with the arrow keys' })
  await handle.hover()
  const { x, y, width, height } = await handle.boundingBox()
  await page.mouse.move(x + width / 2, y + height / 2)
  await page.mouse.down()
  await page.mouse.move(x + width / 2 + 100, y + height / 2 + 40, { steps: 6 })
  await page.mouse.up()
  await expect.poll(async () => (await handle.boundingBox()).x).toBeGreaterThan(x)
  const moved = (await handle.boundingBox()).x
  await handle.press('ArrowLeft')
  await expect.poll(async () => (await handle.boundingBox()).x).toBeLessThan(moved)
  await page.locator('.q-dialog__backdrop').click({ position: { x: 5, y: 5 } })
  await expect(activitySettings).toHaveCount(0)
  await page.getByRole('button', { name: 'End · end', exact: true }).click()
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'MCP call · work', exact: true }).click()
  await expect(mapping).toHaveValue('{')
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  expect(writes).toEqual([])
  await page.getByRole('button', { name: 'MCP call · work', exact: true }).click()
  await expect(mapping).toHaveValue('{')
  await mapping.fill('{"amount": 8}')
  await closeProcessSettings(page, true)
  await page.getByRole('button', { name: 'Flow from start to work', exact: true }).click()
  const flowForm = page.getByRole('dialog', { name: 'Flow settings', exact: true })
  await expect(flowForm).toBeVisible()
  await closeProcessSettings(page, true)
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0]).toMatchObject({ expected_revision: 1, graph: { nodes: [{ id: 'start' }, { id: 'work', config: { input: { amount: 8 } } }, { id: 'end' }] } })
})

test('archiving requires confirmation and reactivation preserves unsaved process edits', async ({ page }) => {
  const writes = await definitionFixtures(page, true, 'task', true)
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT', 'PROCESS_LAUNCH'] })
  const saved = await page.evaluate(async () => (await fetch('/api/processes/internal/definitions/invented_process')).json())
  const archiveWrites = []
  await page.route('**/api/processes/internal/definitions/invented_process/archive?**', async route => {
    const archived = new URL(route.request().url()).searchParams.get('archived') === 'true'
    archiveWrites.push(archived)
    await route.fulfill({ json: { ...saved, archived } })
  })
  const title = page.locator('.editor-content').getByRole('textbox', { name: 'Title', exact: true })
  await title.fill('Unsaved synthetic title')
  const archive = page.getByRole('button', { name: 'Archive', exact: true })
  await archive.click()
  const confirmation = page.getByRole('dialog', { name: 'Archive', exact: true })
  await expect(confirmation).toBeVisible()
  expect(archiveWrites).toEqual([])
  await confirmation.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(confirmation).toHaveCount(0)
  expect(archiveWrites).toEqual([])
  await expect(title).toHaveValue('Unsaved synthetic title')

  await archive.click()
  await confirmation.getByRole('button', { name: 'Archive', exact: true }).click()
  const reactivate = page.getByRole('button', { name: 'Reactivate', exact: true })
  await expect(reactivate).toBeVisible()
  await expect(page.getByText('Archived', { exact: true })).toBeVisible()
  await expect(title).toHaveValue('Unsaved synthetic title')
  await page.screenshot({ path: test.info().outputPath('archived-process-actions.png'), fullPage: true, animations: 'disabled' })
  await reactivate.click()
  await expect(archive).toBeVisible()
  await expect(page.getByText('Archived', { exact: true })).toHaveCount(0)
  await expect(title).toHaveValue('Unsaved synthetic title')
  expect(archiveWrites).toEqual([true, false])
  await saveDiagram(page)
  await expect.poll(() => writes.length).toBe(1)
  expect(writes[0].title).toBe('Unsaved synthetic title')
})

test('a process read-only grant keeps the definition visible without mutation controls', async ({ page }) => {
  const writes = await definitionFixtures(page, false)
  await mount(page, 'app/process/components/NativeProcessEditor.vue', { props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'] })
  await expect(page.getByText('Read-only access', { exact: true })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Description', exact: true })).toHaveValue('Synthetic existing description')
  await expect(page.getByRole('textbox', { name: 'Description', exact: true })).not.toBeEditable()
  await expect(page.getByRole('button', { name: 'Save', exact: true })).toHaveCount(0)
  await page.getByRole('button', { name: 'Task · work', exact: true }).click()
  await expect(page.getByLabel('Task instructions', { exact: true })).toHaveAttribute('contenteditable', 'false')
  await closeProcessSettings(page, true)
  await expect(page.getByRole('button', { name: 'Output of Start', exact: true })).toHaveCount(0)
  expect(writes).toEqual([])
})

for (const [host, width] of [['definition', 1440], ['definition', 390], ['tracking', 390], ['shared', 1440], ['chat', 1440], ['chat', 390]]) {
test(`internal run ${host} ${width}px view highlights active work and opens activity details without edits`, async ({ page }) => {
  await page.addInitScript(() => Object.defineProperty(navigator, 'clipboard', {
    value: { writeText: async value => { window.copiedRunUrl = value } }, configurable: true,
  }))
  await page.setViewportSize({ width, height: 1000 })
  const value = graph()
  value.nodes[1].title = 'Synthetic running work'
  if (host === 'definition') { value.nodes[1].kind = 'call'; value.nodes[1].config = { process_code: 'synthetic_child' } }
  const active = { id: 'active-step', node_key: 'work', status: 'running', body_path: [], iteration: null,
    output: { integrated: 'synthetic data' }, started_at: '2026-01-01T12:00:00Z', finished_at: null }
  const previous = { ...active, id: 'previous-step', node_key: 'start', status: 'success', output: { previous: true } }
  const run = { id: 'synthetic-live-run', status: 'running', graph: value, definition_revision: 1, can_control: false,
    node_statuses: { start: 'success', work: 'running', end: 'queued' },
    data: { kept: false, result: 'Synthetic business value' },
    files: [{ uri: 'galaris://processes/runs/synthetic-live-run/attachments/11111111-1111-4111-8111-111111111111', filename: 'report.txt', content_type: 'text/plain', size: 25 }],
    data_revision: 1, data_uri: 'galaris://processes/runs/synthetic-live-run/data', attachments_uri: 'galaris://processes/runs/synthetic-live-run/attachments/', paused: false, breakpoints: [],
    output: null, error: null, error_code: null, parent_run_id: null, nodes: [previous], total: 55,
    page: 1, page_size: 50, event_cursor: 0, events: [], duration_seconds: 4, debugger_revision: 0,
    operational: { phase: 'running', last_activity_at: '2026-01-01T12:00:04Z',
      progress: { occurrences: 55, completed: 53, active: 1, ready: 1, failed: 0, cancelled: 0 },
      activities: [], activities_truncated: false, blocker: null, available_actions: [] } }
  {
    value.schema_version = 'galaris.bpmn/v2'
    value.variables = [{ name: 'kept', type: 'bool', nullable: false }, { name: 'result', type: 'string', nullable: false },
      { name: 'reviewer', type: 'User', nullable: true }, { name: 'report', type: 'File', nullable: false }]
    run.data = { kept: { type: 'bool', value: false }, result: { type: 'string', value: 'Synthetic business value' },
      report: { type: 'File', value: 'file://11111111-1111-4111-8111-111111111111' } }
  }
  const summary = { id: run.id, status: run.status, service_code: 'galaris', process_id: 1, workflow_id: 'synthetic_flow',
    process_label: 'Synthetic inspection workflow', summary: 'Synthetic inspection workflow', input: {}, output: null,
    engine_metadata: {}, launcher_agent_id: 7, launcher_agent_code: 'synthetic_agent', created_at: '2026-01-01T12:00:00Z',
    started_at: '2026-01-01T12:00:00Z', finished_at: null, error_message: null, error_code: null, events: [], work_ids: [] }
  const accounting = { calls: 0, cost: 0.125, inference_cost: 0.5, tokens: null, estimated_calls: 0 }
  const mutations = []
  const unrelatedDownloads = []
  page.on('request', request => { if (new URL(request.url()).pathname.startsWith('/api/processes/') && request.method() !== 'GET') mutations.push(request.method()) })
  await jsonRoute(page, '**/api/processes/internal/runs?**', { items: [{ id: run.id, status: run.status, process_label: summary.process_label, engine_code: 'galaris', result_preview: 'Synthetic execution result\nMore result details' }], total: 1, page: 1, page_size: 50 })
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-live-run?**', run)
  await page.route('**/api/processes/internal/runs/synthetic-live-run/files/*', route =>
    route.fulfill({ contentType: 'text/plain', body: 'Entirely synthetic report' }))
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-live-run/variables/resource?**', {
    uri: run.data.report.value, name: 'report.txt', media_type: 'text/plain', size: 25,
  })
  await page.route('**/api/processes/internal/runs/synthetic-live-run/variables/content?**', route =>
    route.fulfill({ contentType: 'text/plain', body: 'Entirely synthetic report' }))
  await page.route('**/api/processes/internal/runs/synthetic-live-run/variables/thumbnail?**', route => route.fulfill({ status: 404 }))
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-live-run/metrics', { direct: accounting, inclusive: { ...accounting, cost: 0.375 }, work_items: {}, nodes: {}, partial: true })
  let delayedMetrics
  if (host === 'shared') {
    let metricsFailed = false
    await page.route('**/api/processes/internal/runs/synthetic-live-run/metrics', route => {
      if (!metricsFailed) { metricsFailed = true; delayedMetrics = route; return }
      return route.fulfill({ json: { direct: accounting, inclusive: { ...accounting, cost: 0.375 }, work_items: {}, nodes: {}, partial: true } })
    })
  }
  await page.route('**/api/processes/internal/runs/synthetic-live-run/activities/*?**', route => {
    const url = new URL(route.request().url()), key = url.pathname.split('/').at(-1)
    expect(url.searchParams.get('page_size')).toBe('50')
    return route.fulfill({ json: { items: key === 'work' ? [active] : key === 'start' ? [previous] : [], total: key === 'end' ? 0 : 1, page: 1, page_size: 50 } })
  })
  await jsonRoute(page, '**/api/processes/internal/runs/synthetic-live-run/nodes/active-step', { ...active,
    attempts: [{ id: 'synthetic-attempt', number: 1, status: 'accepted', input: { amount: 42 }, prompt: 'Synthetic executed prompt',
      receipt: { output: { answer: 'synthetic work result' } }, work_uri: null,
      child_run_id: host === 'definition' ? 'synthetic-child-run' : null, error: null }] })
  let late
  await page.route('**/api/processes/internal/runs/synthetic-live-run/nodes/previous-step', route => { late = route })
  if (host === 'definition') {
    await mount(page, 'app/process/components/NativeRunsTable.vue', { props: { code: 'synthetic_flow' }, privileges: ['PROCESS_READ'] })
    await expect(page.getByText('Synthetic execution result', { exact: false })).toBeVisible()
    await test.info().attach('run-list', { body: await page.screenshot(), contentType: 'image/png' })
    const runLink = page.getByRole('link', { name: `Copy run URL: ${run.id}`, exact: true })
    await expect(runLink).toHaveAttribute('href', `galaris://processes/runs/${run.id}`)
    await runLink.click()
    await expect.poll(() => page.evaluate(() => window.copiedRunUrl)).toBe(`galaris://processes/runs/${run.id}`)
    await expect(page.getByRole('dialog')).toHaveCount(0)
    const row = page.getByLabel(`Show details: ${summary.process_label}`, { exact: true })
    if (width < 1024) { await row.focus(); await page.keyboard.press('Enter') }
    else await row.click()
  } else if (host === 'tracking') {
    await jsonRoute(page, '**/api/agents?*', [])
    await jsonRoute(page, '**/api/processes/runs?**', { items: [summary], total: 1, page: 1, page_size: 50 })
    await jsonRoute(page, '**/api/processes/runs/synthetic-live-run', summary)
    await jsonRoute(page, '**/api/processes/operations', { status_counts: { running: 1 }, pending_start_jobs: 0, stale_active_runs: 0, failed_last_24h: 0 })
    await mount(page, 'app/process/components/ProcessRunsPanel.vue', { privileges: ['PROCESS_READ'] })
    await page.locator('.process-active-run').click()
  } else if (host === 'chat') {
    await jsonRoute(page, '**/api/chat/rooms/synthetic-room/processes?**', { items: [summary], total: 1 })
    await mount(page, 'app/chat/components/ConversationProcessesPanel.vue', { props: {
      roomId: 'synthetic-room', fromMessageId: 'synthetic-message', canRead: true,
    }, privileges: ['PROCESS_READ'] })
    // A process remains usable even if another feature's screen cannot download.
    await page.route(/\/app\/(work|memory|voice|conversation)\/index\.ts(?:\?.*)?$/, route => { unrelatedDownloads.push(route) })
    await page.locator('.conversation-work-list').getByText(summary.process_label, { exact: true }).click()
  } else {
    await mount(page, 'app/process/components/NativeRunDialog.vue', { props: { runId: run.id, title: summary.process_label }, privileges: ['PROCESS_READ'] })
  }
  const work = page.getByRole('button', { name: 'Synthetic running work · work', exact: true })
  const openedAt = performance.now()
  await expect(work).toHaveAttribute('aria-current', 'step')
  if (host === 'tracking') {
    const variables = page.getByRole('region', { name: 'Process variables', exact: true })
    await expect(variables.locator('.run-variable').filter({ hasText: 'kept' })).toContainText('false')
    await expect(variables.locator('.run-variable').filter({ hasText: 'result' })).toContainText('Synthetic business value')
    await expect(variables.locator('.run-variable').filter({ hasText: 'reviewer' })).toContainText('Not set')
  }
  if (host === 'chat') {
    await expect(page.getByRole('dialog').getByLabel('Elapsed time: 4 s', { exact: true })).toBeVisible()
    await expect(page.getByRole('dialog').getByLabel('Billed cost including children: $0.375', { exact: true })).toBeVisible()
  }
  if (host === 'shared') {
    // A slow accounting request must never hide the execution diagram.
    await expect.poll(() => Boolean(delayedMetrics)).toBe(true)
    test.info().annotations.push({ type: 'diagram-with-accounting-pending-ms', description: String(Math.round(performance.now() - openedAt)) })
    await delayedMetrics.fulfill({ status: 503, json: { detail: 'Synthetic metrics unavailable' } })
  }
  const runUrl = `galaris://processes/runs/${run.id}`
  {
    const reference = page.getByRole('dialog').getByRole('link', { name: `Copy run URL: ${run.id}`, exact: true })
    await expect(reference).toHaveAttribute('href', runUrl)
    await reference.focus()
    await page.keyboard.press('Enter')
  }
  await expect.poll(() => page.evaluate(() => window.copiedRunUrl)).toBe(runUrl)
  if (host === 'shared') {
    const error = page.getByRole('alert').filter({ has: page.getByRole('button', { name: 'Retry', exact: true }) })
    await expect(error).toBeVisible()
    await error.getByRole('button', { name: 'Retry', exact: true }).click()
    await expect(error).toHaveCount(0)
    await expect(page.getByRole('region', { name: 'Process variables', exact: true })).toContainText('Synthetic business value')
    await expect(page.getByText('report.txt', { exact: true })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Add attachments', exact: true })).toHaveCount(0)
    await expect(page.getByRole('button', { name: 'Remove report.txt', exact: true })).toHaveCount(0)
    await page.locator('.document-attachments .resource-preview-main').click()
    const preview = page.getByRole('dialog', { name: 'Open preview of report.txt', exact: true })
    await expect(preview).toContainText('Entirely synthetic report')
    await preview.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(preview).toHaveCount(0)
    await page.locator('.document-attachments__item').hover()
    const pendingDownload = page.waitForEvent('download')
    await page.getByRole('button', { name: 'Download report.txt', exact: true }).click()
    expect((await pendingDownload).suggestedFilename()).toBe('report.txt')
    await page.screenshot({ path: test.info().outputPath('run-data-and-files.png'), animations: 'disabled' })
  }
  await work.click()
  const inspector = page.getByRole('dialog', { name: 'Activity execution', exact: true })
  await expect(inspector.locator('.q-badge').filter({ hasText: /^Running$/ })).toBeVisible()
  await expect(inspector.getByRole('textbox', { name: /^(Input data|Output data|Work or operation result)$/ })).toHaveCount(0)
  await inspector.getByText('Executed instructions', { exact: true }).click()
  const instructions = inspector.getByRole('textbox', { name: 'Executed instructions', exact: true })
  await expect(instructions).toHaveValue('Synthetic executed prompt')
  await expect(instructions).not.toBeEditable()
  await page.screenshot({ path: test.info().outputPath('run-diagram-execution-details.png'), animations: 'disabled' })
  await page.getByRole('button', { name: 'Start · start', exact: true }).click()
  await expect.poll(() => Boolean(late)).toBe(true)
  await page.getByRole('button', { name: 'End · end', exact: true }).click()
  await expect(inspector).toContainText('This activity has not run yet.')
  const delivered = page.waitForResponse(response => response.url().includes('/nodes/previous-step'))
  await late.fulfill({ json: { ...previous, output: { obsolete: 'Discard this late activity result' }, attempts: [] } })
  await delivered
  await expect(inspector).toContainText('This activity has not run yet.')
  await inspector.getByRole('button', { name: 'Close window', exact: true }).click()
  if (host === 'shared') {
    run.status = 'success'; run.node_statuses.work = 'success'
    await expect(work).not.toHaveAttribute('aria-current', 'step')
  }
  if (host === 'definition') {
    await work.click()
    await inspector.getByRole('link', { name: 'Open child process', exact: true }).click()
    await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/process/internal/run/synthetic-child-run')
    await expect(work).toHaveCount(0)
  } else if (host !== 'shared') {
    const modal = page.getByRole('dialog').filter({ has: work })
    await modal.getByRole('button', { name: 'Close', exact: true }).click()
    await expect(work).toHaveCount(0)
    if (host === 'chat') {
      await page.locator('.conversation-work-list').getByText(summary.process_label, { exact: true }).click()
      await expect(work).toBeVisible()
      await page.getByRole('dialog').filter({ has: work }).getByRole('button', { name: 'Close', exact: true }).click()
      await expect(work).toHaveCount(0)
    }
  }
  expect(mutations).toEqual([])
  expect(unrelatedDownloads).toEqual([])
})
}

test('live run events refresh the diagram and open activity details without losing in-flight updates', async ({ page }) => {
  await page.clock.install({ time: new Date('2026-01-01T12:00:00Z') })
  await page.clock.pauseAt(new Date('2026-01-01T12:01:00Z'))
  const active = { id: 'live-step', node_key: 'work', status: 'running', body_path: [], iteration: null,
    output: { progress: 'Initial synthetic result' }, started_at: '2026-01-01T12:00:00Z', finished_at: null, attempts: [] }
  const run = { id: 'event-run', status: 'running', graph: graph(), can_control: false,
    node_statuses: { work: 'running' }, data: {}, files: [], data_revision: 1, data_uri: "", attachments_uri: "", paused: false, breakpoints: [],
    output: null, error: null, parent_run_id: null, nodes: [active], total: 1,
    page: 1, page_size: 50, event_cursor: 0, events: [], duration_seconds: 3 }
  let reads = 0, pendingRun, pendingNode, holdNextRun = false
  await page.route('**/api/processes/internal/runs/event-run?*', route => {
    reads++
    if (holdNextRun) { holdNextRun = false; pendingRun = route; return }
    return route.fulfill({ json: run })
  })
  const accounting = { calls: 0, cost: null, tokens: null, estimated_calls: 0 }
  let pendingMetrics, metricsReads = 0
  await page.route('**/api/processes/internal/runs/event-run/metrics', route => {
    if (++metricsReads === 1) { pendingMetrics = route; return }
    return route.fulfill({ json: { direct: accounting, inclusive: accounting, work_items: {}, nodes: {}, partial: true } })
  })
  await page.route('**/api/processes/internal/runs/event-run/activities/work?*', route =>
    route.fulfill({ json: { items: [active], total: 1, page: 1, page_size: 50 } }))
  let details = 0
  await page.route('**/api/processes/internal/runs/event-run/nodes/live-step', route => {
    if (++details === 1) { pendingNode = route; return }
    return route.fulfill({ json: active })
  })
  await mount(page, 'core/util/composition/resources/resourceDetails.vue', { props: { target: { kind: 'process_run', id: run.id, title: 'Synthetic live process' } }, privileges: ['PROCESS_READ'] })
  const work = page.getByRole('button', { name: 'Task · work', exact: true })
  await expect(work).toHaveAttribute('aria-current', 'step')
  await page.clock.runFor(500)
  await work.click()
  await expect.poll(() => Boolean(pendingNode)).toBe(true)
  const beforeHiding = reads
  await setPageHidden(page, true)
  await page.evaluate(async () => {
    await window.testApp.emitSocket('connect')
    await window.testApp.emitSocket('process_run.update', { data: { id: 'event-run' } })
  })
  await page.clock.fastForward(60_000)
  expect(reads).toBe(beforeHiding)
  await setPageHidden(page, false)
  await expect.poll(() => reads).toBe(beforeHiding + 1)
  const baseline = reads
  await page.evaluate(() => window.testApp.emitSocket('process_run.update', { data: { id: 'another-run' } }))
  await page.clock.runFor(150)
  expect(reads).toBe(baseline)
  holdNextRun = true
  await page.evaluate(() => window.testApp.emitSocket('process_run.update', { data: { id: 'event-run' } }))
  await page.clock.runFor(150)
  await expect.poll(() => Boolean(pendingRun)).toBe(true)
  const staleRun = structuredClone(run), staleNode = structuredClone(active)
  run.status = 'success'; run.node_statuses.work = 'success'
  active.status = 'success'; active.output = { progress: 'Final synthetic result' }
  run.duration_seconds = 8; accounting.cost = 0.25
  await page.evaluate(async () => {
    for (let i = 0; i < 4; i++) await window.testApp.emitSocket('process_run.update', { data: { id: 'event-run' } })
  })
  await page.clock.runFor(150)
  expect(reads).toBe(baseline + 1)
  await pendingRun.fulfill({ json: staleRun })
  await expect.poll(() => reads).toBe(baseline + 2)
  await expect(work).not.toHaveAttribute('aria-current', 'step')
  await pendingNode.fulfill({ json: staleNode })
  const inspector = page.getByRole('dialog', { name: 'Activity execution', exact: true })
  await expect(inspector.locator('.q-badge').filter({ hasText: /^Succeeded$/ })).toBeVisible()
  expect(metricsReads).toBe(1)
  await pendingMetrics.fulfill({ json: { direct: accounting, inclusive: accounting, work_items: {}, nodes: {}, partial: true } })
  await expect.poll(() => metricsReads).toBe(2)
  await expect(page.getByLabel('Elapsed time: 8 s', { exact: true })).toBeVisible()
  await expect(page.getByLabel('Billed cost including children: $0.25', { exact: true })).toBeVisible()
  await page.evaluate(() => window.testApp.emitSocket('connect'))
  await expect.poll(() => reads).toBe(baseline + 3)
  // Terminal runs also catch up after reconnect; closing detaches the subscriber.
  await page.evaluate(() => window.testApp.unmount())
  await page.evaluate(() => window.testApp.emitSocket('process_run.update', { data: { id: 'event-run' } }))
  await page.clock.runFor(5000)
  expect(reads).toBe(baseline + 3)
})

test('live run navigation discards a late response from the previous run', async ({ page }) => {
  let pending, pendingMetrics
  await page.route('**/api/processes/internal/runs/old-run?*', route => { pending = route })
  const fresh = { id: 'new-run', status: 'success', graph: graph(), definition_revision: 1,
    can_control: true, node_statuses: { work: 'success' }, data: {}, files: [], data_revision: 1, data_uri: "", attachments_uri: "", paused: false,
    breakpoints: [], output: { synthetic: true }, error: null, parent_run_id: null,
    nodes: [], total: 0, page: 1, page_size: 50, event_cursor: 0, events: [], duration_seconds: 3 }
  fresh.graph.nodes[1].title = 'Fresh synthetic result'
  const accounting = { calls: 0, cost: null, tokens: null, estimated_calls: 0 }
  await jsonRoute(page, '**/api/processes/internal/runs/*/metrics', { direct: accounting, inclusive: accounting, work_items: {}, nodes: {}, partial: true })
  await page.route('**/api/processes/internal/runs/old-run/metrics', route => { pendingMetrics = route })
  await jsonRoute(page, '**/api/processes/internal/runs/new-run?*', fresh)
  await mount(page, 'app/process/components/NativeRunPanel.vue', { props: { runId: 'old-run' }, privileges: ['PROCESS_READ', 'PROCESS_LAUNCH'] })
  await expect.poll(() => Boolean(pending)).toBe(true)
  await page.evaluate(() => window.testApp.setProps({ runId: 'new-run' }))
  await expect(page.getByRole('button', { name: 'Fresh synthetic result · work', exact: true })).toBeVisible()
  const late = page.waitForResponse(response => response.url().includes('/old-run?'))
  await pending.fulfill({ json: { ...fresh, id: 'old-run', status: 'error', error: 'Obsolete synthetic failure' } })
  await late
  await expect.poll(() => Boolean(pendingMetrics)).toBe(true)
  const lateMetrics = page.waitForResponse(response => response.url().endsWith('/old-run/metrics'))
  await pendingMetrics.fulfill({ json: { direct: { ...accounting, cost: 9876.54 }, inclusive: accounting, work_items: {}, nodes: {}, partial: false } })
  await lateMetrics
  await expect(page.getByText('Obsolete synthetic failure', { exact: true })).toHaveCount(0)
  await expect(page.getByText('Direct billed cost: Unavailable', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Pause admissions', exact: true })).toHaveCount(0)
  await expect(page.getByText('Accounting is partial', { exact: true })).toBeVisible()
})

test('retrying a debugger command after a lost reply retains its admission identity', async ({ page }) => {
  let revision = 0
  const commands = []
  await page.route('**/api/processes/internal/runs/debug-run?*', route => route.fulfill({ json: {
    id: 'debug-run', status: 'running', graph: graph(), can_control: true, node_statuses: {},
    data: {}, files: [], data_revision: 1, data_uri: "", attachments_uri: "", paused: true, breakpoints: [], output: null, error: null, parent_run_id: null,
    nodes: [], total: 0, page: 1, page_size: 50, event_cursor: 0, events: [], duration_seconds: 3,
    debugger_revision: revision,
  } }))
  const accounting = { calls: 0, cost: null, tokens: null, estimated_calls: 0 }
  await jsonRoute(page, '**/api/processes/internal/runs/debug-run/metrics', { direct: accounting, inclusive: accounting, work_items: {}, nodes: {}, partial: true })
  await page.route('**/api/processes/internal/runs/debug-run/control', async route => {
    commands.push(route.request().postDataJSON())
    if (commands.length === 1) { revision = 1; return route.abort('failed') }
    return route.fulfill({ json: { debugger_revision: revision } })
  })
  await mount(page, 'app/process/components/NativeRunPanel.vue', { props: { runId: 'debug-run' }, privileges: ['PROCESS_READ', 'PROCESS_LAUNCH'] })
  const step = page.getByRole('button', { name: 'Step', exact: true })
  await step.click()
  await expect.poll(() => commands.length).toBe(1)
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(step).toBeEnabled()
  await step.click()
  await expect.poll(() => commands.length).toBe(2)
  expect(commands[1]).toEqual(commands[0])
  expect(commands[0]).toMatchObject({ action: 'step', expected_revision: 0 })
  expect(commands[0].command_key).toMatch(/^[0-9a-f-]{36}$/)
})

test('a failed run confirms restart effects and keeps the reviewed continuation on retry', async ({ page }) => {
  const commands = []
  const value = graph()
  value.nodes[1].title = 'Synthetic calculation'
  const options = { checkpoint: { node: 'work', revision: 2 }, repeated: ['Send synthetic receipt'] }
  await jsonRoute(page, '**/api/processes/internal/runs/failed-run?*', {
    id: 'failed-run', status: 'error', graph: value, can_control: true, retry_options: options,
    node_statuses: {}, data: {}, files: [], data_revision: 1, data_uri: '', attachments_uri: '', paused: false,
    breakpoints: [], output: null, error: 'Synthetic calculation failed', parent_run_id: null,
    nodes: [], total: 0, page: 1, page_size: 50, event_cursor: 0, events: [],
  })
  const accounting = { calls: 0, cost: null, tokens: null, estimated_calls: 0 }
  await jsonRoute(page, '**/api/processes/internal/runs/failed-run/metrics', { direct: accounting, inclusive: accounting, work_items: {}, nodes: {}, partial: false })
  await page.route('**/api/processes/internal/runs/failed-run/retry', async route => {
    commands.push(route.request().postDataJSON())
    if (commands.length === 1) return route.abort('failed')
    return route.fulfill({ json: { run_id: 'continued-run' } })
  })
  await mount(page, 'app/process/components/NativeRunPanel.vue', { props: { runId: 'failed-run' }, privileges: ['PROCESS_READ', 'PROCESS_LAUNCH'] })
  const restartName = 'Restart from the beginning'
  await page.getByRole('button', { name: restartName, exact: true }).click()
  const restart = page.getByRole('dialog', { name: restartName, exact: true })
  await expect(restart).toContainText('Send synthetic receipt')
  await restart.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(restart).toHaveCount(0)
  expect(commands).toEqual([])

  const continueName = 'Continue from the failed step'
  const resume = page.locator('#app').getByRole('button', { name: continueName, exact: true })
  const confirmation = page.getByRole('dialog', { name: continueName, exact: true })
  await resume.click()
  await expect(confirmation).toContainText('Synthetic calculation using revision 2')
  await confirmation.getByRole('button', { name: continueName, exact: true }).click()
  await expect.poll(() => commands.length).toBe(1)
  await expect(confirmation).toHaveCount(0)
  await resume.click()
  await confirmation.getByRole('button', { name: continueName, exact: true }).click()
  await expect.poll(() => page.evaluate(() => window.testApp.router.currentRoute.value.path)).toBe('/process/internal/run/continued-run')
  expect(commands[1]).toEqual(commands[0])
  expect(commands[0]).toMatchObject({ mode: 'continue', revision: 2, command_key: expect.any(String) })
})

test('run progress explains messaging waits and controls the same run through confirmed stop', async ({ page }) => {
  let paused = false, stopped = false, allowed = true
  const commands = []
  await page.route('**/api/processes/internal/runs/observed-run?*', route => route.fulfill({ json: {
    id: 'observed-run', status: stopped ? 'cancelled' : 'running', graph: graph(), can_control: allowed,
    node_statuses: {}, data: {}, files: [], data_revision: 1, data_uri: "", attachments_uri: "", paused, breakpoints: [], output: null, error: null,
    parent_run_id: null, nodes: [], total: 0, page: 1, page_size: 50, event_cursor: 0, events: [], debugger_revision: commands.length,
    operational: { phase: stopped ? 'cancelled' : paused ? 'paused' : 'waiting', last_activity_at: '2026-01-01T12:00:00Z',
      progress: { completed: 1, active: stopped ? 0 : 1, ready: 0, failed: 0 },
      activities: stopped ? [] : [{ kind: 'human_reply', occurrence_id: 'invented-occurrence', node_key: 'work', body_path: [], question: 'Which synthetic document should be used?' }],
      available_actions: !allowed || stopped ? [] : paused ? ['resume', 'cancel'] : ['pause', 'cancel'], blocker: null },
  } }))
  const accounting = { calls: 0, cost: null, tokens: null, estimated_calls: 0 }
  await jsonRoute(page, '**/api/processes/internal/runs/observed-run/metrics', { direct: accounting, inclusive: accounting, work_items: {}, nodes: {}, partial: false })
  await page.route('**/api/processes/internal/runs/observed-run/control', async route => {
    const command = route.request().postDataJSON(); commands.push(command.action); paused = command.action === 'pause'
    await route.fulfill({ json: {} })
  })
  await page.route('**/api/processes/internal/runs/observed-run/cancel', async route => {
    commands.push('cancel'); stopped = true; await route.fulfill({ json: {} })
  })
  await mount(page, 'app/process/components/NativeRunPanel.vue', { props: { runId: 'observed-run' }, privileges: ['PROCESS_READ', 'PROCESS_LAUNCH'] })
  await expect(page.getByText('Waiting for a reply in messaging', { exact: true })).toBeVisible()
  await expect(page.getByText('Which synthetic document should be used?', { exact: true })).toBeVisible()
  await page.screenshot({ path: test.info().outputPath('waiting-process-progress.png'), fullPage: true, animations: 'disabled' })
  await page.setViewportSize({ width: 390, height: 844 })
  await page.screenshot({ path: test.info().outputPath('waiting-process-progress-mobile.png'), fullPage: true, animations: 'disabled' })
  await page.getByRole('button', { name: 'Pause admissions', exact: true }).click()
  await expect(page.getByText(/New activities are paused/)).toBeVisible()
  await page.getByRole('button', { name: 'Resume', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Pause admissions', exact: true })).toBeVisible()
  expect(commands).toEqual(['pause', 'resume'])
  allowed = false
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await expect(page.getByRole('button', { name: 'Stop run', exact: true })).toHaveCount(0)
  await expect(page.getByText('Which synthetic document should be used?', { exact: true })).toBeVisible()
  allowed = true
  await page.getByRole('button', { name: 'Refresh', exact: true }).click()
  await page.getByRole('button', { name: 'Stop run', exact: true }).click()
  const confirmation = page.getByRole('dialog', { name: 'Stop run', exact: true })
  await expect(confirmation).toBeVisible()
  expect(commands).toEqual(['pause', 'resume'])
  await confirmation.getByRole('button', { name: 'Close window', exact: true }).click()
  await expect(confirmation).toHaveCount(0)
  expect(commands).toEqual(['pause', 'resume'])
  await page.getByRole('button', { name: 'Stop run', exact: true }).click()
  await confirmation.getByRole('button', { name: 'Stop run', exact: true }).click()
  await expect(page.getByText('Stopped', { exact: true })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Resume', exact: true })).toHaveCount(0)
  await expect(page.getByText('Which synthetic document should be used?', { exact: true })).toHaveCount(0)
  expect(commands).toEqual(['pause', 'resume', 'cancel'])
  await page.screenshot({ path: test.info().outputPath('stopped-process-progress.png'), fullPage: true, animations: 'disabled' })
})

for (const [kind, label] of [['for', 'Loop over a list'], ['while', 'Repeat while true']]) {
  test(`the editor saves and reopens the ${kind} body with its own inputs`, async ({ page }, testInfo) => {
    const value = graph()
    value.schema_version = 'galaris.bpmn/v2'
    value.token_semantics = 'bpmn'
    value.variables = [{ name: 'lines', type: 'array', nullable: false }, { name: 'current', type: 'int', nullable: false }]
    const cycle = {
      id: 'cycle', kind, title: '', inputs: kind === 'for' ? ['lines'] : [],
      config: kind === 'for' ? { items: '[]', item_variable: 'current' } : { condition: 'false' },
      body: { schema_version: 'galaris.bpmn/v2', token_semantics: 'bpmn',
        nodes: [{ id: 'body_start', kind: 'start' }, { id: 'body_end', kind: 'end' }],
        flows: [{ id: 'step', source: 'body_start', target: 'body_end' }],
      },
    }
    value.nodes[1] = { ...value.nodes[1], ...cycle, id: 'work' }
    cycle.body.nodes = cycle.body.nodes.map((node, i) => ({
      ...node, title: '', config: {}, x: 60 + i * 240, y: 100,
    }))
    const writes = await definitionFixtures(page, true, 'task', true, { graph: value })
    const open = () => mount(page, 'app/process/components/NativeProcessEditor.vue', {
      props: { code: 'invented_process' }, privileges: ['PROCESS_READ', 'PROCESS_EDIT'],
    })
    await open()
    await page.getByRole('button', { name: label + ' · work', exact: true }).click()
    const list = page.getByRole('textbox', { name: 'Array expression', exact: true })
    const condition = page.getByRole('textbox', { name: 'Condition for repeating' })
    if (kind === 'for') {
      await list.fill('input.lines')
    } else {
      await condition.fill('index < 3')
    }
    await page.getByRole('button', { name: 'Edit loop body', exact: true }).press('Enter')
    await expect(page.getByRole('button', { name: 'Output of Start', exact: true })).toBeVisible()
    await saveDiagram(page)
    await expect.poll(() => writes.length).toBe(1)
    const saved = writes[0].graph.nodes.find(node => node.kind === kind)
    expect(saved.body.nodes.map(node => node.kind)).toEqual(['start', 'end'])
    expect(saved.body.flows).toHaveLength(1)
    if (kind === 'for') expect(saved).toMatchObject({ inputs: ['lines'], config: { items: 'input.lines', item_variable: 'current' } })
    else expect(saved.config.condition).toBe('index < 3')
    await open()
    await page.setViewportSize({ width: 390, height: 844 })
    await page.getByRole('button', { name: 'Fit the diagram', exact: true }).click()
    await page.getByRole('button', { name: `${label} · ${saved.id}`, exact: true }).click()
    if (kind === 'for') await expect(list).toHaveValue('input.lines')
    else await expect(condition).toHaveValue('index < 3')
    await page.screenshot({ path: testInfo.outputPath(kind + '-body-mobile.png'), animations: 'disabled' })
  })
}
