export default {
  fr: {
    llm: {
      customProviders: {
        decision: {
          label: 'Décisionnel',
          hint: 'Utilisez une API System One pour Laya, Jev ou un autre modèle décisionnel. Ajoutez la clé si le serveur la demande.',
          urlHint: 'URL du serveur qui expose /v1/systemone, par exemple https://api.typesafe.ai',
          guide: 'Si le serveur ne publie pas de catalogue, saisissez l’identifiant du modèle dans les ressources. Le test envoie une question fictive qui peut être facturée.',
          test: 'Tester la décision',
        },
      },
    },
  },
  en: {
    llm: {
      customProviders: {
        decision: {
          label: 'Decision',
          hint: 'Use a System One API for Laya, Jev or another decision model. Add a key if the server requires one.',
          urlHint: 'Server URL for /v1/systemone, for example https://api.typesafe.ai',
          guide: 'If the server has no catalog, enter the model identifier in the resources panel. The test sends a sample question and may incur a charge.',
          test: 'Test decision',
        },
      },
    },
  },
  zh: {
    llm: {
      customProviders: {
        decision: {
          label: '决策',
          hint: '通过 System One API 使用 Laya、Jev 或其他决策模型。若服务器要求，请填写密钥。',
          urlHint: '提供 /v1/systemone 的服务器地址，例如 https://api.typesafe.ai',
          guide: '如果服务器没有提供目录，请在资源面板中输入模型标识符。测试将发送一个示例问题，可能产生费用。',
          test: '测试决策',
        },
      },
    },
  },
}
