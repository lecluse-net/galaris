import { modules } from './modules'

// Chat can still offer the original attachment without the document runtime.
export const renderGraphic = modules.includes('app/document')
  ? async (html: string, dark: boolean) => {
    const { isolatedGraphic } = await import('./app/document/facade')
    return isolatedGraphic(html, dark)
  }
  : undefined
