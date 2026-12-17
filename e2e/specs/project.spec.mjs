import { seedAccount } from '../account.mjs'
import { randomUUID } from 'node:crypto'
import { test, expect } from '@playwright/test'
import { createDocument } from '../documents.mjs'
import { notificationPrompt } from '../notification-prompt.mjs'
import { collectPageErrors } from '../page-errors.mjs'

async function checked(response) {
  expect(response.ok(), await response.text()).toBeTruthy()
  return response.json()
}

function headers(session) {
  return { Authorization: `Bearer ${session.access_token}`, 'X-Editorial-Profile-Version': '1' }
}

async function signIn(page, request, mode = 'normal') {
  const fixture = await checked(await request.post(`/api/__test/seed?mode=${mode}`))
  await page.addLocatorHandler(notificationPrompt(page), prompt =>
    prompt.getByRole('button', { name: 'Plus tard', exact: true }).click())
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(fixture.email)
  await page.locator('input[type=password]').fill(fixture.password)
  const login = page.waitForResponse('**/api/auth/login-json')
  await page.locator('button[type=submit]').click()
  const authorization = headers(await checked(await login))
  await expect(page.locator('input[type=password]')).toHaveCount(0)
  const user = await checked(await request.get('/api/auth/me', { headers: authorization }))
  return { fixture, user, authorization }
}

function project(request, authorization) {
  async function call(action, data) {
    return checked(await request.post(`/api/project/${action}`, { headers: authorization, data }))
  }
  const get = id => call('get', { id })
  return {
    get,
    createProject: label => call('save_project', { label }),
    shareProject: (id, version, grants) => call('share_project', {
      id, expected_lock_version: version, level: 'private', can_write: false, grants,
    }),
    create: data => call('create', { ...data, event_id: randomUUID() }),
    async change(id, action, changes) {
      const current = await get(id)
      return call(action, { ...changes, id, expected_lock_version: current.lock_version, event_id: randomUUID() })
    },
  }
}

async function submit(page, action, button) {
  const result = page.waitForResponse(`**/api/project/${action}`)
  await button.click()
  return checked(await result)
}

