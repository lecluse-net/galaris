export interface CustomProviderTypeContribution {
  providerType: string
  labelKey: string
  guideKey: string
  hintKey: string
  urlHintKey: string
  icon: string
  bannerClass: string
  apiKeyRequired: boolean
  defaultBaseUrl: string
}

const canonicalOpenAICompatible: CustomProviderTypeContribution = {
  providerType: 'openai_compatible',
  labelKey: 'llm.customOpenAiCompatible',
  guideKey: 'llm.apiKeyGuide',
  hintKey: 'llm.openAiCompatibleMultipleHint',
  urlHintKey: 'llm.apiUrlHint',
  icon: 'lan',
  bannerClass: 'bg-solaire-blue-light text-solaire-blue',
  apiKeyRequired: true,
  defaultBaseUrl: '',
}

export let customProviderTypes = [canonicalOpenAICompatible]

export function configureCustomProviderTypes(providers: CustomProviderTypeContribution[]) {
  customProviderTypes = [canonicalOpenAICompatible, ...providers.filter(item => item?.providerType)]
}

export function customProviderType(
  providerType: string,
): CustomProviderTypeContribution {
  return (
    customProviderTypes.find(item => item.providerType === providerType)
    || canonicalOpenAICompatible
  )
}
