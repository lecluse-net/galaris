const sourceKeys: Record<string, string> = {
  telegram: 'telegram',
  matrix: 'matrix',
  one_bot: 'oneBot',
  onebot: 'oneBot',
  whatsapp: 'whatsApp',
}

export function sourceTranslationKey(source: string): string {
  const normalized = source.trim().toLowerCase()
  return `chat.sources.${sourceKeys[normalized] ?? 'other'}`
}

export function registerSourceKeys(keys: Record<string, string>) {
  Object.assign(sourceKeys, keys)
}
