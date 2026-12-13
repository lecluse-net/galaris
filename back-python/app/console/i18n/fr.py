default = {
    "console": {
        "errors": {
            "editor_shutdown": "Un éditeur géré sur cette Console ne s’est pas arrêté après la révocation de sa session. L’ancienne version n’a pas été remplacée. Vérifiez les processus d’éditeur sur la Console et relancez la mise à jour.",
            "connection_missing": "Aucune connexion de console SSH active n’est configurée pour cet agent.",
            "required_parameter": "Le paramètre SSH obligatoire est absent : ${parameter}.",
            "invalid_parameter": "Paramètre SSH ${parameter} invalide : ${value}.",
            "enhanced_required": "Cette opération nécessite galaris-exec sur la machine distante.",
            "manager_unavailable": "Le gestionnaire de l’exécuteur SSH embarqué est indisponible.",
            "credential_schema_unavailable": "La table des clés d’installation de galaris-exec manque dans la base Galaris. Lancez ${command} sur le serveur Galaris, puis réessayez.",
            "credential_database_error": "Galaris n’a pas pu lire ou enregistrer la clé d’installation de galaris-exec. Demandez à votre administrateur de vérifier la base Galaris, puis réessayez.",
        },
        "isolation": {
            "failed": "Le contrôle d’isolation en ${mode} a échoué. ${cause}",
            "read": "lecture seule",
            "edit": "édition",
            "user_namespace": "Le noyau a refusé la création d’un espace de noms utilisateur pour ce compte SSH. Vérifiez la politique des espaces de noms et le journal AppArmor sur la cible SSH.",
            "user_mapping": "Le noyau a refusé d’associer l’UID ou le GID du compte SSH à l’espace de noms de l’éditeur. Vérifiez le journal AppArmor et les restrictions de ce compte sur la cible SSH.",
            "process_namespaces": "Le noyau a refusé de créer les espaces de noms de montage ou de processus de l’éditeur. Vérifiez les restrictions du compte SSH sur la cible.",
            "sandbox_mount": "Le noyau n’a pas pu préparer ou vérifier les montages isolés de l’éditeur. Vérifiez les restrictions de montage sur la cible SSH.",
            "landlock_unavailable": "Le noyau n’a pas pu créer l’isolation Landlock requise pour l’édition. Vérifiez que Landlock est activé et fournit une ABI de niveau 6 ou supérieur sur la cible SSH.",
            "landlock_disabled": "Landlock est désactivé sur la cible SSH et l’ancien binaire exige Landlock. Mettez à jour le backend Galaris qui fournit galaris-exec, puis relancez l’installation.",
            "landlock_apply": "Le noyau a refusé d’appliquer les restrictions Landlock de l’éditeur. Vérifiez la politique de sécurité sur la cible SSH.",
            "unconfirmed": "Le contrôle n’a renvoyé aucun statut de sortie. Vérifiez l’accès SSH, puis réessayez.",
            "unrecognized": "Le binaire n’a pas confirmé que l’isolation est prête. Demandez à votre administrateur de consulter le diagnostic privé dans /data/update-diagnostics sur le serveur Galaris.",
        },
    }
}
