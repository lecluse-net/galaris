"""French i18n catalog for work scheduling and administration."""

default: dict[str, object] = {
    "work_collab": {
        "request_label": "Demande à ${peer}",
        "late_complement": (
            "📩 Complément — **${peer}** a finalement répondu après le délai :\n\n${answer}"
        ),
        "late_complement_with_question": (
            "📩 Complément — **${peer}** a finalement répondu après le délai à « ${question} » :\n\n${answer}"
        ),
        "peer_failed": "Le collègue n’a pas pu traiter la demande car son travail a échoué.",
        "empty_response": "(réponse vide)",
        "no_response": "aucune réponse",
        "peer": "le collègue",
        "timeout": "Aucune réponse de ${peer} avant l’expiration du délai.",
        "resume_prompt": (
            "Voici les résultats des travaux délégués ou demandés. Certains peuvent être vides, "
            "en échec ou tardifs ; ne signalez au demandeur que les problèmes qui comptent. "
            "Synthétisez maintenant ces résultats et répondez au demandeur. Ne répétez pas et "
            "ne déléguez pas à nouveau les demandes déjà résolues :"
        ),
    },
    "work_mcp": {
        "self_delegation": (
            "Auto-délégation refusée : vous êtes déjà l’agent cible. Exécutez l’objectif dans "
            "le travail courant au lieu d’appeler work_run sur vous-même."
        ),
        "agent_not_found": "L’agent cible ${agent_id} de la délégation n’existe pas.",
        "document_access_required": "L’agent ${agent_id} n’a pas l’accès ${access} à ${uri}. Aucun travail n’a été créé. Demandez à son propriétaire ou à un responsable du partage autorisé d’accorder l’accès avec document_share, puis réessayez.",
        "already_terminal": "Le travail est déjà terminé.",
        "work_not_found": "Travail introuvable : ${work_id}",
        "selector_required": "work_get nécessite work_id ou uuid",
        "invalid_uuid": "URI ou UUID de travail invalide : ${work_id}",
        "ambiguous_uuid_prefix": "Préfixe d’UUID ambigu : ${work_id}",
        "root_only": "Cette commande exige un travail racine ou délégué à un collègue, pas une étape du plan.",
        "self_stop": "Auto-arrêt refusé : la cible est le travail courant.",
        "stopped_by": "Travail arrêté définitivement par ${stopper}.",
        "stopped_by_with_reason": "Travail arrêté définitivement par ${stopper}. Motif : ${reason}",
        "stopped_count": "Travail arrêté définitivement (${count} travail(s) marquée(s) ERROR).",
        "paused_delegation": (
            "Votre travail est en pause. Vous ne pouvez pas créer de travail délégué avant sa reprise."
        ),
        "round_limit": (
            "La limite des cycles de délégation est atteinte. Concluez avec les résultats déjà "
            "disponibles au lieu de créer de nouvelles travaux délégués."
        ),
    },
    "work_scheduler": {
        "budget_exhausted": "Admission différée : ${reason}. Le travail reprendra lorsque la capacité sera disponible ; les résultats existants sont conservés.",
        "budget_user_capacity": "limite de travaux simultanées du propriétaire atteinte",
        "budget_time": "limite de temps écoulé atteinte",
        "budget_tokens": "capacité de jetons épuisée, réservations actives comprises",
        "budget_cost": "capacité de coût épuisée, réservations actives comprises",
        "budget_cycle": "une boucle dans la filiation des travaux nécessite une vérification",
        "action_failed": "L’action a renvoyé un résultat en échec.",
        "interactive_slot_reserved": "Créneau interactif réservé ; l’action n’a pas été lancée.",
        "interrupted_after_children": "L’exécution s’est arrêtée après la création de travaux délégués.",
        "failed_after_attempts": "Échec après ${count} tentative(s) : ${error}",
        "orphan_recovered": "Un travail EXEC orpheline a été reprise automatiquement.",
        "orphan_unsafe": (
            "Le travail EXEC orpheline n’a pas été rejouée car une tentative précédente a utilisé des outils."
        ),
    },
    "work_api": {
        "errors": {
            "not_found": "Travail introuvable",
            "call_recovery_unavailable": "Ce travail n’a pas d’exécution interne active à interrompre.",
            "call_recovery_stale": "L’exécution ou la demande de reprise a changé. Actualise son activité avant de réessayer.",
            "cannot_restart": "Le travail ne peut pas être redémarrée depuis le statut ${status}.",
            "paused": "Le travail est en pause. Reprenez-la avant de la redémarrer.",
            "revision_conflict": "Révision ${expected} attendue ; la révision courante est ${current}.",
            "modified_concurrently": "Le travail ${work_id} a été modifiée par une autre transaction.",
            "immutable_fields": "Ces champs ne peuvent plus être modifiés après le démarrage du travail : ${fields}",
            "action_running": "Une action est actuellement en cours sur ce travail.",
            "active_delete": "Le travail ${work_id} est active. Annulez-la avant de la supprimer.",
            "cancelled_by_user": "Travail annulée par un utilisateur.",
            "force_terminated_by_user": "Travail terminée de force par un utilisateur.",
            "retained": "Le travail ${work_id} est encore nécessaire à une opération en cours et ne peut pas être supprimée.",
        },
    },
}
