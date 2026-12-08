#!/bin/sh
set -eu

umask 077
mkdir -p \
    /data/ssh-executor/home \
    /data/ssh-executor/run \
    /data/ssh-executor/authorized_keys \
    /data/ssh-executor/state/host_keys
chmod 0755 /data /data/ssh-executor /data/ssh-executor/home
chown 0:19999 /data/ssh-executor/run
chmod 0770 /data/ssh-executor/run
chmod 0700 /data/ssh-executor/state
# sshd checks public keys after dropping to the account UID. Only the public
# key directory is traversable; the private host key and registry stay private.
chown 0:0 /data/ssh-executor/authorized_keys
chmod 0711 /data/ssh-executor/authorized_keys
exec /usr/bin/tini -g -- python3 /opt/galaris-executor/executord.py serve
