#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
umask 077
env_file=.local/pilot.env
browser=galaris-agent-e2e-203829-runner:latest
primary=pilote@example.invalid
reader=lecteur-pilote@example.invalid
agent_code=assistant-pilote-rust
room_label='Conversation de démonstration'

configure() {
    mkdir -p .local
    local back front
    if [[ -e $env_file ]]; then
        if [[ -n ${PILOT_BACK_IMAGE:-} ]]; then
            back=$(docker image inspect --format '{{.Id}}' -- "$PILOT_BACK_IMAGE")
            sed "s/^PILOT_BACK_IMAGE=.*/PILOT_BACK_IMAGE=$back/" "$env_file" > "$env_file.new"
            mv -- "$env_file.new" "$env_file"
        fi
        return 0
    fi
    back=${PILOT_BACK_IMAGE:-$(sed -n 's/^Runtime tag: //p' ../refs/from-dev-20261208/pilote-build-rust.log | tail -1)}
    front=${PILOT_FRONT_IMAGE:-galaris-rust-pilot-front:local}
    [[ -n $back ]] || { echo 'Image Rust du pilote non disponible.' >&2; return 1; }
    back=$(docker image inspect --format '{{.Id}}' -- "$back")
    front=$(docker image inspect --format '{{.Id}}' -- "$front")
    {
        printf 'PILOT_BACK_IMAGE=%s\nPILOT_FRONT_IMAGE=%s\nPILOT_PORT=%s\n' "$back" "$front" "${PILOT_PORT:-8489}"
        printf 'PILOT_DB_PASSWORD=%s\n' "$(openssl rand -hex 22)"
        printf 'PILOT_MASTER_KEY=%s\n' "$(openssl rand -hex 32)"
        printf 'PILOT_PASSWORD=Pilot-%s\n' "$(openssl rand -hex 16)"
        printf 'PILOT_READER_PASSWORD=Reader-%s\n' "$(openssl rand -hex 16)"
    } > "$env_file.new"
    mv -- "$env_file.new" "$env_file"
}

case "${1:-}" in
    start) configure ;;
    check|check-memory|credentials|status|stop|logs) ;;
    *) printf 'Usage: %s {start|check|check-memory|credentials|status|stop|logs}\n' "$0" >&2; exit 2 ;;
esac
[[ -f $env_file ]] || { echo 'Le pilote n’a pas encore été initialisé.' >&2; exit 1; }
source "$env_file"
[[ $PILOT_PORT =~ ^[0-9]+$ && $PILOT_PORT -ge 1024 && $PILOT_PORT -le 65535 ]]
origin="http://localhost:$PILOT_PORT"
compose=(docker compose --env-file "$env_file" -f compose.yaml -p galaris-rust-pilot)

