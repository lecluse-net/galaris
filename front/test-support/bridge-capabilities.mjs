import { readdirSync, existsSync } from 'node:fs'

const directory = new URL('../bridge/', import.meta.url)
export const adapters = []
for (const name of readdirSync(directory).sort()) {
  const fixture = new URL(`${name}/tests/capabilities.mjs`, directory)
  if (existsSync(fixture)) adapters.push((await import(fixture.href)).default)
}
