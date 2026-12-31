import type { Component } from 'vue'

export interface WorkingDocumentSnapshot {
  id: string
  title: string
  media_type?: string
  content_profile?: 'rich-text' | 'document'
  content_profile_version?: number | null
  revision: number
  updated_at: string | null
  payload: { text?: string | null }
}

export interface WorkingDocumentEditorContribution {
  component: Component
  dialogComponent?: Component
  iconComponent?: Component
  thumbnailComponent?: Component
  formats?: () => Promise<readonly { code: string; label: string }[]>
  search: (query: string, limit: number, offset: number) => Promise<WorkingDocumentSearchPage>
  resolve: (id: string) => Promise<{ item: WorkingDocumentSnapshot; agentId: number | null }>
}

export interface WorkingDocumentReference { id: string; title: string }
export interface WorkingDocumentSearchPage { items: WorkingDocumentReference[]; total: number }

let provider: WorkingDocumentEditorContribution | undefined
export let workingDocumentEditor: Component | undefined
export let workingDocumentDialog: Component | undefined
export let workingDocumentIcon: Component | undefined
export let workingDocumentThumbnail: Component | undefined

export function configureDocumentEditors(items: WorkingDocumentEditorContribution[]) {
  provider = items[0]
  workingDocumentEditor = items.find(item => item.component)?.component
  workingDocumentDialog = items.find(item => item.dialogComponent)?.dialogComponent
  workingDocumentIcon = items.find(item => item.iconComponent)?.iconComponent
  workingDocumentThumbnail = items.find(item => item.thumbnailComponent)?.thumbnailComponent
}

export async function resolveWorkingDocument(id: string): Promise<{ item: WorkingDocumentSnapshot; agentId: number | null }> {
  if (!provider) throw new Error('Document provider unavailable')
  return provider.resolve(id)
}

export async function searchWorkingDocuments(query: string, limit = 50, offset = 0): Promise<WorkingDocumentSearchPage> {
  if (!provider) throw new Error('Document provider unavailable')
  return provider.search(query, limit, offset)
}

export async function workingDocumentFormats(): Promise<readonly { code: string; label: string }[]> {
  return provider?.formats?.() ?? []
}
