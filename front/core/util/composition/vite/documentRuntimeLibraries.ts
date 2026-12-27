import { build } from 'esbuild'
import type { Plugin } from 'vite'
import { threeAddons } from '../../threeAddons'

/** Bundle pinned, local libraries into the opaque runtime; documents need no CDN. */
export function documentRuntimeLibraries(): Plugin {
  const id = '\0galaris:document-three'
  let bundled: Promise<string> | undefined
  return {
    name: 'galaris-document-libraries',
    resolveId: source => source === 'virtual:galaris-document-three' ? id : undefined,
    async load(source) {
      if (source !== id) return
      bundled ??= build({
        stdin: {
          contents: ["export * from 'three';", ...Object.keys(threeAddons).map(path =>
            `export * from 'three/addons/${path}';`,
          )].join('\n'),
          resolveDir: process.cwd(), loader: 'js',
        },
        bundle: true, write: false, format: 'iife', globalName: 'THREE', minify: true,
        footer: { js: `Object.defineProperty(globalThis, '__galarisDocumentThree', { value: Object.freeze({
          three: THREE,
          ${Object.values(threeAddons).map(name =>
            `${name}: Object.freeze({ ${name}: THREE.${name}${name === 'FontLoader' ? ', Font: THREE.Font' : ''} })`,
          ).join(',\n')}
        }) });` },
      }).then(result => result.outputFiles[0]!.text)
      return 'export default ' + JSON.stringify(await bundled)
    },
  }
}
