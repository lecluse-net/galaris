import {
    hasStoreCatalogueRead, hasStoreCatalogueReader, invalidateSessionReads, invalidateStoreCatalogue,
    loadStoreCatalogue, onSessionReadInvalidation, withSessionScope,
} from '@/core/util/facade'
import { sessionGeneration } from '@/core/api'
import { defineStore } from 'pinia'
import serviceApi, { type CapabilityDefinition, type FileShareBridge, type MessengerBridge, type Service, type ServiceCatalog, type ServiceCreate, type ServiceGlobalParamUpdate, type ServiceUpdate } from '../services/serviceApi'


interface ServiceState {
    services: Service[]
    connectionOptions: Service[]
    connectionOptionsLoaded: boolean
    catalog: ServiceCatalog | null
    capabilities: CapabilityDefinition[]
    fileShareBridges: FileShareBridge[]
    messengerBridges: MessengerBridge[]
    loading: boolean
    error: unknown
}



export const useServiceStore = withSessionScope(defineStore('service', {
    state: (): ServiceState => ({
        services: [],
        connectionOptions: [],
        connectionOptionsLoaded: false,
        catalog: null,
        capabilities: [],
        fileShareBridges: [],
        messengerBridges: [],
        loading: false,
        error: null,
    }),

    actions: {
        fetchServices(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'services', async (current, signal) => {
                this.error = null
                try {
                    const { data } = await serviceApi.getServices(signal)
                    if (current()) this.services = data
                } catch (error) {
                    if (!current()) return
                    this.error = error
                    throw error
                }
            }, force, () => { this.services = [] })
        },
        loadConnectionOptions(force = false): Promise<void> {
            return loadStoreCatalogue(this, 'connection-options', async (current, signal) => {
                const { data } = await serviceApi.getConnectionOptions(signal)
                if (current()) {
                    this.connectionOptions = data
                    this.connectionOptionsLoaded = true
                }
            }, force, () => { this.connectionOptions = []; this.connectionOptionsLoaded = false })
        },
        invalidateConnectionOptions(): void {
            if (hasStoreCatalogueReader(this, 'connection-options') && hasStoreCatalogueRead(this, 'connection-options')) {
                void this.loadConnectionOptions(true).catch(() => undefined)
            } else {
                invalidateStoreCatalogue(this, 'connection-options')
                this.connectionOptionsLoaded = false
                this.connectionOptions = []
            }
        },
        fetchCatalog(refresh = false): Promise<void> {
            return loadStoreCatalogue(this, 'catalog', async (current, signal) => {
                const { data } = await (refresh ? serviceApi.refreshCatalog() : serviceApi.getCatalog(signal))
                if (current()) this.catalog = data
            }, refresh, () => { this.catalog = null })
        },
        fetchCapabilities(): Promise<void> {
            return loadStoreCatalogue(this, 'capabilities', async (current, signal) => {
                const { data } = await serviceApi.getCapabilities(signal)
                if (current()) this.capabilities = data
            }, false, () => { this.capabilities = [] })
        },
        fetchFileShareBridges(): Promise<void> {
            return loadStoreCatalogue(this, 'file-share-bridges', async (current, signal) => {
                const { data } = await serviceApi.getFileShareBridges(signal)
                if (current()) this.fileShareBridges = data
            }, false, () => { this.fileShareBridges = [] })
        },

        fetchMessengerBridges(): Promise<void> {
            return loadStoreCatalogue(this, 'messenger-bridges', async (current, signal) => {
                const { data } = await serviceApi.getMessengerBridges(signal)
                if (current()) this.messengerBridges = data
            }, false, () => { this.messengerBridges = [] })
        },

        applyService(service: Service, created = false): void {
            invalidateStoreCatalogue(this, 'services', true)
            const index = this.services.findIndex(row => row.id === service.id)
            const previous = this.services[index]
            if (index === -1) this.services.push(service)
            else this.services[index] = service
            this.invalidateConnectionOptions()
            if (created) return
            // Existing account catalogues also project service labels and protocol availability.
            invalidateSessionReads('connection-options')
            if (!previous || previous.has_calendar || service.has_calendar) invalidateSessionReads('calendar-connections')
            if (!previous || previous.has_file_share || service.has_file_share) invalidateSessionReads('file-schemes')
        },

        async importService(yaml: string, overwrite: boolean) {
            const session = sessionGeneration()
            const { data } = await serviceApi.importService(yaml, overwrite)
            if (session === sessionGeneration()) this.applyService(data, data.created)
            return data
        },

        async saveGlobalParams(id: number, params: Record<string, ServiceGlobalParamUpdate>): Promise<void> {
            const session = sessionGeneration()
            const { data } = await serviceApi.updateGlobalParams(id, params)
            if (session !== sessionGeneration()) return
            invalidateStoreCatalogue(this, 'services', true)
            const service = this.services.find(row => row.id === id)
            if (service) service.global_params = data.params
            this.invalidateConnectionOptions()
            if (!service || service.has_calendar) invalidateSessionReads('calendar-connections')
            if (!service || service.has_file_share) invalidateSessionReads('file-schemes')
        },

        async createService(data: ServiceCreate): Promise<Service> {
            const session = sessionGeneration()
            const response = await serviceApi.createService(data)
            if (session === sessionGeneration()) this.applyService(response.data, true)
            return response.data
        },

        async updateService(id: number, data: ServiceUpdate): Promise<Service> {
            const session = sessionGeneration()
            const response = await serviceApi.updateService(id, data)
            if (session === sessionGeneration()) this.applyService(response.data)
            return response.data
        },

        async deleteService(id: number, confirmationVersion?: string): Promise<void> {
            const session = sessionGeneration()
            await serviceApi.deleteService(id, confirmationVersion)
            if (session !== sessionGeneration()) return
            invalidateStoreCatalogue(this, 'services', true)
            this.services = this.services.filter(t => t.id !== id)
            this.invalidateConnectionOptions()
        },
    },
}), {
    flags: { fetchServices: 'loading' },
    subscribe: (_, reset) => onSessionReadInvalidation('privileges', reset),
})
