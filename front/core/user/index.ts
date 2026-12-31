import { defineAsyncView } from '@/core/util/facade'

export const AccountDeletionCard = /* @__PURE__ */ defineAsyncView(() => import('./components/AccountDeletionCard.vue'))
export { provideContextHelp } from './contextHelp'
export { default as LoginButton } from './components/LoginButton.vue'
export const MfaSettings = /* @__PURE__ */ defineAsyncView(() => import('./components/MfaSettings.vue'))
export const PasswordSettingsForm = /* @__PURE__ */ defineAsyncView(() => import('./components/PasswordSettingsForm.vue'))
export { useAuthStore } from './stores/authStore'
export { useHelpStore } from './stores/helpStore'
export type { DocumentOpenMode, DocumentLibraryMode } from './services/authService'
export { default as UserAvatar } from './components/UserAvatar.vue'
export { default as UserSelect } from './components/UserSelect.vue'
export type { UserTabContribution } from './userTabs'
export type { TokenActionContribution } from './tokenActions'
export { default as UserMenu } from './components/UserMenu.vue'
export const TeamManager = /* @__PURE__ */ defineAsyncView(() => import('./components/TeamManager.vue'))
export const TeamMembersDialog = /* @__PURE__ */ defineAsyncView(() => import('./components/TeamMembersDialog.vue'))
export { teamService } from './services/teamService'
export type { Team, TeamWrite, Human } from './services/teamService'
export type { TeamContribution, TeamMember } from './contributions'
