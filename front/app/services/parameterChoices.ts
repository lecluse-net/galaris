import type { ConnectionParamOption } from './services/serviceApi'

export interface ServiceParameterChoices {
  loadUserOptions(): Promise<ConnectionParamOption[]>
}

let provider: (() => Promise<ServiceParameterChoices>) | undefined

export function configureServiceParameterChoices(load?: () => Promise<ServiceParameterChoices>) {
  provider = load
}

export async function loadServiceUserOptions(): Promise<ConnectionParamOption[]> {
  if (!provider) throw new Error('Service parameter choices provider unavailable')
  return (await provider()).loadUserOptions()
}
