import { activeStoreCatalogueKeys, invalidateSessionReads, invalidateStoreCatalogue, loadStoreCatalogue, withSessionScope } from '@/core/util/facade'
import { defineStore } from 'pinia'
import { captureLlmAccess, observeLlmAccess } from './catalogues'
import llmProviderService, {
    type LLMProviderCreate,
    type LLMProviderUpdate,
    type LLMModelsListResponse,
    type LLMProviderTestRequest,
    type LLMProviderTestResponse,
    type LLMCreate,
    type LLMUpdate,
    type LLM,
    type LLMWithProvider,
    type ModelManageResponse,
    type ProviderDeviceStartResponse,
    type ProviderDevicePollResponse,
    type ProviderCatalogItem,
    type ProviderCatalogConfigure,
    type AICapability,
    type ProviderUserOption,
} from '../services/llmProviderService'
import type { LLMProvider, LLMProviderDetail, LLMModelInfo, LLMProviderType } from '../services/llmProviderService'

export type { LLMProvider, LLMProviderDetail, LLMModelInfo, LLMProviderType, LLMModelsListResponse, LLMProviderTestResponse, LLM, LLMWithProvider, ModelManageResponse, ProviderDeviceStartResponse, ProviderDevicePollResponse, ProviderCatalogItem, ProviderCatalogConfigure }

interface LLMProviderState {
    accessRevision: number
    providers: LLMProvider[]
    catalogItems: ProviderCatalogItem[]
    providerUsers: ProviderUserOption[]
    activeUserCount: number
    llms: LLMWithProvider[]
    loading: boolean
    loadingModels: boolean
    loadingLLMs: boolean
    error: unknown
}