test('the same numbered task opens from home and stays in its branch across keyboard Kanban and mobile Gantt', async ({ page, request }) => {
  test.setTimeout(120_000)
  const errors = collectPageErrors(page)
  const { user, authorization } = await signIn(page, request)
  const api = project(request, authorization)
  const title = 'Préparer un atelier'
  await errors.settle()
  await page.getByRole('link', { name: /Gestion de projet/ }).first().click()
  await expect(page).toHaveURL('/project')
  const newTask = page.getByRole('button', { name: 'Nouvelle tâche', exact: true })
  const dialog = page.getByRole('dialog')
  const titleField = dialog.getByLabel('Titre de la tâche', { exact: true })
  await page.getByRole('link', { name: 'Gérer les projets' }).click()
  const name = 'Ateliers'
  await page.getByRole('button', { name: 'Nouveau projet' }).click()
  await dialog.getByLabel('Nom du projet').fill(name)
  const saved = await submit(page, 'save_project', dialog.getByRole('button', { name: 'Enregistrer' }))
  await page.getByRole('button', { name: 'Ouvrir les tâches de Ateliers' }).click()
  await expect(page).toHaveURL('/project')
  await page.reload()
  await page.getByRole('button', { name: 'Ouvrir le projet courant' }).click()
  await expect(dialog.getByLabel('Nom du projet')).toHaveValue(name)
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await newTask.click()
  await expect(titleField).toBeFocused()
  await page.keyboard.type('Brouillon')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await newTask.click()
  await expect(titleField).toBeFocused()
  await expect(titleField).toHaveValue('')
  await titleField.fill(title)
  const categoryLabel = 'Préparation ' + randomUUID().slice(0, 8)
  await dialog.getByRole('combobox', { name: 'Catégorie', exact: true }).click()
  await page.getByRole('option', { name: 'Nouvelle catégorie' }).click()
  const category = page.getByRole('dialog', { name: 'Nouvelle catégorie' })
  await category.getByLabel('Libellé', { exact: true }).fill(categoryLabel)
  await category.getByRole('button', { name: 'Icône de la catégorie' }).click()
  await page.getByRole('button', { name: 'Dossier vert', exact: true }).click()
  const entry = await submit(page, 'configure', category.getByRole('button', { name: 'Enregistrer' }))
  await expect(category).toHaveCount(0)
  await expect(titleField).toHaveValue(title)
  await expect(dialog).toContainText(categoryLabel)
  const catalog = await checked(await request.post('/api/project/catalog', { headers: authorization, data: {} }))
  expect(catalog.categories.find(item => item.id === entry.id)).toMatchObject({ icon: 'folder:green', label: categoryLabel })
  const description = dialog.locator('[data-editor-surface]')
  await description.fill('Première ligne')
  await description.press('End')
  await description.press('Enter')
  await page.keyboard.type('Deuxième ligne')
  await expect.poll(() => description.innerText()).toMatch(/Première ligne\n+Deuxième ligne/)
  const created = page.waitForResponse('**/api/project/create')
  await titleField.press('Enter')
  const root = await checked(await created)
  await expect(dialog.getByRole('button', { name: 'Enregistrer', exact: true })).toBeVisible()
  await expect(dialog.getByLabel('Titre de la tâche', { exact: true })).toHaveValue(title)
  await expect(page).toHaveURL('/project')
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  expect(await api.get(root.id)).toMatchObject({
    title, project_id: saved.id, category_id: entry.id, owner_user_id: user.id, status: 'NEW', priority: 'NORMAL', progress: 0,
    resource_uri: `galaris://project_task/${root.id}`,
  })
  await errors.settle()
  await page.goto('/')
  const home = page.getByRole('region', { name: 'Mes tâches' })
  await home.getByText(title, { exact: false }).click()
  await expect(dialog.getByLabel('Titre de la tâche', { exact: true })).toHaveValue(title)
  await expect(page).toHaveURL('/')
  await expect(dialog.getByLabel('Titre de la tâche', { exact: true })).toBeFocused()
  const slider = dialog.getByRole('slider', { name: 'Avancement (%)' })
  const advanced = page.waitForResponse('**/api/project/transition')
  await slider.press('ArrowRight')
  await checked(await advanced)
  expect(await api.get(root.id)).toMatchObject({ status: 'IN_PROGRESS', progress: 1 })
  await dialog.getByRole('combobox', { name: 'État', exact: true }).click()
  const reset = page.waitForResponse('**/api/project/transition')
  await page.getByRole('option', { name: 'Nouveau', exact: true }).click()
  await checked(await reset)
  await expect(slider).toHaveAttribute('aria-valuenow', '0')
  await dialog.getByRole('button', { name: 'Ajouter une sous-tâche', exact: true }).click()
  const childTitle = 'Inviter les participants'
  await page.getByLabel('Titre de la sous-tâche', { exact: true }).fill(childTitle)
  const child = await submit(page, 'create', page.getByRole('button', { name: 'Ajouter une sous-tâche', exact: true }))
  const draftTitle = title + ' public'
  await dialog.getByLabel('Titre de la tâche', { exact: true }).fill(draftTitle)
  await dialog.getByRole('link', { name: new RegExp(childTitle) }).click()
  await expect(dialog.last().getByLabel('Titre de la tâche', { exact: true })).toHaveValue(childTitle)
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(1)
  await expect(dialog.getByLabel('Titre de la tâche', { exact: true })).toHaveValue(draftTitle)
  const edited = page.waitForResponse('**/api/project/edit')
  await dialog.getByLabel('Début', { exact: true }).press('Enter')
  await checked(await edited)
  expect((await api.get(root.id)).title).toBe(draftTitle)
  expect(await api.get(child.id)).toMatchObject({ title: childTitle, project_id: saved.id, parent_id: root.id })
  await errors.settle()
  await api.change(child.id, 'edit', { start_date: '2034-05-01', due_date: '2034-05-03' })
  const successor = await api.create({
    title: 'Confirmer les présences', parent_id: root.id, start_date: '2034-05-02', due_date: '2034-05-04',
  })
  await api.change(child.id, 'link', { target_id: successor.id, relation_type: 'PRECEDES' })
  expect((await api.get(successor.id)).relations).toContainEqual(
    expect.objectContaining({ target_id: child.id, relation_type: 'FOLLOWS' }),
  )

  await page.goto('/project')
  await page.getByRole('link', { name: 'Gérer les projets' }).click()
  await page.getByRole('button', { name: 'Afficher ou masquer les tâches de Ateliers' }).click()
  await expect(page.getByRole('link', { name: draftTitle, exact: true })).toBeVisible()
  await page.getByRole('button', { name: 'Nouveau projet' }).click()
  await dialog.getByLabel('Nom du projet').fill('Visites')
  await submit(page, 'save_project', dialog.getByRole('button', { name: 'Enregistrer' }))
  await page.getByRole('button', { name: 'Ouvrir les tâches de Visites' }).click()
  const selector = page.getByRole('combobox', { name: 'Projet', exact: true })
  await expect(page.getByText('Visites', { exact: true })).toBeVisible()
  await expect(page.getByRole('link', { name: draftTitle, exact: true })).toHaveCount(0)
  await selector.click()
  await page.getByRole('option', { name, exact: true }).click()
  await page.getByRole('button', { name: `Déplier la tâche #${root.id}`, exact: true }).click()
  await expect(page.getByText(childTitle, { exact: false })).toBeVisible()
  await page.getByLabel(`Afficher la branche #${root.id}`, { exact: true }).click()
  await expect(page).toHaveURL(`/project?parent_id=${root.id}`)
  await page.getByRole('tab', { name: 'Kanban', exact: true }).click()
  const action = page.getByRole('button', { name: `Changer l’état de #${child.id}`, exact: true })
  await action.press('Enter')
  const changed = page.waitForResponse('**/api/project/transition')
  await page.getByRole('menuitem', { name: 'En cours', exact: true }).press('Enter')
  await checked(await changed)
  await expect(page.getByRole('region', { name: 'En cours', exact: true })).toContainText(childTitle)
  expect((await api.get(child.id)).status).toBe('IN_PROGRESS')
  expect((await api.get(root.id)).status).toBe('IN_PROGRESS')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.addLocatorHandler(page.locator('.q-drawer__backdrop'), backdrop =>
    backdrop.click({ position: { x: 380, y: 180 } }))
  await page.getByRole('tab', { name: 'Gantt', exact: true }).click()
  await expect(page.getByRole('alert').filter({ hasText: `Début avant la fin prévue de #${child.id}` })).toBeVisible()
  await page.getByRole('link', { name: new RegExp(childTitle) }).click()
  await expect(dialog.getByLabel('Titre de la tâche', { exact: true })).toHaveValue(childTitle)
  await dialog.getByRole('button', { name: /Temps passé/ }).click()
  const time = page.getByRole('dialog', { name: 'Temps passé', exact: true })
  await expect(time).toContainText('Heures')
  await time.getByLabel('Date', { exact: true }).fill('2034-05-03')
  await time.getByLabel('Durée', { exact: true }).fill('0.5')
  await submit(page, 'time', time.getByRole('button', { name: 'Enregistrer la durée', exact: true }))
  const table = time.getByRole('table')
  await expect(table.getByRole('cell', { name: '30 min', exact: true })).toBeVisible()
  await time.getByRole('combobox', { name: 'Unité' }).click()
  await page.getByRole('option', { name: 'Minutes', exact: true }).click()
  await time.getByLabel('Date', { exact: true }).fill('2034-05-01')
  await time.getByLabel('Durée', { exact: true }).fill('15')
  await submit(page, 'time', time.getByRole('button', { name: 'Enregistrer la durée' }))
  await expect(table.getByRole('row').filter({ hasText: /\d+ min/ })).toHaveText([/30 min/, /15 min/])
  await page.keyboard.press('Escape')
  await expect(time).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(dialog).toHaveCount(0)
  await expect(page).toHaveURL(`/project?parent_id=${root.id}`)
  await expect(page.getByRole('tab', { name: 'Gantt', exact: true })).toHaveAttribute('aria-selected', 'true')
  expect(await api.get(root.id)).toMatchObject({ minutes: 0, total_minutes: 45 })
  await errors.settle()
  await page.goto('/')
  await home.getByText('Voir toutes mes tâches', { exact: true }).click()
  await expect(page).toHaveURL(/\/project\?.*mine=1/)
  await expect(page.getByText(childTitle, { exact: false })).toBeVisible()
  await errors.settle()
  expect(errors()).toEqual([])
})

