BEGIN { FS = "|" }

function invalid(message) {
    print "Suivi Rust : " message > "/dev/stderr"
    errors = 1
}

function add_file(path,    parts, depth, i, start, layer, name, file, module, test, lang) {
    seen[path] = 1
    depth = split(path, parts, "/")
    file = parts[depth]
    if (parts[1] == "back") {
        start = 2
        lang = "py"
        if (depth == 2 && file != "conftest.py") module = "bootstrap"
    } else if (parts[2] == "src") {
        start = 3
        lang = file ~ /\.sql$/ ? "sql" : "rs"
        if (depth == 3) module = "bootstrap"
    } else if (parts[2] == "tests") {
        if (parts[3] == "dbadmin") module = "core.dbadmin"
        else if (file ~ /^document-/) module = "app.document"
        else if (file ~ /^console-/) module = "app.console"
        else if (file ~ /^(auth|smtp)/) module = "core.user"
        else if (file == "realtime.py") module = "core.websocket"
        else module = "bootstrap"
        modules[module] = 1
        counts[module, "rs-test"]++
        return
    }

    layer = parts[start]
    name = parts[start + 1]
    if (!module && layer ~ /^(app|bridge|core)$/ && name !~ /^(__init__\.py|mod\.rs)$/) {
        sub(/\.(rs|py)$/, "", name)
        module = layer "." name
    }
    if (!module) return
    # The candidate still exposes Task. Attribute its files to Work without asserting API parity.
    if (module == "app.task") {
        if (lang == "py") legacy_python = 1
        else legacy_rust = 1
        module = "app.work"
    }
    for (i = start; i < depth; i++) {
        if (parts[i] == "default-agent") return
        if (parts[i] ~ /^(tests?|fixtures)$/) test = 1
    }
    if (file ~ /^(tests?\.|test_|conftest\.py$)|_(tests?|test_support)\.rs$/) test = 1
    modules[module] = 1
    if (lang == "sql" && test) return
    counts[module, lang (test ? "-test" : "")]++
    if (lang == "rs" && !test && file ~ /^(mod|lib|models|privileges|schemas|contracts)\.rs$/)
        counts[module, "declaration"]++
}

function share(n, d) { return d ? sprintf("%.1f%%", 100 * n / d) : "—" }

function count_ratio(n, d) { return sprintf("%d/%d (%s)", n, d, share(n, d)) }

function suite_label(result) {
    return result == "passed" ? "réussie" : (result == "failed" ? "échouée" : "non exécutée")
}

