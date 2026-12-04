import { defineStore } from 'pinia'
import { hasStoreCatalogueRead, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { resetDocumentFormatCatalogue, setDocumentFormatCatalogue } from '../documentFormats'
import type { DocumentFormatDescriptor } from '../formatRegistry'
import { documentService, type DocumentImportFormats } from '../services/documentService'

export const useDocumentFormatStore = withSessionScope(defineStore('document-formats', {
  state: () => ({ formats: [] as DocumentFormatDescriptor[], importFormats: null as DocumentImportFormats | null }),
  actions: {
    loadFormats(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'formats', async current => {
        const formats = await documentService.readFormats()
        if (current()) {
          setDocumentFormatCatalogue(formats)
          this.formats = formats
        }
      }, force, () => { this.formats = []; resetDocumentFormatCatalogue() })
    },
    loadImportFormats(force = false): Promise<void> {
      return loadStoreCatalogue(this, 'import-formats', async current => {
        const formats = await documentService.readImportFormats()
        if (current()) this.importFormats = formats
      }, force, () => { this.importFormats = null })
    },
  },
}), {
  reset(store) { store.$reset(); resetDocumentFormatCatalogue() },
  subscribe(store) {
    return onSessionReadInvalidation('document-formats', () => {
      if (hasStoreCatalogueRead(store, 'import-formats')) void store.loadImportFormats(true).catch(() => undefined)
      if (hasStoreCatalogueRead(store, 'formats')) void store.loadFormats(true).catch(() => undefined)
    })
  },
})
