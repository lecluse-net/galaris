import { htmlPreviewMode } from '@/core/util/facade'

export { documentService, DatasetDocumentRedirect } from './services/documentService'

/** Build the isolated viewer without opening a document or connecting a dataset port. */
export async function isolatedGraphic(html: string, dark: boolean): Promise<string> {
  const [{ prepareDocumentAppLibraries }, { appSandboxDocument }] = await Promise.all([
    import('./documentAppLibraries'), import('./documentAppSandbox'),
  ])
  const { app, threeSource } = await prepareDocumentAppLibraries({ id: 'preview', title: 'Preview', html }, { inlinePreview: true })
  // Check the exact copy that will run. Any unresolved external script keeps
  // the original HTML in the attachment viewer.
  if (htmlPreviewMode(app.html ?? '') !== 'graphic') return ''
  return appSandboxDocument(app, threeSource, dark)
}
