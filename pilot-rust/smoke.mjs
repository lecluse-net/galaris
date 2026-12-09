import { randomUUID } from 'node:crypto'
import { createRequire } from 'node:module'
import { connect, createServer } from 'node:net'
import { resolve } from 'node:path'

const require = createRequire(resolve(process.cwd(), 'package.json'))
const { chromium, expect } = require('@playwright/test')
const port = Number(process.env.PILOT_PORT)
const origin = `http://localhost:${port}`
const room = process.env.PILOT_ROOM
const run = randomUUID().slice(0, 8)
const reply = 'Réponse de démonstration Rust. Le fournisseur de ce pilote est simulé.'
const matches = (route, method) => response => new URL(response.url()).pathname === route
  && response.request().method() === method

// Keep the same origin as the host URL inside the frontend's network namespace.
const gateway = createServer(client => {
  const nginx = connect(8484, '127.0.0.1')
  client.on('error', () => nginx.destroy())
  nginx.on('error', () => client.destroy())
  client.pipe(nginx).pipe(client)
})
if (port !== 8484) {
  await new Promise((ok, reject) => {
    gateway.once('error', reject)
    gateway.listen(port, 'localhost', ok)
  })
}

async function login(page, email, password) {
  const prompt = page.locator('body:not(:has(.q-menu:visible, [role="dialog"]:visible, [role="menu"]:visible, [role="listbox"]:visible)) .chat-notification-prompt')
  await page.addLocatorHandler(prompt, item => item.getByRole('button', { name: /^(Plus tard|Later)$/ }).click())
  await page.goto('/user/login')
  await page.locator('input[type=email]').fill(email)
  await page.locator('input[type=password]').fill(password)
  const result = page.waitForResponse(matches('/api/auth/login-json', 'POST'))
  await page.locator('button[type=submit]').click()
  expect((await result).status(), 'Connexion par le formulaire').toBe(200)
  await expect(page.locator('input[type=password]')).toHaveCount(0, { timeout: 15_000 })
}

