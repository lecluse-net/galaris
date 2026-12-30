#!/usr/bin/env bash
# Runs only in the disposable console-tests build or test container.
set -euo pipefail
test "${1:-}" = --disposable-docker-build
source /build/rust-suites.sh
umask 077
root=$(mktemp -d "${TMPDIR:?}/console-sftp.XXXXXXXX")
pid=
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    userdel fixture-code 2>/dev/null || true
    userdel fixture 2>/dev/null || true
    rm -rf "$root"
}
trap cleanup EXIT
chmod 0755 "$root"
home="$root/home"
code_home="$root/code-home"
repo="$code_home/projet d'atelier"
other_repo="$code_home/second-projet"
port=32222
mkdir -p "$home/repo" "$code_home/.ssh" "$repo" "$other_repo" "$root/outside" /run/sshd
chmod 0755 "$root/outside"
mkdir -p "$root/editor-fixture/bin"
printf "#!/bin/sh\nexit 0\n" > "$root/editor-fixture/bin/code-server"
chmod 0755 "$root/editor-fixture/bin/code-server"
tar -czf "$root/editor-fixture.tar.gz" -C "$root/editor-fixture" .
useradd -M -d "$home" -s /bin/sh fixture
# The account must not be locked for public-key auth. The daemon below never
# accepts passwords, including the deliberately invalid hash on this account.
usermod -p 'invalid-synthetic-hash' fixture
useradd -M -d "$code_home" -s /bin/sh fixture-code
usermod -p 'invalid-synthetic-hash' fixture-code
git init -q "$repo"
git init -q "$other_repo"
printf 'Authorized synthetic checkout note\n' > "$repo/CLAUDE.md"
printf 'Independent synthetic checkout note\n' > "$other_repo/CLAUDE.md"
printf '%s\n' "$repo" > "$root/code-repo"
stat -Lc '%d:%i' "$repo" "$repo/.git" > "$root/code-identities"
printf '%s\n' "$other_repo" > "$root/other-repo"
stat -Lc '%d:%i' "$other_repo" "$other_repo/.git" > "$root/other-identities"
printf 'Instructions synthèse\n' > "$home/repo/CLAUDE.md"
printf 'outside fixture\n' > "$root/outside/CLAUDE.md"
chmod 0644 "$root/outside/CLAUDE.md"
printf 'a\000b' > "$home/repo/null.txt"
printf '\377' > "$home/repo/binary.txt"
ln -s CLAUDE.md "$home/repo/file-alias"
ln -s repo "$home/repo-alias"
ln -s "$root/outside" "$home/outside"
ssh-keygen -q -t ed25519 -N '' -f "$root/server"
ssh-keygen -q -t rsa -b 3072 -N '' -f "$root/server-rsa"
ssh-keygen -q -t ed25519 -N 'synthetic-secret' -f "$root/client"
mkdir "$home/.ssh"
cp "$root/client.pub" "$home/.ssh/authorized_keys"
cp "$root/client.pub" "$code_home/.ssh/authorized_keys"
chown -R fixture:fixture "$home"
chown -R fixture-code:fixture-code "$code_home"
printf '%s\n' "$port" > "$root/port"
cat > "$root/sshd_config" <<EOF
ListenAddress 127.0.0.1
Port $port
HostKey $root/server
HostKey $root/server-rsa
PidFile $root/sshd.pid
AuthorizedKeysFile .ssh/authorized_keys
AllowUsers fixture fixture-code
UsePAM no
PubkeyAuthentication yes
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
AllowTcpForwarding no
X11Forwarding no
Subsystem sftp internal-sftp
Match User fixture
    ForceCommand internal-sftp -R
EOF
/usr/sbin/sshd -f "$root/sshd_config" -t
/usr/sbin/sshd -f "$root/sshd_config" -D -e > "$root/ssh.log" 2>&1 &
pid=$!
attempt=0
until ssh-keyscan -T 1 -t ed25519 -p "$port" 127.0.0.1 >/dev/null 2>&1; do
    attempt=$((attempt + 1))
    if [ "$attempt" -ge 5 ] || ! kill -0 "$pid" 2>/dev/null; then
        cat "$root/ssh.log" >&2
        exit 1
    fi
    sleep 1
done
export GALARIS_TEST_SFTP_FIXTURE="$root"
run_console_tests() {
    if [[ "${GALARIS_TEST_SFTP_FILTER:-}" == *::postgres_* ]]; then
        postgres_cases "$GALARIS_TEST_SFTP_FILTER"
        return
    fi
    if [ -n "${GALARIS_TEST_SFTP_FILTER:-}" ]; then
        test_batch "$GALARIS_TEST_SFTP_FILTER" --ignored --test-threads=1
        return
    fi
    # The build has no database. The PostgreSQL runner owns the postgres_* tests.
    test_batch app::console:: --test-threads=1 &&
        test_batch app::code_server:: --test-threads=1 &&
        test_batch bridge::vscode:: --test-threads=1 &&
        test_batch ::official_ssh_ --ignored --test-threads=1
}
if ! run_console_tests; then
    cat "$root/ssh.log" >&2
    exit 1
fi
