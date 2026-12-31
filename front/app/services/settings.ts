import { defineAsyncView } from '@/core/util/facade'
const TelegramServiceSetup = defineAsyncView(() => import('./components/TelegramServiceSetup.vue'))
const MatrixServiceSetup = defineAsyncView(() => import('./components/MatrixServiceSetup.vue'))

export const promptServiceSelect = defineAsyncView(() => import('./components/PromptServiceSelect.vue'))

// Service creation belongs to this domain; bridge settings provide the setup guide.
export const messagingSetupComponents = { telegram: TelegramServiceSetup, matrix: MatrixServiceSetup }
