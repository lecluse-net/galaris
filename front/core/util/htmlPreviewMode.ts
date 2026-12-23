type PreviewMode = 'static' | 'graphic' | 'attachment'

const graphicTags = new Set('div span main section article header footer p h1 h2 h3 h4 strong b em i small br button canvas style script'.split(' '))
const graphicAttributes = new Set('id class style title role width height type disabled tabindex'.split(' '))

// This only selects the presentation. Executable graphics still require the
// isolated viewer with its own CSP, opaque origins and no host connection.
export function htmlPreviewMode(source: string): PreviewMode {
  const template = document.createElement('template')
  template.innerHTML = source
  const root = template.content
  if (root.querySelector('iframe, frame, object, embed, link, base, meta[http-equiv], script[src], [srcset], [action], [formaction]')) return 'attachment'
  const elements = [...root.querySelectorAll('*')]
  for (const element of elements) {
    for (const { name, value } of element.attributes) {
      if (/^on/i.test(name) || (name === 'src' && !/^data:image\/(png|jpeg|gif|webp);base64,/i.test(value))
        || (name.endsWith('href') && !value.startsWith('#'))) return 'attachment'
    }
  }
  if (!root.querySelector('script')) return 'static'
  if (!/<\/script\s*>/i.test(source)) return 'attachment'
  if (elements.some(element => element.namespaceURI !== 'http://www.w3.org/1999/xhtml'
    || !graphicTags.has(element.localName)
    || [...element.attributes].some(({ name }) => !graphicAttributes.has(name)
      && !name.startsWith('aria-') && !name.startsWith('data-')))) return 'attachment'
  const code = [...root.querySelectorAll('script')].map(script => script.textContent).join('\n')
  const graphic = /\b(?:THREE|__galarisDocumentThree)\b/.test(code) && /\bWebGLRenderer\b/.test(code)
    || (root.querySelector('canvas') && /\bgetContext\s*\(/.test(code))
  if (!graphic || /https?:|@import|url\s*\(/i.test(source)) return 'attachment'
  if (/\b(?:fetch|XMLHttpRequest|navigator|WebSocket|EventSource|Worker|import|eval|Function|postMessage|opener|location|cookie|localStorage|sessionStorage|indexedDB|open|innerHTML|outerHTML|src|href)\b/.test(code)) return 'attachment'
  return 'graphic'
}