database() {
    "${compose[@]}" exec -T postgres psql -XAt -q -v ON_ERROR_STOP=1 -U rust_pilot -d rust_pilot "$@"
}
api() {
    local method=$1 route=$2 token=${3:-} body=${4:-}
    local -a args=(--fail --silent --show-error --max-time 25 -X "$method" -H "Origin: $origin" -H "Host: localhost:$PILOT_PORT")
    if [[ -n $token ]]; then args+=(-H "Authorization: Bearer $token"); fi
    if [[ -n $body ]]; then args+=(-H 'Content-Type: application/json' --data-binary @-); fi
    if ! printf '%s' "$body" | "${compose[@]}" exec -T backend curl "${args[@]}" "http://127.0.0.1:8000/api$route"; then
        printf 'Échec de préparation du pilote (%s %s).\n' "$method" "$route" >&2
        return 1
    fi
}
credentials_json() {
    jq -nc --arg email "$1" --arg password "$2" --arg name "$3" \
        '{email:$email,password:$password,display_name:$name,language:"fr"}'
}
bootstrap() {
    local primary_json reader_json token profile title agent room initial=false
    primary_json=$(credentials_json "$primary" "$PILOT_PASSWORD" 'Pilote Rust')
    reader_json=$(credentials_json "$reader" "$PILOT_READER_PASSWORD" 'Lecteur de contrôle')
    if [[ $(api GET /auth/registration-status | jq -r .initial_admin_required) == true ]]; then
        initial=true
        api POST /auth/register '' "$primary_json" >/dev/null
    fi
    token=$(api POST /auth/login-json '' "$primary_json" | jq -er .access_token)
    if [[ $(database -v email="$reader" <<'SQL'
SELECT count(*) FROM users WHERE email=:'email';
SQL
) == 0 ]]; then
        api POST /auth/users "$token" "$reader_json" >/dev/null
    fi
    profile=$(database -v email="$reader" -v initial="$initial" <<'SQL'
BEGIN;
INSERT INTO public.roles(code,display_name) VALUES ('pilot_document_reader','Lecteur du pilote') ON CONFLICT (code) DO NOTHING;
INSERT INTO public.role_privileges(role_id,privilege_id)
    SELECT r.id,p.id FROM public.roles r CROSS JOIN public.privileges p WHERE r.code='pilot_document_reader' AND p.code='DOCUMENT_ACCESS'
    ON CONFLICT DO NOTHING;
INSERT INTO public.assignments(user_id,role_id,is_default)
    SELECT u.id,r.id,true FROM public.users u CROSS JOIN public.roles r WHERE u.email=:'email' AND r.code='pilot_document_reader'
    AND NOT EXISTS (SELECT FROM public.assignments a WHERE a.user_id=u.id)
    ON CONFLICT DO NOTHING;
INSERT INTO public.llm_providers(name,provider_type,base_url)
    SELECT 'Pilote local simulé','openai_compatible','http://provider:8777/v1'
    WHERE NOT EXISTS (SELECT FROM public.llm_providers WHERE name='Pilote local simulé');
INSERT INTO public.llms(llm_provider_id,code,llm_name,label)
    SELECT id,'pilote-texte-local','pilote-texte-local','Texte simulé' FROM public.llm_providers
    WHERE name='Pilote local simulé' AND NOT EXISTS (SELECT FROM public.llms WHERE code='pilote-texte-local');
INSERT INTO public.llms(llm_provider_id,code,llm_name,label,primary_capability,service_capabilities)
    SELECT id,'pilote-vecteur-local','pilote-vecteur-local','Vecteurs simulés','embedding','["embedding"]'
    FROM public.llm_providers WHERE name='Pilote local simulé'
    AND NOT EXISTS (SELECT FROM public.llms WHERE code='pilote-vecteur-local');
INSERT INTO public.llm_profiles(code,label,created_at,updated_at,text_low_llm_id,text_standard_llm_id)
    SELECT 'pilote-rust-local','Pilote local — simulé',now(),now(),id,id FROM public.llms WHERE code='pilote-texte-local'
    ON CONFLICT (code) DO NOTHING;
UPDATE public.llm_profiles SET vector_llm_id=(SELECT id FROM public.llms WHERE code='pilote-vecteur-local')
    WHERE code='pilote-rust-local' AND vector_llm_id IS NULL;
UPDATE public.params SET value=(SELECT id::text FROM public.llm_profiles WHERE code='pilote-rust-local')
    WHERE name='llm_profile_id' AND (:'initial'::boolean OR value IS NULL OR value='');
UPDATE public.params SET value='fr' WHERE name='DEFAULT_LANGUAGE' AND (value IS NULL OR value='');
SELECT id FROM public.llm_profiles WHERE code='pilote-rust-local';
COMMIT;
SQL
)
    [[ $profile =~ ^[0-9]+$ ]]
    agent=$(database -c "SELECT id FROM public.agents WHERE code='$agent_code' AND deleted_at IS NULL")
    if [[ -z $agent ]]; then
        title=$(database -c 'SELECT id FROM public.titles ORDER BY id LIMIT 1')
        agent=$(api POST /agents "$token" "$(jq -nc --arg code "$agent_code" --argjson title "$title" --argjson profile "$profile" \
            '{code:$code,first_name:"Assistant",last_name:"pilote",title_id:$title,profile_id:$profile,agent_driver:"internal"}')" | jq -er '.id // .agent.id')
    fi
    [[ $agent =~ ^[0-9]+$ ]]
    room=$(database -c "SELECT r.id FROM public.messenger_rooms r JOIN public.connections c ON r.connection_id=c.id WHERE c.agent_id=$agent AND r.label='Conversation de démonstration' LIMIT 1")
    if [[ -z $room ]]; then
        room=$(api POST /chat/rooms "$token" "$(jq -nc --argjson agent "$agent" --arg label "$room_label" '{agent_id:$agent,label:$label}')" | jq -er .id)
    fi
    [[ $room =~ ^[a-f0-9-]{36}$ ]]
    api PUT /auth/me/help-dismissals/onboarding.welcome "$token" >/dev/null
    printf '%s\n' "$room" > .local/room
}