test('revoking project access removes task metadata from Documents, exports and Discussion', async ({ page, request }) => {
  test.setTimeout(120_000)
  const errors = collectPageErrors(page)
  const { user, authorization, fixture } = await signIn(page, request)
  const { email, password } = await seedAccount()
  const session = await checked(await request.post('/api/auth/login-json', { data: { email, password } }))
  const owner = project(request, headers(session))
  const { id: project_id } = await owner.createProject('Rencontre')
  const branch = await owner.create({ project_id, title: 'Dossier de la rencontre' })
  const title = 'Rencontre réservée au groupe'
  const child = await owner.create({ parent_id: branch.id, title })
  const topic = await checked(await request.post('/api/topics', { headers: headers(session), data: {
    title: `Calendrier de la rencontre ${fixture.agent_id}`, keywords: [],
  } }))
  await owner.change(child.id, 'topic', { topic_id: topic.id })
  let version = 1
  const share = grants => owner.shareProject(project_id, version++, grants)
  await share([
    { kind: 'user', id: user.id, can_write: false },
    { kind: 'agent', id: fixture.agent_id, can_write: false },
  ])
  await errors.settle()
  await page.goto(`/topic/${topic.id}`)
  await page.getByRole('tab', { name: 'Tâches', exact: true }).click()
  await page.getByText(title, { exact: false }).click()
  await expect(page.getByRole('dialog')).toContainText(title)
  await expect(page).toHaveURL(`/topic/${topic.id}`)
  await expect(page.getByRole('dialog').getByLabel('Titre de la tâche', { exact: true })).toHaveCount(0)
  const uri = `galaris://project_task/${child.id}`
  const room = fixture.rooms[0]
  const message = await checked(await request.post(`/api/chat/rooms/${room}/messages`, {
    headers: authorization, data: { client_message_id: randomUUID(), text: uri },
  }))
  await checked(await request.post(`/api/__test/release/${room}`))
  const discussion = page.locator(`[data-message-id="${message.id}"] .project-resource-card`)
  await errors.settle()
  await page.goto(`/chat?room=${room}`)
  await expect(discussion).toContainText(title)
  const document = await checked(await createDocument(request, { headers: authorization, data: {
    owner_agent_id: fixture.agent_id, title: 'Calendrier de la rencontre',
    payload: { text: `<p>Ordre du jour</p><blockquote class="galaris-link-card" data-resource-mode="card"><p><a href="${uri}">#${child.id}</a></p></blockquote>` },
  } }))
  await errors.settle()
  await page.goto(`/documents?document_id=${document.id}`)
  const editor = page.locator('[data-editor-surface]')
  const card = editor.locator('.project-resource-card')
  await expect(card).toContainText(title)
  const saved = page.waitForResponse(response => response.request().method() === 'PATCH'
    && new URL(response.url()).pathname === `/api/documents/${document.id}`)
  await editor.focus()
  await editor.press('Control+Home')
  await page.keyboard.insertText('Annexe ')
  await checked(await saved)
  const stored = await checked(await request.get(`/api/documents/${document.id}`, { headers: authorization }))
  expect(stored.item.payload.text).toContain(uri)
  expect(stored.item.payload.text).not.toContain(title)

  await share([])
  const denied = await request.post('/api/project/get', { headers: authorization, data: { id: child.id } })
  expect([403, 404]).toContain(denied.status())
  expect(await denied.text()).not.toContain(title)
  // Export the still-open document to catch a snapshot that reuses stale metadata.
  const exported = page.waitForResponse(`**/api/documents/${document.id}/export-pdf`)
  const download = page.waitForEvent('download')
  await page.getByRole('button', { name: 'Exporter en PDF', exact: true }).click()
  const pdf = await exported
  expect(pdf.ok()).toBeTruthy()
  const snapshot = pdf.request().postDataJSON().html
  expect(snapshot).toContain('Tâche indisponible')
  expect(snapshot).not.toContain(title)
  expect(await (await download).failure()).toBeNull()
  await page.reload()
  await expect(card).toContainText('Tâche indisponible')
  await expect(editor).toContainText('Annexe')
  await expect(editor).not.toContainText(title)
  await errors.settle()
  await page.goto(`/chat?room=${room}`)
  await expect(discussion).toContainText('Tâche indisponible')
  await expect(page.locator(`[data-message-id="${message.id}"]`)).not.toContainText(title)
  await errors.settle()
  await page.goto(`/topic/${topic.id}`)
  await page.getByRole('tab', { name: 'Tâches', exact: true }).click()
  await expect(page.getByText('Aucune tâche', { exact: true })).toBeVisible()
  await expect(page.getByText(title, { exact: false })).toHaveCount(0)
  expect(errors()).toEqual([])
})

