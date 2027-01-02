import './workspaceBindings'
import { registerSourceKeys } from '@/app/chat/sourcePresentation'
import { configureCustomProviderTypes, type CustomProviderTypeContribution } from '@/app/llm/customProviderTypes'
import { configureServiceParameterChoices, type ServiceParameterChoices } from '@/app/services/parameterChoices'
import { registerConnectionParams } from '@/app/services/presentation'
import { configureWorkDiagnostics, type WorkDiagnosticsContribution } from '@/app/work/diagnostics'
import { configureProfile } from '@/core/authorize/session'
import { AccountDeletionCard, MfaSettings, PasswordSettingsForm, useAuthStore } from '@/core/user'
import { navigationIcon } from '@/core/navigation/icons'
import { modules } from '@/modules'
import { fontBrands, type FontBrand } from '@/core/util/fontBrands'
import { parameterAccess } from '@/core/params/generatedAccess'
import { configureProfiles, type ProfileContribution } from '@/core/authorize/profileContributions'
import { configureNavigation } from '@/core/navigation/composables/useNavigation'
import type { NavigationModule } from '@/core/navigation/types'
import { configureSettings, messagingBridgeSettings, type SettingsModule } from '@/core/params/bridgeSettings'
import { configureLogCleanup, type CleanupContribution } from '@/core/params/services/logCleanupService'
import { configureTeams, type TeamContribution } from '@/core/user/contributions'
import { configureTokenActions, type TokenActionContribution } from '@/core/user/tokenActions'
import { configureUserTabs, type UserTabContribution } from '@/core/user/userTabs'
import { configureConversationPanel, type ConversationPanelContribution } from '@/core/util/conversationPanel'
import { configureEditorVoice, type EditorVoiceProvider } from '@/core/util/editorVoice'
import { configureNetworkRequirements, type NetworkAccessRequirement } from '@/core/util/networkAddress'
import { configureRichContent } from '@/core/util/richContentContributions'
import type { RichContentContribution } from '@/core/util/richText'
import { configureDocumentEditors, type WorkingDocumentEditorContribution } from '@/core/util/workingDocumentEditor'

function active<T>(sources: Record<string, T>): T[] {
  return Object.entries(sources)
    .filter(([path]) => modules.includes(path.split('/').slice(-3, -1).join('/')))
    .map(([, item]) => item)
}

const policies = import.meta.glob<Record<string, readonly string[]>>('../bridge/*/generatedAccess.ts', {
  eager: true, import: 'parameterAccess',
})
for (const [path, access] of Object.entries(policies)) {
  const name = path.split('/').slice(-3, -1).join('/')
  if (!modules.includes(name)) modules.push(name)
  Object.assign(parameterAccess, access)
}

fontBrands.push(...active(import.meta.glob<FontBrand>('../bridge/*/brand.json', { eager: true, import: 'default' })))
configureCustomProviderTypes(Object.values(import.meta.glob<CustomProviderTypeContribution>('../bridge/*/llmProvider.ts', { eager: true, import: 'default' })))
configureServiceParameterChoices(Object.values(import.meta.glob<ServiceParameterChoices>('./serviceParameterChoices.ts'))[0])
configureWorkDiagnostics(Object.values(import.meta.glob<WorkDiagnosticsContribution>('./workDiagnostics.ts', { eager: true, import: 'default' }))[0])
configureProfile({ useAuthStore, AccountDeletionCard, MfaSettings, PasswordSettingsForm, navigationIcon })
configureNavigation(modules, import.meta.glob<NavigationModule>('@/**/navigation.ts', { eager: true }))
configureSettings(Object.values(import.meta.glob<SettingsModule>(['../app/*/settings.ts', '../bridge/*/settings.ts'], { eager: true })))
for (const setting of messagingBridgeSettings) {
  if (setting.sourceKeys) registerSourceKeys(setting.sourceKeys)
  if (setting.connectionParams) registerConnectionParams(setting.kind, setting.connectionParams)
}
configureProfiles(Object.values(import.meta.glob<ProfileContribution>('../app/*/profile.ts', { eager: true, import: 'default' })))
configureLogCleanup(Object.values(import.meta.glob<CleanupContribution>('../app/*/logCleanup.ts', { eager: true, import: 'default' })))
configureNetworkRequirements(Object.values(import.meta.glob<NetworkAccessRequirement>('../bridge/*/network.ts', { eager: true, import: 'default' })))
configureRichContent(Object.values(import.meta.glob<RichContentContribution>('../app/*/richContent.ts', { eager: true, import: 'default' })))
configureDocumentEditors(Object.values(import.meta.glob<WorkingDocumentEditorContribution>('../app/*/documentEditor.ts', { eager: true, import: 'default' })))
configureTeams(active(import.meta.glob<TeamContribution>('../app/*/team.ts', { eager: true, import: 'default' })))
configureTokenActions(active(import.meta.glob<TokenActionContribution>('../app/*/tokenAction.ts', { eager: true, import: 'default' })))
configureUserTabs(active(import.meta.glob<UserTabContribution>('../app/*/userTab.ts', { eager: true, import: 'default' })))
configureConversationPanel(active(import.meta.glob<ConversationPanelContribution>('../app/*/conversationPanel.ts', { eager: true, import: 'default' }))[0])
configureEditorVoice(active(import.meta.glob<EditorVoiceProvider>('../app/*/editorVoice.ts', { eager: true, import: 'default' }))[0])
