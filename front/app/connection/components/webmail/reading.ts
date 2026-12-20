import type { Preferences, Search, Summary } from '../../services/webmail'

export const labelColors = ['red', 'orange', 'green', 'blue', 'iris']
export const defaults = (): Preferences => ({
  compact: false, threads: false, textOnly: false, external: false, shortcuts: false,
  readDelay: 0, undoSeconds: 0, signature: '', templates: [], snoozed: {},
})

export function preferences(raw: Partial<Preferences>): Preferences {
  const clean = defaults()
  for (const key of ['compact', 'threads', 'textOnly', 'external', 'shortcuts'] as const) clean[key] = raw[key] === true
  for (const key of ['readDelay', 'undoSeconds'] as const) {
    const value = raw[key] ?? 0
    if (Number.isInteger(value) && value >= 0 && value <= 60) clean[key] = value
  }
  if (typeof raw.signature === 'string') clean.signature = raw.signature
  if (Array.isArray(raw.templates)) clean.templates = raw.templates.filter(x => typeof x?.body === 'string' && typeof x.name === 'string')
  clean.snoozed = Object.fromEntries(Object.entries(raw.snoozed ?? {}).filter(([, until]) => Date.parse(until) > Date.now()))
  return clean
}

export function searchTerms(filters: Search) {
  const criteria = { ...filters }
  const rest: string[] = []
  for (const token of filters.text.match(/(?:[^\s"]+|"[^"]*")+/g) ?? []) {
    const match = /^(from|to|subject|is|has|after|before):(.+)$/i.exec(token)
    const key = match?.[1]?.toLowerCase()
    const value = match?.[2]?.replace(/^"(.*)"$/, '$1')
    if (key && value) {
      if (key === 'from') { criteria.from_address = value; continue }
      if (key === 'to') { criteria.to_address = value; continue }
      if (key === 'subject') { criteria.subject = value; continue }
      if (key === 'has' && value === 'attachment') { criteria.has_attachments = true; continue }
      if (key === 'is' && ['read', 'unread'].includes(value)) { criteria.unread = value === 'unread'; continue }
      if (key === 'is' && value === 'starred') { criteria.flagged = true; continue }
      if ((key === 'after' || key === 'before') && /^\d{4}-\d\d-\d\d$/.test(value)) {
        criteria[key === 'after' ? 'since' : 'before'] = value
        continue
      }
    }
    rest.push(token)
  }
  criteria.text = rest.join(' ')
  return criteria
}

// Only join messages returned under this account's current grants. Subject
// similarity alone is not evidence that two messages belong together.
export function groupMessages(rows: Summary[]) {
  const parents = new Map<string, string>()
  function root(key: string) {
    let parent = key
    while (parents.has(parent)) parent = parents.get(parent)!
    if (key !== parent) parents.set(key, parent)
    return parent
  }
  const keys = rows.map(row => {
    const links = [row.message_id, row.in_reply_to, ...row.references ?? []]
      .flatMap(value => value?.match(/<[^<>\s]+@[^<>\s]+>/g) ?? [])
    const first = links[0] ?? row.ref
    for (const id of links) {
      const current = root(id), origin = root(first)
      if (current !== origin) parents.set(current, origin)
    }
    return first
  })
  const groups = new Map<string, Summary[]>()
  rows.forEach((row, i) => {
    const key = root(keys[i]!)
    const group = groups.get(key) ?? []
    group.push(row)
    groups.set(key, group)
  })
  return [...groups.values()]
}

export function splitHistory(text: string) {
  const start = text.search(/^(?:> ?|On .+ wrote:\s*$|Le .+ a écrit\s*:\s*$|-{2,}\s*(?:Original Message|Message d'origine)\s*-{2,})/im)
  return start > 0 && text.slice(0, start).trim() ? [text.slice(0, start).trimEnd(), text.slice(start)] : [text, '']
}