test('successful work remains attributed without closing its task or counting declared time as runtime', async ({ page, request }) => {
  const errors = collectPageErrors(page)
  test.setTimeout(120_000)
  const { fixture, authorization } = await signIn(page, request, 'project-chat')
  const api = project(request, authorization)
  const { id: project_id } = await api.createProject('Propositions')
  const { id } = await api.create({ project_id, title: 'Évaluer les propositions' })
  await api.change(id, 'time', { spent_on: '2026-03-01', duration_minutes: 45 })
  const work = await checked(await request.post('/api/work', { headers: authorization, data: {
    label: 'Synthèse des propositions', objective: '<p>Comparer les options proposées.</p>',
    agent_id: fixture.agent_id, status: 'SUCCESS', project_task_uri: `galaris://project_task/${id}`,
  } }))
  const task = await api.get(id)
  expect(task).toMatchObject({ status: 'NEW', progress: 0, minutes: 45 })
  expect(task.report.works).toContainEqual(expect.objectContaining({ id: work.id, status: 'SUCCESS' }))
  expect(task.report.missing_evidence).toBe(true)
  expect(task.report.duration_seconds).toBeNull()
  await errors.settle()
  await page.goto(`/project/${id}`)
  await expect(page.getByRole('tab', { name: 'Notes', exact: true })).toHaveAttribute('aria-selected', 'true')
  await page.getByRole('tab', { name: 'Exécution', exact: true }).click()
  await expect(page.getByText('Synthèse des propositions', { exact: true })).toBeVisible()
  await expect(page.getByText('Certaines données sont manquantes ou inaccessibles.', { exact: true })).toBeVisible()
  await expect(page.getByRole('tabpanel').locator('[data-editor-surface]')).toHaveCount(0)
  await page.getByRole('tab', { name: 'Notes', exact: true }).click()
  const discussion = page.getByRole('tabpanel')
  await discussion.locator('[data-editor-surface]').fill('Merci de vérifier ces propositions.')
  await submit(page, 'comment', discussion.getByRole('button', { name: 'Publier', exact: true }))
  await expect(discussion.getByRole('log')).toContainText('Merci de vérifier ces propositions.')

  const context = encodeURIComponent(task.resource_uri)
  const choices = async path => checked(await request.get(`/api/chat/${path}?object_uri=${context}`, { headers: authorization }))
  expect((await choices('rooms')).total).toBe(0)
  expect((await choices('recipients')).agents).toEqual([])
  await api.shareProject(project_id, 1, [{ kind: 'agent', id: fixture.agent_id, can_write: true }])
  expect((await choices('recipients')).agents.map(agent => agent.agent_id)).toEqual([fixture.agent_id])
  await page.getByRole('tab', { name: 'Conversation', exact: true }).click()
  const panel = page.getByRole('region', { name: 'Conversation', exact: true })
  await panel.getByRole('combobox', { name: 'Ouvrir une conversation' }).press('ArrowDown')
  const remembered = page.waitForResponse(response => response.request().method() === 'PUT'
    && response.url().includes('/api/chat/objects/'))
  await page.getByRole('option').first().click()
  await checked(await remembered)
  const composer = panel.locator('.composer-fields textarea')
  await expect(composer).toBeVisible()
  await page.reload()
  await page.getByRole('tab', { name: 'Conversation', exact: true }).click()
  await composer.fill('Publie un commentaire sur la tâche ouverte.')
  const sent = page.waitForResponse(response => response.request().method() === 'POST'
    && /\/api\/chat\/rooms\/[^/]+\/messages$/.test(new URL(response.url()).pathname))
  await composer.press('Enter')
  await checked(await sent)
  await expect(composer).toHaveValue('')
  await expect(composer).toBeFocused()
  await expect.poll(async () => (await api.get(id)).comments.some(comment =>
    comment.author_agent_id === fixture.agent_id && comment.content.includes('propositions ont été examinées')), { timeout: 45_000 }).toBe(true)
  await page.getByRole('tab', { name: 'Notes', exact: true }).click()
  await expect(discussion.getByRole('log')).toContainText('Les propositions ont été examinées.')
  const updated = await api.get(id)
  expect(updated.report.works).toHaveLength(1)
  expect(updated.status).toBe('NEW')
  await errors.settle()
  expect(errors()).toEqual([])
})