export const useLLMProviderStore = withSessionScope(defineStore('llmProvider', {
    state: (): LLMProviderState => ({
        accessRevision: 0,
        providers: [],
        catalogItems: [],
        providerUsers: [],
        activeUserCount: 0,
        llms: [],
        loading: false,
        loadingModels: false,
        loadingLLMs: false,
        error: null
    }),

    getters: {
        activeProviders: (state): LLMProvider[] => {
            return state.providers.filter(p => p.is_active)
        },

        getProviderById: (state) => (id: number): LLMProvider | undefined => {
            return state.providers.find(p => p.id === id)
        },

        activeCatalogItems: (state): ProviderCatalogItem[] => {
            return state.catalogItems.filter(item => item.connection?.is_active)
        },

        availableCatalogItems: (state): ProviderCatalogItem[] => {
            return state.catalogItems.filter(item => !item.connection?.is_active)
        },
    },

    actions: {
        // =====================================================================
        // CRUD Operations
        // =====================================================================

        fetchProviders(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'providers', async (current, signal) => {
                this.loading = true
                this.error = null
                try {
                    const { data } = await llmProviderService.getProviders(undefined, signal)
                    if (current()) this.providers = data
                } catch (error) {
                    if (!current()) return
                    this.error = error
                    throw error
                } finally {
                    if (current()) this.loading = false
                }
            }, force, () => { this.providers = [] })
        },

        fetchCatalog(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'catalog', async (current, signal) => {
                this.loading = true
                this.error = null
                try {
                    const response = await llmProviderService.getProviderCatalog(signal)
                    if (!current()) return
                    this.catalogItems = response.data.items
                    this.providerUsers = response.data.users
                    this.activeUserCount = response.data.active_user_count
                } catch (error) {
                    if (!current()) return
                    this.error = error
                    throw error
                } finally {
                    if (current()) this.loading = false
                }
            }, force, () => {
                this.catalogItems = []
                this.providerUsers = []
                this.activeUserCount = 0
            })
        },

        async refreshConfiguredModels(): Promise<void> {
            if (activeStoreCatalogueKeys(this).includes('llms')) return this.fetchLLMs(true)
            invalidateStoreCatalogue(this, 'llms')
            this.llms = []
        },

        async refreshProviderProjections(includeModels = false): Promise<void> {
            const reads: Promise<void>[] = []
            if (activeStoreCatalogueKeys(this).includes('catalog')) reads.push(this.fetchCatalog(true))
            else {
                invalidateStoreCatalogue(this, 'catalog')
                this.catalogItems = []
                this.providerUsers = []
                this.activeUserCount = 0
            }
            if (includeModels) reads.push(this.refreshConfiguredModels())
            await Promise.allSettled(reads)
        },

        async configureCatalogProvider(
            code: string,
            configuration: ProviderCatalogConfigure
        ): Promise<LLMProvider> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.configureCatalogProvider(code, configuration)
                if (!current()) return response.data
                const provider = response.data
                invalidateStoreCatalogue(this, 'providers', true)
                const index = this.providers.findIndex(item => item.id === provider.id)
                if (index >= 0) this.providers.splice(index, 1, provider)
                else this.providers.push(provider)
                const entry = this.catalogItems.find(item => item.code === code)
                if (entry) {
                    invalidateStoreCatalogue(this, 'catalog', true)
                    entry.connection = provider
                }
                invalidateSessionReads('llm-options')
                return provider
            } catch (error) {
                this.error = error
                throw error
            } finally {
                this.loading = false
            }
        },

        async fetchProvider(id: number, signal?: AbortSignal): Promise<LLMProvider> {
            const { data } = await llmProviderService.getProvider(id, signal)
            const { api_key: _secret, ...provider } = data
            return provider
        },

        async createProvider(provider: LLMProviderCreate): Promise<LLMProvider> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.createProvider(provider)
                if (!current()) return response.data
                invalidateSessionReads('llm-options')
                invalidateStoreCatalogue(this, 'providers', true)
                this.providers.push(response.data)
                await this.refreshProviderProjections()
                return response.data
            } catch (error) {
                this.error = error
                throw error
            } finally {
                this.loading = false
            }
        },

        async updateProvider(id: number, provider: LLMProviderUpdate): Promise<LLMProvider> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.updateProvider(id, provider)
                if (!current()) return response.data
                invalidateSessionReads('llm-options')
                invalidateStoreCatalogue(this, 'providers', true)
                const index = this.providers.findIndex(p => p.id === id)
                if (index !== -1) {
                    this.providers[index] = response.data
                }
                await this.refreshProviderProjections(true)
                return response.data
            } catch (error) {
                this.error = error
                throw error
            } finally {
                this.loading = false
            }
        },

        async deleteProvider(id: number): Promise<void> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                await llmProviderService.deleteProvider(id)
                if (!current()) return
                invalidateSessionReads('llm-options')
                invalidateStoreCatalogue(this, 'providers', true)
                this.providers = this.providers.filter(p => p.id !== id)
                await this.refreshProviderProjections(true)
            } catch (error) {
                this.error = error
                console.error('Error deleting LLM provider:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        async startProviderDeviceLogin(id: number): Promise<ProviderDeviceStartResponse> {
            const response = await llmProviderService.startProviderDeviceLogin(id)
            return response.data
        },

        async pollProviderDeviceLogin(
            id: number,
            challenge: ProviderDeviceStartResponse
        ): Promise<ProviderDevicePollResponse> {
            const current = captureLlmAccess(this)
            const response = await llmProviderService.pollProviderDeviceLogin(id, {
                device_auth_id: challenge.device_auth_id,
                user_code: challenge.user_code,
            })
            if (current() && response.data.oauth_connected) this.setProviderAuthenticated(id, true)
            return response.data
        },

        async disconnectProviderAuthentication(id: number): Promise<void> {
            const current = captureLlmAccess(this)
            await llmProviderService.disconnectProviderAuthentication(id)
            if (current()) this.setProviderAuthenticated(id, false)
        },

        setProviderAuthenticated(id: number, authenticated: boolean): void {
            invalidateStoreCatalogue(this, 'providers', true)
            invalidateStoreCatalogue(this, 'catalog', true)
            const provider = this.providers.find(item => item.id === id)
            if (provider) provider.oauth_connected = authenticated
            for (const item of this.catalogItems) {
                if (item.connection?.id === id) item.connection.oauth_connected = authenticated
            }
            invalidateSessionReads('llm-options')
        },

        // =====================================================================
        // LLM models.
        // =====================================================================

        async fetchProviderModels(id: number, refresh = false): Promise<LLMModelsListResponse> {
            this.loadingModels = true
            this.error = null
            try {
                const response = await llmProviderService.getProviderModels(id, refresh)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error fetching provider models:', error)
                throw error
            } finally {
                this.loadingModels = false
            }
        },

        async fetchProviderResources(
            id: number,
            capability: AICapability,
            refresh = false,
        ): Promise<LLMModelsListResponse> {
            this.loadingModels = true
            this.error = null
            try {
                const response = await llmProviderService.getProviderResources(id, capability, refresh)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error fetching provider AI resources:', error)
                throw error
            } finally {
                this.loadingModels = false
            }
        },

        async fetchCatalogResources(
            code: string,
            capability: AICapability,
            refresh = false,
        ): Promise<LLMModelsListResponse> {
            this.loadingModels = true
            this.error = null
            try {
                const response = await llmProviderService.getCatalogResources(code, capability, refresh)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error fetching public provider resources:', error)
                throw error
            } finally {
                this.loadingModels = false
            }
        },

        async fetchProviderTranscriptionModels(id: number): Promise<LLMModelsListResponse> {
            this.loadingModels = true
            this.error = null
            try {
                const response = await llmProviderService.getProviderTranscriptionModels(id)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error fetching transcription models:', error)
                throw error
            } finally {
                this.loadingModels = false
            }
        },


        clearError(): void {
            this.error = null
        },

        // =====================================================================
        // Connection test.
        // =====================================================================

        async testConnection(data: LLMProviderTestRequest): Promise<LLMProviderTestResponse> {
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.testConnection(data)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error testing LLM provider connection:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        // =====================================================================
        // Configured LLM CRUD operations.
        // =====================================================================

        fetchLLMs(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'llms', async (current, signal) => {
                this.loadingLLMs = true
                this.error = null
                try {
                    const { data } = await llmProviderService.getLLMs(undefined, signal)
                    if (current()) this.llms = data
                } catch (error) {
                    if (!current()) return
                    this.error = error
                    throw error
                } finally {
                    if (current()) this.loadingLLMs = false
                }
            }, force, () => { this.llms = [] })
        },


        async createLLM(llm: LLMCreate): Promise<LLM> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.createLLM(llm)
                if (!current()) return response.data
                invalidateSessionReads('llm-options')
                await this.refreshConfiguredModels()
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error creating LLM:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        async updateLLM(id: number, llm: LLMUpdate): Promise<LLM> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.updateLLM(id, llm)
                if (!current()) return response.data
                invalidateSessionReads('llm-options')
                invalidateStoreCatalogue(this, 'llms', true)
                const index = this.llms.findIndex(l => l.id === id)
                if (index !== -1) {
                    // Apply new data while preserving provider_name.
                    this.llms[index] = {
                        ...this.llms[index],
                        ...response.data
                    } as LLMWithProvider
                }
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error updating LLM:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        async deleteLLM(id: number): Promise<void> {
            const current = captureLlmAccess(this)
            this.loading = true
            this.error = null
            try {
                await llmProviderService.deleteLLM(id)
                if (!current()) return
                invalidateSessionReads('llm-options')
                invalidateStoreCatalogue(this, 'llms', true)
                this.llms = this.llms.filter(l => l.id !== id)
            } catch (error) {
                this.error = error
                console.error('Error deleting LLM:', error)
                throw error
            } finally {
                this.loading = false
            }
        },


        // =====================================================================
        // Client-side LLM availability checks.
        // =====================================================================

        async checkLLMAvailability(llm: LLMWithProvider): Promise<boolean> {
            try {
                const isAvailable = await llmProviderService.checkLLMAvailability(
                    llm.llm_provider_id,
                    llm.llm_name,
                    llm.primary_capability,
                )
                return isAvailable
            } catch (error) {
                console.error('Error checking LLM availability:', error)
                return false
            }
        },

        async checkAllLLMs(): Promise<Map<number, boolean>> {
            const availabilityMap = new Map<number, boolean>()
            
            for (const llm of this.llms) {
                const isAvailable = await this.checkLLMAvailability(llm)
                availabilityMap.set(llm.id, isAvailable)
            }
            
            return availabilityMap
        },

        // =====================================================================
        // Provider model management (pull/delete).
        // =====================================================================

        async pullModel(providerId: number, modelName: string): Promise<ModelManageResponse> {
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.pullModel(providerId, modelName)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error pulling model:', error)
                throw error
            } finally {
                this.loading = false
            }
        },

        async deleteModel(providerId: number, modelName: string): Promise<ModelManageResponse> {
            this.loading = true
            this.error = null
            try {
                const response = await llmProviderService.deleteModel(providerId, modelName)
                return response.data
            } catch (error) {
                this.error = error
                console.error('Error deleting model:', error)
                throw error
            } finally {
                this.loading = false
            }
        },
    }
}), { subscribe: observeLlmAccess, flags: {"fetchProviders":"loading","fetchCatalog":"loading","configureCatalogProvider":"loading","createProvider":"loading","updateProvider":"loading","deleteProvider":"loading","fetchProviderModels":"loadingModels","fetchProviderResources":"loadingModels","fetchCatalogResources":"loadingModels","fetchProviderTranscriptionModels":"loadingModels","testConnection":"loading","fetchLLMs":"loadingLLMs","createLLM":"loading","updateLLM":"loading","deleteLLM":"loading","pullModel":"loading","deleteModel":"loading"} })