let browser
try {
  browser = await chromium.launch({ args: ['--no-sandbox'] })
  const session = await browser.newContext({ baseURL: origin, locale: 'fr-FR' })
  const page = await session.newPage()
  page.setDefaultTimeout(18_000)
  await login(page, process.env.PILOT_USER, process.env.PILOT_PASSWORD)
  const dashboard = page.waitForResponse(matches('/api/dashboard', 'GET'))
  await page.goto('/dashboard')
  expect((await dashboard).status(), 'Chargement du tableau de bord').toBe(200)
  await expect(page.getByText(/^(Dépense mensuelle|Monthly spend)$/)).toBeVisible()
  console.log('OK Connexion et tableau de bord')

  await page.goto(`/chat?room=${room}`)
  const input = page.locator('.composer-fields textarea')
  const replies = page.locator('.message-row[data-message-id]').filter({ hasText: reply })
  const prompt = `Essai Chat Rust ${run}`
  await expect(input).toBeVisible()
  const seen = await replies.evaluateAll(rows => rows.map(row => row.getAttribute('data-message-id')))
  await input.fill(prompt)
  const sent = page.waitForResponse(matches(`/api/chat/rooms/${room}/messages`, 'POST'))
  await input.press('Enter')
  expect((await sent).ok(), 'Envoi du message').toBe(true)
  const newReplyId = async () => replies.evaluateAll((rows, previous) => rows
    .map(row => row.getAttribute('data-message-id')).find(id => !previous.includes(id)), seen)
  await expect.poll(newReplyId, { timeout: 50_000, message: 'Réponse Rig persistée dans Chat' }).toBeTruthy()
  const id = await newReplyId()
  await page.reload()
  await expect(page.locator('.message-row').filter({ hasText: prompt })).toBeVisible({ timeout: 15_000 })
  await expect(page.locator(`[data-message-id="${id}"]`).filter({ hasText: reply })).toBeVisible()
  console.log('OK Chat, réponse simulée via Rig et relecture après rechargement')

  await page.goto('/documents')
  await page.getByRole('button', { name: /^(Créer un document à la racine|Create document at root)$/ }).click()
  await page.getByRole('menuitem', { name: /^(Format Texte|Text format)$/ }).click()
  const dialog = page.getByRole('dialog')
  const title = `Document pilote Rust ${run}`
  const body = `Contenu de démonstration conservé ${run}`
  await dialog.getByRole('textbox', { name: /^(Titre|Title)$/ }).fill(title)
  const create = dialog.getByRole('button', { name: /^(Créer|Create)$/ })
  await expect(create, 'Le propriétaire du nouveau document est disponible').toBeEnabled()
  const [creation, placement] = await Promise.all([
    page.waitForResponse(matches('/api/documents', 'POST')),
    page.waitForResponse(response => /^\/api\/documents\/[^/]+\/tags$/.test(new URL(response.url()).pathname)
      && response.request().method() === 'PUT'),
    create.click(),
  ])
  expect(creation.status(), 'Création du document Texte').toBe(201)
  const doc = await creation.json()
  expect(doc.document_format).toBe('text')
  expect(new URL(placement.url()).pathname).toBe(`/api/documents/${doc.id}/tags`)
  expect(placement.status(), 'Classement à la racine').toBe(204)
  const editor = page.locator('[data-editor-surface]')
  await expect(editor).toBeVisible({ timeout: 15_000 })
  const saved = page.waitForResponse(matches(`/api/documents/${doc.id}`, 'PATCH'))
  await editor.click()
  await page.keyboard.insertText(body)
  await expect(editor).toContainText(body)
  await page.getByRole('textbox', { name: /^(Titre|Title)$/ }).click()
  expect((await saved).ok(), 'Enregistrement du contenu').toBe(true)
  await page.goto(`/documents?document_id=${doc.id}`)
  await expect(editor).toContainText(body, { timeout: 15_000 })
  console.log('OK Document Texte créé, modifié et rouvert')

  const documentPanels = await page.evaluate(async id => {
    const token = localStorage.getItem('access_token')
    if (!token) throw new Error('Session de l’éditeur absente')
    const headers = { Authorization: `Bearer ${token}` }
    const [sharing, attachments] = await Promise.all(['sharing', 'attachments'].map(panel =>
      fetch(`/api/documents/${id}/${panel}`, { headers }),
    ))
    return {
      sharing: sharing.status, attachments: attachments.status,
      canManage: sharing.ok && (await sharing.json()).can_manage,
      files: attachments.ok ? (await attachments.json()).length : null,
    }
  }, doc.id)
  expect(documentPanels).toEqual({ sharing: 200, attachments: 200, canManage: true, files: 0 })

  const openSummary = page.getByRole('button', { name: /^(Voir le résumé|View summary)$/ })
  const summaryPanel = page.getByRole('region', { name: /^(Résumé|Summary)$/ })
  const summaryEditor = summaryPanel.locator('[data-editor-surface]')
  const summaryText = `Résumé manuel du pilote ${run}`
  await openSummary.click()
  await expect(summaryEditor).toBeVisible()
  await summaryEditor.click()
  await page.keyboard.insertText(summaryText)
  const [summarySaved] = await Promise.all([
    page.waitForResponse(matches(`/api/documents/${doc.id}/summary`, 'PUT')),
    summaryPanel.getByRole('button', { name: /^(Enregistrer le résumé|Save summary)$/ }).click(),
  ])
  expect(summarySaved.status(), 'Enregistrement du résumé manuel').toBe(200)
  await page.reload()
  await expect(editor).toContainText(body)
  await openSummary.click()
  await expect(summaryEditor).toContainText(summaryText)
  await summaryPanel.getByRole('button', { name: /^(Revenir au document|Back to document)$/ }).click()
  await expect(editor).toContainText(body)
  console.log('OK Résumé manuel enregistré et rouvert sans changer le document')

  const [createdFolder] = await Promise.all([
    page.waitForResponse(matches('/api/documents/tags', 'POST')),
    page.getByRole('button', { name: /^(Créer un dossier|Create a folder)$/ }).click(),
  ])
  expect(createdFolder.status(), 'Création du dossier depuis la bibliothèque').toBe(200)
  const folderId = (await createdFolder.json()).id
  const folderName = `Dossier Rust ${run}`
  const folderInput = page.getByRole('textbox', { name: /^(Nom|Name)$/ })
  await expect(folderInput).toBeFocused()
  await folderInput.fill(folderName)
  const [renamedFolder] = await Promise.all([
    page.waitForResponse(matches(`/api/documents/tags/${folderId}`, 'PUT')),
    folderInput.press('Enter'),
  ])
  expect(renamedFolder.status(), 'Renommage du dossier').toBe(200)
  await page.reload()
  await expect(page.getByRole('tree').getByText(folderName, { exact: true })).toBeVisible()
  console.log('OK Dossier créé, renommé et retrouvé dans la bibliothèque')

  const logicalMove = await page.evaluate(async ({ id, folder }) => {
    const token = localStorage.getItem('access_token')
    if (!token) throw new Error('Session de l’éditeur absente')
    const headers = { Authorization: `Bearer ${token}`, 'Content-Type': 'application/json' }
    const path = `/api/documents/${id}`
    const before = (await (await fetch(path, { headers })).json()).item
    const moved = await fetch(`${path}/folder`, {
      method: 'PATCH', headers,
      body: JSON.stringify({ folder, expected_revision: before.revision, expected_lock_version: before.lock_version }),
    })
    if (!moved.ok) return { status: moved.status }
    const after = await moved.json()
    const root = await fetch('/api/documents/library', {
      method: 'POST', headers,
      body: JSON.stringify({ classification: 'root', document_ids: [id] }),
    })
    return {
      status: moved.status,
      folder: after.metadata.document_path,
      revisionPreserved: after.revision === before.revision && after.content_hash === before.content_hash,
      rootPreserved: root.ok && (await root.json()).entries.some(entry => entry.item.id === id),
    }
  }, { id: doc.id, folder: `Pilote/${run}` })
  expect(logicalMove).toEqual({ status: 200, folder: `Pilote/${run}`, revisionPreserved: true, rootPreserved: true })
  console.log('OK Dossier logique modifié par API, contenu et classement à la racine conservés')

  const reader = await browser.newContext({ baseURL: origin, locale: 'fr-FR' })
  const readerPage = await reader.newPage()
  readerPage.setDefaultTimeout(18_000)
  await login(readerPage, process.env.PILOT_READER, process.env.PILOT_READER_PASSWORD)
  const denial = await readerPage.evaluate(async id => {
    const token = localStorage.getItem('access_token')
    if (!token) throw new Error('Session du lecteur absente')
    const headers = { Authorization: `Bearer ${token}` }
    const [response, owners, library] = await Promise.all([
      fetch(`/api/documents/${id}`, { headers }), fetch('/api/documents/owner-options', { headers }),
      fetch('/api/documents/library', {
        method: 'POST', headers: { ...headers, 'Content-Type': 'application/json' },
        body: JSON.stringify({ document_ids: [id] }),
      }),
    ])
    return {
      status: response.status, text: await response.text(), ownerOptionsStatus: owners.status,
      libraryStatus: library.status, entries: library.ok ? (await library.json()).entries.length : null,
    }
  }, doc.id)
  expect(denial.status, 'Un autre compte ne peut pas lire le document privé').toBe(403)
  expect(denial.text).not.toContain(body)
  expect(denial.ownerOptionsStatus, 'Un lecteur ne peut pas énumérer les propriétaires').toBe(403)
  expect(denial.libraryStatus, 'Le lecteur dispose bien d’un accès à la bibliothèque').toBe(200)
  expect(denial.entries, 'Le document privé est exclu de la bibliothèque du lecteur').toBe(0)
  console.log('OK Refus de lecture à un autre compte connecté')

  await page.goto('/memory/contacts')
  await page.getByRole('button', { name: /^(Ajouter un contact|Add contact)$/ }).click()
  const contactName = `Contact pilote ${run}`
  const editedContact = `Contact Rust ${run}`
  const address = `contact-pilote-${run}@example.org`
  const nameInput = dialog.getByLabel(/^(Nom affiché|Display name)$/)
  await nameInput.fill(contactName)
  await dialog.getByLabel(/^(Adresse mail|Email address)$/).fill(address)
  const [createdContact] = await Promise.all([
    page.waitForResponse(matches('/api/contacts', 'POST')),
    dialog.getByRole('button', { name: /^(Créer le contact|Create contact)$/ }).click(),
  ])
  expect(createdContact.status(), `Création du contact (${await createdContact.text()})`).toBe(201)
  const contact = await createdContact.json()
  const editContact = name => page.getByRole('button', {
    name: new RegExp(`^(Modifier le contact|Edit contact) ${name}$`),
  })
  await editContact(contactName).click()
  await nameInput.fill(editedContact)
  const [patchedContact] = await Promise.all([
    page.waitForResponse(matches(`/api/contacts/${contact.memory_item_id}`, 'PATCH')),
    dialog.getByRole('button', { name: /^(Enregistrer|Save)$/ }).click(),
  ])
  expect(patchedContact.status(), 'Modification du contact').toBe(200)
  await expect(dialog).toHaveCount(0)
  await page.reload()
  await editContact(editedContact).click()
  await expect(nameInput).toHaveValue(editedContact)
  await expect(dialog.getByText(address, { exact: true })).toBeVisible()
  const forbiddenContact = await readerPage.evaluate(async id => {
    const token = localStorage.getItem('access_token')
    return (await fetch(`/api/contacts/${id}`, {
      headers: { Authorization: `Bearer ${token}` },
    })).status
  }, contact.memory_item_id)
  expect(forbiddenContact, 'Carnet inaccessible au compte sans privilège Contact').toBe(403)
  console.log('OK Contact créé, renommé et rouvert, avec refus à un compte sans privilège')
} finally {
  await browser?.close()
  if (gateway.listening) gateway.close()
}