case "$1" in
    start)
        "${compose[@]}" up --detach --wait --wait-timeout 60 postgres provider
        "${compose[@]}" run --rm --no-deps backend dbadmin synchronize --mode test >/dev/null
        "${compose[@]}" up --detach --wait --wait-timeout 90 backend
        bootstrap
        "${compose[@]}" up --detach frontend
        deadline=$((SECONDS + 30))
        until curl --noproxy '*' -fs --max-time 4 "$origin/api/health/ready" >/dev/null; do
            (( SECONDS < deadline )) || { echo 'Le frontal du pilote ne relaie pas la santé du backend.' >&2; exit 1; }
            sleep 1
        done
        printf 'Pilote disponible sur %s\nChat %s/chat?room=%s\n' "$origin" "$origin" "$(cat .local/room)"
        ;;
    check-memory)
        if [[ $(database <<'SQL'
SELECT count(*) FROM public.params v
JOIN public.llm_profiles f ON f.id::text=v.value
JOIN public.llms m ON m.id=f.vector_llm_id
JOIN public.llm_providers p ON p.id=m.llm_provider_id
WHERE v.name='llm_profile_id' AND f.code='pilote-rust-local'
  AND m.code='pilote-vecteur-local' AND p.base_url='http://provider:8777/v1';
SQL
) != 1 ]]; then
            echo 'Le contrôle Mémoire nécessite le profil local simulé comme profil courant.' >&2
            exit 1
        fi
        agent=$(database -c "SELECT id FROM public.agents WHERE code='$agent_code' AND deleted_at IS NULL")
        [[ $agent =~ ^[0-9]+$ ]]
        export PILOT_PASSWORD
        "${compose[@]}" exec -T -e PILOT_USER="$primary" -e PILOT_PASSWORD -e PILOT_AGENT_ID="$agent" \
            provider node --input-type=module < qualify-memory.mjs
        ;;
    check)
        front=$("${compose[@]}" ps -q frontend)
        [[ -n $front ]]
        export PILOT_PASSWORD PILOT_READER_PASSWORD
        docker run --rm --pull=never --network "container:$front" --shm-size=256m --tmpfs /scratch:mode=1777 \
            -e TMPDIR=/scratch -e PILOT_PORT="$PILOT_PORT" -e PILOT_USER="$primary" -e PILOT_PASSWORD \
            -e PILOT_READER="$reader" -e PILOT_READER_PASSWORD -e PILOT_ROOM="$(cat .local/room)" \
            --mount "type=bind,src=$PWD/smoke.mjs,dst=/pilot-smoke.mjs,readonly" \
            --entrypoint node "$browser" /pilot-smoke.mjs
        ;;
    credentials) printf 'URL %s\nCompte %s\nMot de passe %s\n' "$origin" "$primary" "$PILOT_PASSWORD" ;;
    status) "${compose[@]}" ps ;;
    stop) "${compose[@]}" stop ;;
    logs) "${compose[@]}" logs --tail 60 backend frontend ;;
esac