test('project preferences persist a reordered catalog and reject a stale move', async ({ page, request }) => {
  const { authorization } = await signIn(page, request)
  const suffix = randomUUID().slice(0, 8)
  const first = 'Atelier ' + suffix
  const second = 'Planification ' + suffix
  const renamed = 'Préparation ' + suffix
  await page.goto('/params')
  await page.getByRole('main').getByRole('link', { name: /Gestion de projet/ }).click()
  const categories = page.getByRole('tab', { name: 'Catégories', exact: true })
  await categories.click()
  const dialog = page.getByRole('dialog')
  const save = dialog.getByRole('button', { name: 'Enregistrer', exact: true })
  for (const [prefix, label] of [['A', first], ['B', second]]) {
    await page.getByRole('button', { name: 'Ajouter une valeur' }).click()
    await dialog.getByLabel('Code', { exact: true }).fill(prefix + suffix)
    await dialog.getByLabel('Libellé', { exact: true }).fill(label)
    await submit(page, 'configure', save)
    await expect(page.getByText(label, { exact: true })).toBeVisible()
  }
  const catalog = async () => (await checked(await request.post('/api/project/catalog', {
    headers: authorization, data: {},
  }))).categories
  const before = await catalog()
  const handles = name => page.getByRole('button', { name: 'Déplacer ' + name, exact: true })
  const moved = page.waitForResponse('**/api/project/reorder')
  await handles(second).dragTo(handles(first))
  await checked(await moved)
  const stale = await request.post('/api/project/reorder', { headers: authorization, data: {
    catalog: 'categories', expected: before.map(item => item.id), from: before.length - 1, to: before.length - 2,
  } })
  expect(stale.status()).toBe(409)
  await page.getByRole('button', { name: 'Modifier ' + second }).press('Enter')
  await dialog.getByLabel('Libellé', { exact: true }).fill(renamed)
  await submit(page, 'configure', save)
  await page.reload()
  await categories.click()
  await expect(handles(renamed)).toBeVisible()
  expect((await catalog()).slice(-2).map(item => item.label)).toEqual([renamed, first])
  const restored = page.waitForResponse('**/api/project/reorder')
  await handles(renamed).press('ArrowDown')
  await checked(await restored)
  expect((await catalog()).slice(-2).map(item => item.label)).toEqual([first, renamed])
})