/^(#|[[:space:]]*$)/ { next }
$1 == "snapshot" && NF == 3 { revision = $2; snapshot = $3; next }
$1 == "suite" && NF == 3 { status[$2] = $3; suite_names[++suite_count] = $2; next }
$1 == "active" && NF == 2 {
    module = $2 == "app.task" ? "app.work" : $2
    declared[module] = modules[module] = 1
    next
}
$1 == "file" && NF == 2 { add_file($2); next }
$1 == "receipt" && NF == 2 {
    if ($2 in received) invalid("réception dupliquée : " $2)
    received[$2] = 1
    receipt_order[++recorded] = $2
    next
}
$1 == "proxy" {
    routes[++route_count] = substr($0, 7)
    next
}
$1 == "contract" && NF == 7 {
    module = $2
    key = module "/" $3
    stage = $4
    if (key in stages || $3 !~ /^[a-z0-9-]+$/ || $7 == "" ||
        stage !~ /^(absent|candidate|wired)$/ ||
        ($5 != "-" && (stage != "wired" || !($5 in status))) ||
        ((stage == "absent") != ($6 == "-"))) {
        invalid("contrat invalide ou dupliqué : " key)
        next
    }
    owners[key] = module
    stages[key] = stage
    gates[key] = $5
    sources[key] = $6
    descriptions[key] = $7
    next
}
{ invalid("enregistrement invalide à la ligne " NR) }

END {
    for (key in stages) {
        module = owners[key]
        if (!(module in modules)) invalid("module inconnu : " module)
        if (sources[key] != "-" && !(sources[key] in seen))
            invalid("fichier de preuve introuvable : " sources[key])
        scope[module]++
        totals[stages[key]]++
        if (stages[key] == "wired") native[module]++
        if (stages[key] == "wired" && status[gates[key]] == "passed") verified[module]++
    }
    for (module in received) {
        # Some modules are called directly by the server, not activated from
        # back/modules.py. Keep those distinct from an unknown receipt key.
        if (!(module in declared) && !(counts[module, "py"] && counts[module, "rs"] && scope[module]))
            invalid("module reçu absent de l’inventaire : " module)
        receipt_count++
        if (module in declared) active_receipts++
    }
    if (!revision || !snapshot || !length(declared) || errors) exit 2

    print "# Suivi de la migration Rust"
    printf "\n- HEAD : `%s`. Empreinte des entrées locales : `%s`.\n", revision, snapshot
    printf "- Portes du relevé : "
    for (i = 1; i <= suite_count; i++) {
        gate = suite_names[i]
        printf "`%s` **%s**%s", gate, suite_label(status[gate]), i < suite_count ? ", " : ".\n"
    }
    printf "- **%d modules reçus à 100 %%** dans le [registre de réception](project/plans/migration-progressive-rust.md). Ces preuves restent liées à leurs instantanés documentés.\n", receipt_count
    for (module in modules) {
        py += counts[module, "py"]
        rs += counts[module, "rs"]
        declared_count += declared[module]
        if (scope[module]) inventoried++
    }
    printf "\nLe registre couvre **%d modules déclarés côté Python**, dont **%d reçus à 100 %%** et **%d à qualifier**. ", declared_count, active_receipts, declared_count - active_receipts
    if (receipt_count > active_receipts) printf "Réceptions hors liste d’activation **%d**.\n", receipt_count - active_receipts
    else print ""
    if (recorded) {
        print "\n### Modules reçus, du plus récent au plus ancien dans le registre\n"
        for (i = recorded; i >= 1; i--) {
            module = receipt_order[i]
            printf "%s`%s`%s", i == recorded ? "" : ", ", module, declared[module] ? "" : " (hors liste)"
        }
        print ".\n"
    }
    printf "Le relevé couvre %d périmètres fonctionnels.\n", inventoried
    printf "**%d fichiers Rust / %d Python** hors tests, soit **%s** des fichiers de code dans ce périmètre.\n",
        rs, py, share(rs, rs + py)
    if (legacy_python || legacy_rust) {
        location = legacy_python && legacy_rust ? "Python et Rust" : (legacy_python ? "Python" : "Rust")
        printf "\nLes fichiers historiques `app/task` (%s) sont attribués à `app.work`. Les API et schémas ne sont pas déclarés équivalents.\n", location
    }
    printf "\nLe serveur Rust autonome expose **%d contrats**. Le registre en classe %d comme partiels et %d comme absents.\n",
        totals["wired"], totals["candidate"], totals["absent"]
    print "\n## Routage de l’application\n"
    printf "Le [relais commun à Nginx et Vite](front/coexist-routes.conf) contient **%d règles** vers Rust. ", route_count
    print "Une règle peut couvrir plusieurs méthodes et chemins. Les autres appels API restent sur Python."
    print "Ce relevé décrit la configuration du dépôt. Il ne vérifie ni le déploiement ni les réponses HTTP."
    if (route_count) {
        print "\n<details>\n<summary>Afficher les règles de routage</summary>\n\n```nginx"
        for (i = 1; i <= route_count; i++) print routes[i]
        print "```\n\n</details>"
    }
    print "\n## Inventaire par module\n"
    print "Branché et vérifié portent sur les contrats recensés. « N/D » signifie que le périmètre fonctionnel n’est pas encore recensé."
    print "La réception consignée et les vérifications rejouées sur l’empreinte du relevé sont indépendantes."
    print "Les déclarations Rust sont incluses dans les fichiers Rust. Les tests intégrés à un fichier de production ne sont pas des fichiers séparés."
    print "Les scénarios et utilitaires du banc Rust sont comptés dans Tests Rust, même s’ils sont écrits en shell ou en Python."
    print "\n| Module | Déclaré Python | Fichiers Rust/Py | Part Rust | Décl. Rust | Tests Rust/Py | SQL Rust | Branché | Vérifié au relevé | Réception consignée |"
    print "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|"
    # LC_ALL=C and the fixed module keys make report ordering independent of awk hash order.
    table_order = "sort -t '|' -k2,2"
    for (module in modules) {
        rust = counts[module, "rs"] + 0
        python = counts[module, "py"] + 0
        printf "| `%s` | %s | %d/%d | %s | %d | %d/%d | %d | %s | %s | %s |\n",
            module, declared[module] ? "oui" : "—", rust, python, share(rust, rust + python),
            counts[module, "declaration"], counts[module, "rs-test"], counts[module, "py-test"],
            counts[module, "sql"],
            scope[module] ? count_ratio(native[module], scope[module]) : "N/D",
            scope[module] ? count_ratio(verified[module], scope[module]) : "N/D",
            received[module] ? "100 %" : "—" | table_order
    }
    close(table_order)
    print "\n## Contrats et preuves\n"
    print "| Périmètre | Contrat observable | État | Indice dans le candidat | Porte |"
    print "|---|---|---|---|---|"
    for (key in stages) {
        stage = stages[key]
        result = stage == "absent" ? "absent" : (stage == "candidate" ? "partiel/non branché" : "branché")
        gate = gates[key]
        evidence = gate == "-" ? "—" : gate " (" suite_label(status[gate]) ")"
        if (gate != "-" && status[gate] == "passed") result = "vérifié"
        source = sources[key] == "-" ? "—" : "`" sources[key] "`"
        printf "| `%s` | %s | %s | %s | %s |\n", key, descriptions[key], result, source, evidence | table_order
    }
    close(table_order)
}
