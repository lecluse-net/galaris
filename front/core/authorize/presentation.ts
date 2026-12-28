import { i18n } from '@/core/i18n'

const authorizationOrder = ['allow_always', 'allow', 'deny', 'deny_always']

/** Keep the original options and ids intact, including on requests already in progress. */
export function orderedAuthorizationOptions<T extends { id: string }>(options: T[]): T[] {
  if (!options.every(option => authorizationOrder.includes(option.id))) return options
  return [...options].sort((a, b) => authorizationOrder.indexOf(a.id) - authorizationOrder.indexOf(b.id))
}

export interface AuthorizeLabel {
  code: string
  display_name?: string | null
}

/**
 * Resolve reference-data labels that contain an i18n key while preserving
 * administrator-defined free text and the technical code fallback.
 */
export function localizedAuthorizeLabel(item: AuthorizeLabel): string {
  const label = item.display_name?.trim()
  if (!label) return item.code
  return i18n.global.te(label) ? i18n.global.t(label) : label
}

/** Only software-provided category labels carry a translation key. */
export function localizedPrivilegeListLabel(item: {
  display_name: string
  translation_key?: string | null
}): string {
  const key = item.translation_key
  return key && key === item.display_name && i18n.global.te(key)
    ? i18n.global.t(key)
    : item.display_name
}
