import { defineAsyncComponent } from 'vue'
const PersonalLlmSettings = defineAsyncComponent(() => import('./components/PersonalLlmSettings.vue'))

export default { component: PersonalLlmSettings, order: 20 }
