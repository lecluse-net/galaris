"""French language data used for LLM routing."""

ACTION_KEYWORDS: tuple[str, ...] = (
    "analyse",
    "appelle",
    "cherche",
    "corrige",
    "crée",
    "cree",
    "déploie",
    "exécute",
    "exporte",
    "importe",
    "installe",
    "lance",
    "mets à jour",
    "met à jour",
    "modifie",
    "publie",
    "récupère",
    "recupere",
    "résume",
    "supprime",
    "trouve",
    "vérifie",
    "verifie",
)

default: dict[str, object] = {
    "personal_speech": {
        "user_unavailable": "Cet utilisateur n’est plus disponible.",
        "profile_unavailable": "Ce profil LLM n’est plus disponible.",
        "voice_unavailable": "Choisissez une voix de synthèse active dans vos préférences personnelles.",
        "transcription_unavailable": "Configurez un modèle de transcription actif dans votre profil LLM.",
        "empty_document": "Ce document ne contient aucun texte à lire.",
        "invalid_offset": "La position de lecture dépasse le texte du document.",
        "invalid_audio": "L’enregistrement est vide ou son format audio n’est pas pris en charge.",
        "audio_too_large": "L’enregistrement dépasse la limite de 20 Mio.",
        "provider_failed": "Le service vocal n’a pas pu traiter la demande. Vérifiez votre configuration vocale.",
    },
    "llm_api": {
        "unknown_provider": "Inconnu",
        "model_installed": "Modèle ${model_name} installé avec succès",
        "model_deleted": "Modèle ${model_name} supprimé avec succès",
        "client_disconnected": "Le client s’est déconnecté pendant le streaming",
        "errors": {
            "provider_quota_unsupported": "Ce fournisseur n’expose pas de quotas ou de crédits consultables.",
            "provider_quota_unavailable": "Consommation indisponible. Vérifiez la connexion et les droits de la clé API.",
            "management_key_unsupported": "Ce fournisseur ne prend pas en charge une clé de gestion distincte.",
            "profile_selector_invalid": "Modèle de profil '${model}' invalide pour cet endpoint. Utilisez profil/usage/niveau.",
            "profile_selector_unavailable": "Le modèle de profil '${model}' n’est pas configuré ou est indisponible.",
            "profile_selector_conflict": "Le modèle de profil '${model}' ne correspond pas au modèle figé pour cette requête.",
            "inference_not_found": "Inférence introuvable.",
            "inference_attempt_not_found": "Tentative d’inférence introuvable.",
            "inference_runtime_required": "Utilisez la passerelle du runtime pour les appels liés à une exécution.",
            "inference_agent_not_found": "Agent introuvable.",
            "provider_not_found": "Fournisseur ${provider_id} introuvable",
            "provider_inactive": "Le fournisseur ${provider_name} est inactif",
            "subscription_confirmation_required": "La confirmation explicite de l’usage personnel de l’abonnement ChatGPT est obligatoire avant d’utiliser ou de connecter ce fournisseur",
            "subscription_owner_required": "Sélectionnez l’utilisateur Galaris titulaire de l’abonnement ChatGPT avant d’activer ou de connecter ce fournisseur",
            "subscription_owner_invalid": "Le titulaire de l’abonnement ChatGPT doit être un utilisateur Galaris actif",
            "subscription_owner_already_configured": "Ce titulaire dispose déjà d’une connexion ChatGPT",
            "subscription_assignment_only": "Enregistrez le changement de titulaire séparément des réglages du compte",
            "subscription_owner_unsupported": "Un titulaire d’abonnement ne peut être défini que pour le fournisseur ChatGPT",
            "subscription_connection_missing": "Connectez votre compte ChatGPT dans Mon profil pour utiliser un modèle ChatGPT",
            "subscription_connection_inactive": "Votre connexion ChatGPT personnelle est désactivée",
            "subscription_user_mismatch": "Cet abonnement ChatGPT est réservé à son titulaire Galaris. Utilisez un fournisseur OpenAI API pour les autres utilisateurs",
            "subscription_messenger_unlinked": "Cette identité Messenger n’est pas associée au titulaire de l’abonnement ChatGPT dans « Mon profil »",
            "subscription_mail_background": "La relève automatique des mails exige un modèle hors abonnement ChatGPT. Configurez le même usage dans le profil de secours applicable avec un fournisseur API actif.",
            "subscription_requester_unknown": "Impossible d’attribuer cet appel au titulaire de l’abonnement ChatGPT. Utilisez un fournisseur OpenAI API ou une exécution liée à un utilisateur autorisé",
            "provider_install_unsupported": "Le fournisseur ${provider_name} ne prend pas en charge l’installation de modèles",
            "provider_delete_unsupported": "Le fournisseur ${provider_name} ne prend pas en charge la suppression de modèles",
            "model_id_required": "Le champ model_id est obligatoire",
            "metadata_fetch_failed": "Impossible de récupérer les métadonnées du modèle : ${error}",
            "llm_not_found": "Modèle LLM ${llm_id} introuvable",
            "llm_code_not_found": "Modèle LLM « ${llm_id} » introuvable",
            "models_fetch_failed": "Impossible de récupérer les modèles du fournisseur : ${error}",
            "transcription_models_fetch_failed": "Impossible de récupérer les modèles de transcription : ${error}",
            "install_failed": "Impossible d’installer le modèle : ${error}",
            "delete_failed": "Impossible de supprimer le modèle : ${error}",
            "call_not_found": "Appel LLM introuvable",
            "call_stop_unavailable": "Cet appel ne dispose pas d’une commande d’arrêt. Utilisez les commandes de le travail ou du processus associé.",
            "inference_call_protected": "Cet appel est en cours ou un travail utilise encore sa trace.",
            "invalid_llm_token": "Jeton LLM absent ou invalide",
            "code_in_use": "Le code LLM « ${code} » est déjà utilisé",
            "invalid_profile_model_id": "Identifiant LLM invalide dans le champ de profil « ${model_field} » : « ${value} ». L’identifiant doit être un entier.",
            "code_required": "Le code LLM est obligatoire",
            "model_required": "Un modèle LLM est obligatoire",
            "provider_for_llm_not_found": "Le fournisseur du modèle LLM « ${llm_code} » est introuvable",
            "invalid_proxy_model": (
                "Le modèle doit être un identifiant Galaris au format « llm-<id> »"
            ),
            "work_not_found": "Travail ${work_id} introuvable",
            "runtime_run_context_required": "Ce harnais doit fournir le contexte de son exécution pour appeler un LLM.",
            "runtime_run_context_invalid": "Le contexte d’exécution du harnais est invalide, périmé ou incohérent.",
            "managed_runtime_work_required": (
                "Un appel LLM de runtime géré doit être rattaché à un travail Galaris"
            ),
            "work_wrong_runtime_agent": (
                "Le travail ${work_id} n’est pas attribuée à l’agent runtime ${agent_id}"
            ),
            "provider_connection_error": (
                "Erreur de connexion au fournisseur : ${error}"
            ),
            "profile_not_found": "Profil ${profile_id} introuvable",
            "profile_label_required": "Le libellé du profil est obligatoire",
            "profile_label_too_long": "Le libellé du profil ne peut pas dépasser 100 caractères",
            "profile_label_in_use": "Un profil nommé « ${label} » existe déjà",
            "last_profile_delete_forbidden": (
                "Impossible de supprimer le dernier profil : au moins un profil doit toujours exister"
            ),
            "profile_param_invalid": (
                "Le champ « ${parameter} » n’est pas un champ de modèle d’un profil LLM"
            ),
            "profile_value_invalid": (
                "Valeur de modèle invalide pour « ${parameter} » : ${value}"
            ),
        },
        "connection": {
            "success": "Connexion réussie à ${provider_name}",
            "failed": "Échec de la connexion",
            "http_error": "Erreur HTTP ${status}",
            "invalid_key": "La clé API est invalide ou expirée",
            "access_denied": "Accès refusé ; vérifiez les permissions du fournisseur",
            "endpoint_not_found": "Endpoint introuvable ; vérifiez l’URL",
            "server_error": "Erreur du serveur du fournisseur",
            "cannot_connect": "Impossible de joindre le serveur ; vérifiez l’URL",
            "timeout": "Le délai de la requête est dépassé ; le serveur n’a pas répondu",
        },
    },
    "inference_budget": {
        "grant_requires_active_window": "Le crédit ne peut être ajouté que pendant une période en cours.",
    },
    "anthropic_api": {
        "errors": {
            "invalid_request": "Requête Anthropic invalide",
            "messages_required": (
                "Le tableau « messages » est obligatoire pour l’API Anthropic"
            ),
            "stream_interrupted": (
                "Le flux du fournisseur s’est interrompu pendant la génération"
            ),
            "provider_unavailable": "Le fournisseur du modèle est indisponible",
            "provider_timed_out": "Le fournisseur du modèle n’a pas répondu dans le délai imparti",
            "provider_rejected_request": "Le fournisseur du modèle a rejeté la requête",
        },
    },
}
