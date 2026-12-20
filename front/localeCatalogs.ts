import type { Plugin } from 'vite'
import { readLocaleCatalog } from './catalogData.ts'

export function localeCatalogs(): Plugin {
  let root = process.cwd()
  let development = false
  const prefix = 'virtual:galaris-locale-'
  return {
    name: 'galaris-locale-catalogs',
    enforce: 'pre',
    configResolved(config) { root = config.root; development = config.command === 'serve' },
    resolveId(id) {
      if (id === `${prefix}en` || id === `${prefix}fr` || id === `${prefix}zh`) return '\0' + id
    },
    load(id) {
      if (!id.startsWith('\0' + prefix)) return
      const locale = id.slice(('\0' + prefix).length)
      if (development && locale !== 'en') return `export default ${JSON.stringify(`/@galaris-locales/locale-${locale}.json`)}`
      const source = JSON.stringify(readLocaleCatalog(root, locale, file => this.addWatchFile(file)))
      // The English fallback must be synchronous even when a language download fails.
      if (locale === 'en') return `export default ${source}`
      const asset = this.emitFile({ type: 'asset', name: `locale-${locale}.json`,
        originalFileName: `core/i18n/catalogs/${locale}.json`, source })
      return `export default import.meta.ROLLUP_FILE_URL_${asset}`
    },
    configureServer(server) {
      server.middlewares.use((request, response, next) => {
        const match = /^\/@galaris-locales\/locale-(fr|zh)\.json$/.exec(request.url ?? '')
        if (!match) return next()
        try {
          const source = JSON.stringify(readLocaleCatalog(root, match[1]!))
          response.setHeader('Content-Type', 'application/json; charset=utf-8')
          response.setHeader('Cache-Control', 'no-store')
          response.end(source)
        } catch (error) { next(error) }
      })
    },
  }
}
