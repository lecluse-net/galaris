export default {
    fr: {
        "goal": {
            "messengerPlatforms": {
                "nextcloud_talk": "Nextcloud Talk"
            }
        },
        "voice": {
            "history": {
                "transports": {
                    "nextcloud_talk": "Nextcloud Talk"
                }
            }
        },
        "services": {
            "protocolLabels": {
                "nextcloud": "Nextcloud",
                "nextcloud_talk": "Nextcloud Talk"
            },
            "builtins": {
                "nextcloud_talk": {
                    "label": "Nextcloud Talk",
                    "description": "## Rôle\n\nUtiliser un compte Nextcloud configuré pour les conversations Talk et les pièces jointes prises en charge. L’accès suit l’appartenance aux salons et les capacités du serveur ; les appels compatibles passent par le Service Voix.\n\n## Possibilités\n\n- **Participer aux salons** : recevoir les demandes et envoyer les réponses avec le compte Nextcloud de l’agent.\n- **Retrouver les échanges** : accéder aux conversations et historiques que le compte peut consulter.\n- **Échanger des pièces jointes** : exploiter les médias pris en charge et leurs références avec Partage de fichiers.\n- **Passer à l’oral** : utiliser le Service Voix lorsque le serveur et le provider permettent les appels.\n\n## Quand l’utiliser\n\nÀ utiliser pour intégrer un agent à un espace collaboratif déjà hébergé sur Nextcloud. **Exemple :** discuter d’un rapport dans un salon Talk, transmettre une pièce jointe et y recevoir le résultat de l’analyse.\n\n## Conditions et limites\n\nNécessite un serveur Nextcloud et un compte autorisé dans les salons concernés. Les capacités dépendent de Talk et de la configuration du serveur. La messagerie Talk et l’accès général aux fichiers WebDAV sont des capacités distinctes ; disposer de l’une n’accorde pas automatiquement tous les droits de l’autre."
                },
                "nextcloud": {
                    "label": "Fichiers Nextcloud",
                    "description": "## Rôle\n\nAccéder aux fichiers du compte Nextcloud configuré via WebDAV. Parcourir, lire, créer, modifier et transférer les ressources autorisées avec Partage de fichiers ; les droits du compte s’appliquent à chaque opération.\n\n## Possibilités\n\n- **Parcourir les fichiers** : lister les dossiers et consulter les métadonnées des ressources accessibles au compte.\n- **Lire et écrire** : récupérer un fichier, en déposer un nouveau et modifier les contenus pris en charge.\n- **Organiser** : copier, déplacer ou supprimer des ressources lorsque les droits du compte le permettent.\n- **Transférer entre services** : utiliser Partage de fichiers pour importer une pièce jointe ou exporter un livrable vers Nextcloud.\n\n## Quand l’utiliser\n\nÀ utiliser comme espace documentaire externe partagé avec les services habituels de votre équipe. **Exemple :** récupérer un jeu de données dans Nextcloud, le traiter et déposer le résultat dans le dossier convenu.\n\n## Conditions et limites\n\nNécessite l’accès WebDAV au serveur et les identifiants du compte concerné. Les droits Nextcloud restent déterminants à chaque opération. Les commandes sont celles de Partage de fichiers ; ce bridge ne donne pas accès à toutes les applications Nextcloud et ne remplace pas la connexion Talk."
                }
            },
            "connectionParamDescriptions": {
                "nextcloud_talk": {
                    "login": "Identifiant Nextcloud du compte de l’agent",
                    "password": "Mot de passe Nextcloud utilisé par Talk et WebDAV"
                }
            }
        },
        "chat": {
            "sources": {
                "nextcloudTalk": "Nextcloud Talk"
            }
        },
        messagingProviders: {
            nextcloudTalk: {
                networkHint: "Aucune URL publique Galaris requise pour les messages : Galaris se connecte à Nextcloud par polling ou au serveur de signalisation HPB. Ces serveurs doivent être joignables depuis Galaris.",
                guide: 'Galaris se connecte comme un utilisateur Nextcloud dédié et surveille les conversations Talk auxquelles ce compte participe.',
                steps: [
                    'Configurez le service Nextcloud avec son URL WebDAV et ses paramètres de connexion.',
                    'Créez un compte Nextcloud dédié pour chaque agent et ajoutez-le aux conversations Talk utiles.',
                    'Renseignez ses identifiants dans la connexion Services → Nextcloud ; la même connexion sert à Talk et au partage de fichiers.',
                ],
                fields: {
                    inbound: 'Mode de réception',
                    hpbUrl: 'URL du serveur de signalisation (HPB)',
                    discoveryInterval: 'Découverte des conversations (secondes)',
                    longpollTimeout: 'Attente longue (secondes)',
                },
                options: { polling: 'Polling Talk (recommandé)', signaling: 'Signalisation HPB' },
            },
        },
    },
    en: {
        "goal": {
            "messengerPlatforms": {
                "nextcloud_talk": "Nextcloud Talk"
            }
        },
        "voice": {
            "history": {
                "transports": {
                    "nextcloud_talk": "Nextcloud Talk"
                }
            }
        },
        "services": {
            "protocolLabels": {
                "nextcloud": "Nextcloud",
                "nextcloud_talk": "Nextcloud Talk"
            },
            "builtins": {
                "nextcloud_talk": {
                    "label": "Nextcloud Talk",
                    "description": "## Purpose\n\nUse a configured Nextcloud account for Talk conversations and supported attachments. Access follows room membership and server capabilities; compatible real-time calls use the Voice Service.\n\n## Capabilities\n\n- **Participate in rooms:** receive requests and send responses through the agent's Nextcloud account.\n- **Recover exchanges:** access conversations and history available to that account.\n- **Exchange attachments:** process supported media and their references through File sharing.\n- **Use voice:** call through Voice when supported by the server and provider.\n\n## When to use it\n\nUse it to integrate an agent into collaboration already hosted on Nextcloud. **Example:** discuss a report in a Talk room, provide an attachment and receive the analysis there.\n\n## Requirements and limits\n\nRequires a Nextcloud server and an account authorized in the relevant rooms. Capabilities depend on Talk and server configuration. Talk messaging and general WebDAV file access are separate capabilities; having one does not automatically grant all rights to the other."
                },
                "nextcloud": {
                    "label": "Nextcloud files",
                    "description": "## Purpose\n\nAccess the configured Nextcloud account’s files through WebDAV. Browse, read, create, edit and transfer authorized resources using File sharing; account permissions apply to each operation.\n\n## Capabilities\n\n- **Browse files:** list folders and inspect metadata for resources accessible to the account.\n- **Read and write:** retrieve files, upload new ones and edit supported content.\n- **Organize:** copy, move or delete resources when account permissions allow it.\n- **Transfer across services:** use File sharing to import attachments or export deliverables to Nextcloud.\n\n## When to use it\n\nUse it as an external document space shared with your team's usual tools. **Example:** retrieve a dataset from Nextcloud, process it and upload results to the agreed folder.\n\n## Requirements and limits\n\nRequires server WebDAV access and account credentials. Nextcloud permissions apply to each operation. Commands come from File sharing; this bridge does not provide access to every Nextcloud application or replace a Talk connection."
                }
            },
            "connectionParamDescriptions": {
                "nextcloud_talk": {
                    "login": "Nextcloud identifier for the agent account",
                    "password": "Nextcloud password used by Talk and WebDAV"
                }
            }
        },
        "chat": {
            "sources": {
                "nextcloudTalk": "Nextcloud Talk"
            }
        },
        messagingProviders: {
            nextcloudTalk: {
                networkHint: "No public Galaris URL is required for messages: Galaris connects to Nextcloud through polling or to the HPB signaling server. These servers must be reachable from Galaris.",
                guide: 'Galaris connects as a dedicated Nextcloud user and watches the Talk conversations joined by that account.',
                steps: [
                    'Configure the Nextcloud tool with its WebDAV URL and connection parameters.',
                    'Create one dedicated Nextcloud account per agent and add it to the relevant Talk conversations.',
                    'Enter its credentials under Services → Nextcloud; the same connection serves Talk and file sharing.',
                ],
                fields: {
                    inbound: 'Reception mode',
                    hpbUrl: 'Signaling server URL (HPB)',
                    discoveryInterval: 'Conversation discovery (seconds)',
                    longpollTimeout: 'Long-poll timeout (seconds)',
                },
                options: { polling: 'Talk polling (recommended)', signaling: 'HPB signaling' },
            },
        },
    },
    zh: {
        "goal": {
            "messengerPlatforms": {
                "nextcloud_talk": "Nextcloud Talk"
            }
        },
        "voice": {
            "history": {
                "transports": {
                    "nextcloud_talk": "Nextcloud Talk"
                }
            }
        },
        "services": {
            "protocolLabels": {
                "nextcloud": "Nextcloud",
                "nextcloud_talk": "Nextcloud Talk"
            },
            "builtins": {
                "nextcloud_talk": {
                    "label": "Nextcloud Talk",
                    "description": "## 用途\n\n使用配置的 Nextcloud 账户参与 Talk 对话并交换支持的附件。访问取决于房间成员资格及服务器能力；兼容的实时通话使用语音服务。\n\n## 功能\n\n- **参与房间：**通过智能体的 Nextcloud 账户接收请求并发送回复。\n- **恢复交流：**访问账户可读取的对话及历史。\n- **交换附件：**通过文件共享处理受支持媒体及其引用。\n- **使用语音：**在服务器及服务商支持时通过语音服务通话。\n\n## 使用场景\n\n适合把智能体接入已有 Nextcloud 协作空间。**示例：**在 Talk 房间讨论报告、提供附件并接收分析结果。\n\n## 条件与限制\n\n需要 Nextcloud 服务器及拥有相关房间权限的账户。能力取决于 Talk 和服务器配置。Talk 通信与一般 WebDAV 文件访问属于不同能力，拥有其一不会自动获得另一方全部权限。"
                },
                "nextcloud": {
                    "label": "Nextcloud",
                    "description": "## 用途\n\n通过 WebDAV 访问配置的 Nextcloud 账户文件。使用文件共享服务浏览、读取、创建、编辑和传输已授权的资源；每次操作均受账户权限约束。\n\n## 功能\n\n- **浏览文件：**列出文件夹，检查账户可访问资源的元数据。\n- **读写：**下载文件、上传新文件及编辑受支持内容。\n- **整理：**在账户权限允许时复制、移动或删除资源。\n- **跨服务传输：**使用文件共享导入附件或向 Nextcloud 导出交付文件。\n\n## 使用场景\n\n适合与团队现有服务共用外部文档空间。**示例：**从 Nextcloud 获取数据集，处理后将结果上传到约定文件夹。\n\n## 条件与限制\n\n需要服务器 WebDAV 访问及账户凭据。每次操作均受 Nextcloud 权限约束。命令由文件共享提供；该桥接不会开放全部 Nextcloud 应用，也不替代 Talk 连接。"
                }
            },
            "connectionParamDescriptions": {
                "nextcloud_talk": {
                    "login": "智能体账户的 Nextcloud 标识符",
                    "password": "Talk 和 WebDAV 使用的 Nextcloud 密码"
                }
            }
        },
        "chat": {
            "sources": {
                "nextcloudTalk": "Nextcloud Talk"
            }
        },
        messagingProviders: {
            nextcloudTalk: {
                networkHint: "消息功能无需公开的 Galaris URL：Galaris 通过轮询连接 Nextcloud，或连接 HPB 信令服务器。这些服务器必须能够从 Galaris 访问。",
                guide: 'Galaris 以专用 Nextcloud 用户身份连接，并监控该账户加入的 Talk 对话。',
                steps: ['使用 WebDAV URL 和连接参数配置 Nextcloud 服务。', '为每个智能体创建专用 Nextcloud 账户，并加入相关 Talk 对话。', '在“服务 → Nextcloud”中输入凭据；同一连接同时用于 Talk 和文件共享。'],
                fields: { inbound: '接收模式', hpbUrl: '信令服务器 URL（HPB）', discoveryInterval: '对话发现间隔（秒）', longpollTimeout: '长轮询超时（秒）' },
                options: { polling: 'Talk 轮询（推荐）', signaling: 'HPB 信令' },
            },
        },
    },
}
