export interface PersonalConnection {
    id: number
    user_id: number
    service_id: number
    service_label: string
    service_code: string
    active: boolean
    params: Record<string, unknown>
    configured_params: string[]
}

export type FileGrant = {
    connection_id: number
    service_code: string
    locator: string
    can_write: boolean
    kind: 'file_folder' | 'file'
}

interface Accounts {
  list(signal: AbortSignal, activeOnly: boolean, managed: boolean): Promise<PersonalConnection[]>
  users(signal: AbortSignal): Promise<{ id: number; label: string }[]>
  sharedFiles(signal: AbortSignal): Promise<FileGrant[]>
}

export let personalConnections: Accounts
export let connectionsChanged: string
export function configureAccounts(event: string, accounts: Accounts) {
  connectionsChanged = event
  personalConnections = accounts
}
