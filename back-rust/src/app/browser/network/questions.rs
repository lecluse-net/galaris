pub(super) fn question(
    language: &str,
    action: &str,
    origin: &str,
) -> (String, Option<&'static str>) {
    let (local, site, all, label) = match language {
        "fr" => (
            "Autoriser le navigateur de cet agent à accéder à ${origin} sur le réseau local ? La décision couvre tous les chemins de cette destination pour cet agent.",
            "Autoriser le navigateur de cet agent à ${action} sur ${origin} ? La décision est mémorisée pour ce type de requête et couvre tous les chemins de cette destination.",
            "Toujours autoriser le navigateur de cet agent à accéder à tous les sites sans nouvelle demande d’autorisation de site ? Cela couvre tous les domaines, protocoles, ports, chemins, méthodes HTTP configurées et WebSocket. Les filtres réseau, les refus explicites et les permissions distinctes du réseau local restent applicables. Révoquez cet accord dans les permissions mémorisées.",
            match action {
                "get" => "lire des données (GET)",
                "head" => "vérifier les informations d’une ressource (HEAD)",
                "options" => "consulter les opérations prises en charge (OPTIONS)",
                "post" => "envoyer des données (POST)",
                "put" => "créer ou remplacer une ressource (PUT)",
                "patch" => "modifier une partie d’une ressource (PATCH)",
                "delete" => "demander la suppression d’une ressource (DELETE)",
                "websocket" => "ouvrir une connexion WebSocket",
                _ => "",
            },
        ),
        "zh" => (
            "允许此代理的浏览器通过本地网络访问 ${origin} 吗？该决定适用于此代理在该目标下的所有路径。",
            "允许此代理的浏览器在 ${origin} 上${action}吗？该决定会针对这种请求类型保存，并适用于此目标下的所有路径。",
            "始终允许此代理的浏览器访问所有网站，不再请求网站授权吗？此授权涵盖所有域名、协议、端口、路径、已配置的 HTTP 方法和 WebSocket。网络过滤器、明确拒绝和单独的本地网络权限仍然有效。您可以在已记住的权限中撤销此授权。",
            match action {
                "get" => "读取数据（GET）",
                "head" => "查看资源元数据（HEAD）",
                "options" => "查看支持的操作（OPTIONS）",
                "post" => "发送数据（POST）",
                "put" => "创建或替换资源（PUT）",
                "patch" => "修改资源的一部分（PATCH）",
                "delete" => "请求删除资源（DELETE）",
                "websocket" => "打开 WebSocket 连接",
                _ => "",
            },
        ),
        _ => (
            "Allow this agent’s browser to access ${origin} on the local network? The decision covers all paths at this destination for this agent.",
            "Allow this agent’s browser to ${action} on ${origin}? The decision is remembered for this request type and covers all paths at this destination.",
            "Always allow this agent's browser to access all websites without further site permission requests? This covers all domains, protocols, ports, paths, configured HTTP methods and WebSocket. Network filters, explicit refusals and separate local-network permissions still apply. Revoke this agreement in Remembered permissions.",
            match action {
                "get" => "read data (GET)",
                "head" => "check a resource’s metadata (HEAD)",
                "options" => "check supported operations (OPTIONS)",
                "post" => "send data (POST)",
                "put" => "create or replace a resource (PUT)",
                "patch" => "modify part of a resource (PATCH)",
                "delete" => "request deletion of a resource (DELETE)",
                "websocket" => "open a WebSocket connection",
                _ => "",
            },
        ),
    };
    if action == "local" {
        (local.replace("${origin}", origin), None)
    } else {
        (
            site.replace("${origin}", origin)
                .replace("${action}", label),
            Some(all),
        )
    }
}
