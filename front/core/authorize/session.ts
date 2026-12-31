import type { Component } from 'vue'
import type { AppLocale } from '@/core/i18n'

interface Session {
  readonly user: {
    id: number
    email: string
    display_name: string | null
    avatar_url: string | null
    language: string | null
  } | null
  readonly token: string | null
  readonly isAuthenticated: boolean
  readonly loading: boolean
  setToken(token: string): Promise<void>
  setLanguage(locale: AppLocale): Promise<void>
  uploadAvatar(file: File): Promise<unknown>
  deleteAvatar(): Promise<unknown>
  updateProfile(update: { display_name?: string; password?: string }): Promise<unknown>
  deleteAccount(): Promise<void>
}

interface ProfileBindings {
  useAuthStore: () => Session
  AccountDeletionCard: Component
  MfaSettings: Component
  PasswordSettingsForm: Component
  navigationIcon: (icon: string) => string
}

// Resolve the active Pinia store at the point of use, including after a session change.
let profile: ProfileBindings
export function configureProfile(bindings: ProfileBindings) {
  profile = bindings
}

export function useAuthStore() {
  return profile.useAuthStore()
}

export function profileBindings() {
  return profile
}
