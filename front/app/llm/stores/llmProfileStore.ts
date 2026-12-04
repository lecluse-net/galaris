import { hasStoreCatalogueRead, invalidateSessionReads, invalidateStoreCatalogue, loadStoreCatalogue, onSessionReadInvalidation, withSessionScope } from '@/core/util/facade'
import { defineStore } from 'pinia'
import personalLlmService, { type PersonalLlmOptions } from '../services/personalLlmService'
import llmProfileService, {
    type LlmProfile,
    type LlmProfileCreate,
    type LlmProfileUpdate,
    type LlmProfileUseResponse,
} from '../services/llmProfileService'

export type { LlmProfile, LlmProfileCreate, LlmProfileUpdate, LlmProfileUseResponse }

interface LLMProfileState {
    profiles: LlmProfile[]
    personalOptions: PersonalLlmOptions | null
    // Id of the profile currently active for the agents (global parameter).
    currentProfileId: number | null
    defaultFallbackProfileId: number | null
    savingDefaultFallback: boolean
    loading: boolean
    applying: boolean
    error: unknown
}

export const useLLMProfileStore = withSessionScope(defineStore('llmProfile', {
    state: (): LLMProfileState => ({
        profiles: [],
        personalOptions: null,
        currentProfileId: null,
        defaultFallbackProfileId: null,
        savingDefaultFallback: false,
        loading: false,
        applying: false,
        error: null
    }),

    getters: {
        getProfileById: (state) => (id: number): LlmProfile | undefined => {
            return state.profiles.find(p => p.id === id)
        },

        currentProfile: (state): LlmProfile | undefined => {
            if (state.currentProfileId === null) {
                return undefined
            }
            return state.profiles.find(p => p.id === state.currentProfileId)
        },

        profileLabels: (state): string[] => {
            return state.profiles.map(p => p.label)
        },
    },

    actions: {
        // =====================================================================
        // CRUD operations.
        // =====================================================================

        loadPersonalOptions(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'personal-options', async current => {
                const options = await personalLlmService.options()
                if (current()) this.personalOptions = options
            }, force, () => { this.personalOptions = null })
        },
        fetchProfiles(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'profiles', async current => {
                this.loading = true
                this.error = null
                try {
                    const { data } = await llmProfileService.getProfiles()
                    if (!current()) return
                    this.profiles = data.profiles
                    this.currentProfileId = data.current_profile_id
                    this.defaultFallbackProfileId = data.default_fallback_profile_id
                } catch (error) {
                    if (!current()) return
                    this.error = error
                    throw error
                } finally {
                    if (current()) this.loading = false
                }
            }, force, () => {
                this.profiles = []
                this.currentProfileId = null
                this.defaultFallbackProfileId = null
            })
        },

        // Refreshes a single profile in place from its own editing response.
        upsertProfile(profile: LlmProfile): void {
            invalidateStoreCatalogue(this, 'profiles', true)
            invalidateSessionReads('llm-options')
            const index = this.profiles.findIndex(p => p.id === profile.id)
            if (index !== -1) {
                this.profiles[index] = profile
            } else {
                this.profiles.push(profile)
            }
        },

        async createProfile(data: LlmProfileCreate): Promise<LlmProfile> {
            this.loading = true
            this.error = null
            try {
                const response = await llmProfileService.createProfile(data)
                this.upsertProfile(response.data)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error creating LLM profile:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        async updateProfile(id: number, data: LlmProfileUpdate): Promise<LlmProfile> {
            this.loading = true
            this.error = null
            try {
                const response = await llmProfileService.updateProfile(id, data)
                this.upsertProfile(response.data)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error updating LLM profile:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        // Silent variant used by the usage-page grid: persists the displayed
        // profile's column without flipping the banner loading flag.
        async saveProfileValues(id: number, data: LlmProfileUpdate): Promise<LlmProfile> {
            this.error = null
            try {
                const response = await llmProfileService.updateProfile(id, data)
                this.upsertProfile(response.data)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error saving LLM profile values:', error)
                throw error
            }
        },

        async deleteProfile(id: number): Promise<void> {
            this.loading = true
            this.error = null
            try {
                await llmProfileService.deleteProfile(id)
                invalidateStoreCatalogue(this, 'profiles', true)
                this.profiles = this.profiles.filter(p => p.id !== id)
                invalidateSessionReads('llm-options')
                if (this.defaultFallbackProfileId === id) this.defaultFallbackProfileId = null
            } catch (error) {
                this.error = error
                console.error('Error deleting LLM profile:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        // =====================================================================
        // Profile use: sets the current-profile pointer only, nothing is copied.
        // =====================================================================

        async useProfile(id: number): Promise<LlmProfileUseResponse> {
            this.applying = true
            this.error = null
            try {
                const response = await llmProfileService.useProfile(id)
                invalidateStoreCatalogue(this, 'profiles', true)
                this.currentProfileId = response.data.current_profile_id
                invalidateSessionReads('llm-options')
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error using LLM profile:', error)
                throw error
            } finally {
                this.applying = false
            }
        },

        async setDefaultFallbackProfile(id: number | null): Promise<void> {
            this.savingDefaultFallback = true
            try {
                const response = await llmProfileService.setDefaultFallbackProfile(id)
                invalidateStoreCatalogue(this, 'profiles', true)
                this.defaultFallbackProfileId = response.data.default_fallback_profile_id
            } finally {
                this.savingDefaultFallback = false
            }
        },

        clearError(): void {
            this.error = null
        },
    }
}), {
    subscribe(store) {
        return onSessionReadInvalidation('llm-options', () => {
            if (hasStoreCatalogueRead(store, 'personal-options')) void store.loadPersonalOptions(true).catch(() => undefined)
        })
    },
    flags: {
    fetchProfiles: 'loading', createProfile: 'loading', updateProfile: 'loading',
    deleteProfile: 'loading', useProfile: 'applying', setDefaultFallbackProfile: 'savingDefaultFallback',
} })
