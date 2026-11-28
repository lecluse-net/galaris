const en = {
  title: 'Process Lab', description: 'Test the current Process version with synthetic inputs.',
  revision: 'Revision used',
  dataset: 'Synthetic input Dataset', cases: 'Synthetic cases (JSON array)', createDataset: 'Save synthetic cases', generate: 'Generate synthetic cases',
  instructions: 'Synthetic scenario instructions', count: 'Number of cases to generate', campaign: 'Campaign',
  start: 'Start real runs', notice: 'These benchmarks execute the real workflow, including its external effects.',
  mode: 'Execution mode', simulation: 'Simulation', live: 'Real runs', simulate: 'Simulate the cases',
  simulationNotice: 'Simulation uses synthetic activity results and never calls Services or sends messages. Add required results to responses using activity identifiers.',
  open: 'Inspect a campaign', campaignId: 'Campaign identifier', check: 'Exact output check', evidence: 'Measured evidence',
}
const fr: typeof en = {
  title: 'Lab des processus', description: 'Tester la version courante du processus avec des entrées synthétiques.',
  revision: 'Révision utilisée',
  dataset: 'Jeu de données d’entrées synthétiques', cases: 'Cas synthétiques (tableau JSON)', createDataset: 'Enregistrer les cas synthétiques', generate: 'Générer des cas synthétiques',
  instructions: 'Consignes du scénario synthétique', count: 'Nombre de cas à générer', campaign: 'Campagne',
  start: 'Démarrer les runs réels', notice: 'Ces benchmarks exécutent le processus réel, y compris ses effets sur les applications externes.',
  mode: 'Mode d’exécution', simulation: 'Simulation', live: 'Exécutions réelles', simulate: 'Simuler les cas',
  simulationNotice: 'La simulation utilise des résultats synthétiques, sans appeler de services ni envoyer de messages. Renseignez les résultats nécessaires dans responses, par identifiant d’activité.',
  open: 'Afficher une campagne', campaignId: 'Identifiant de campagne', check: 'Contrôle exact du résultat', evidence: 'Mesures observées',
}
const zh: typeof en = {
  ...en,
  revision: '使用的修订版本',
  dataset: '合成输入数据集',
  mode: '执行模式', simulation: '模拟', live: '实际执行', simulate: '模拟测试用例',
  simulationNotice: '模拟使用合成活动结果，不会调用服务或发送消息。请在 responses 中按活动标识填写所需结果。',
}
export const processLabMessages = { en, fr, zh }
