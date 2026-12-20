import { privileges } from '@/core/authorize'
import type { RefreshedPrivilege } from '@/core/util/facade'

/** Agent, Chat and shared owner controls use different authorized projections.
 * The server still checks team membership and ownership for the individual agent. */
export function canRecheckAgentPortrait(refreshed: RefreshedPrivilege | undefined, dialogue = false): boolean {
  if (!refreshed) return false
  const management = refreshed(privileges.AGENT_MANAGE_ALL)
  if (dialogue) return refreshed(privileges.CHAT_ACCESS) === 'retained' && management !== 'revoked'
  const teams = refreshed(privileges.TEAM_ACCESS)
  if (teams === 'retained' || management === 'retained') return true
  return !teams && !management && refreshed(privileges.AGENT_ACCESS) === 'retained'
}
