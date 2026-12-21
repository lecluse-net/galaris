#!/bin/sh
set -eu
cd /run/provider-private
umask 077
openssl req -x509 -newkey rsa:2048 -nodes -days 1 -subj '/CN=Synthetic provider CA' \
    -addext 'basicConstraints=critical,CA:TRUE' -keyout ca.key -out /run/provider-public/ca.pem
chmod 644 /run/provider-public/ca.pem
openssl req -new -newkey rsa:2048 -nodes -subj '/CN=openrouter.ai' -keyout server.key -out server.csr
printf '%s\n' 'subjectAltName=DNS:openrouter.ai,DNS:chatgpt.com' 'extendedKeyUsage=serverAuth' > server.ext
openssl x509 -req -in server.csr -CA /run/provider-public/ca.pem -CAkey ca.key \
    -set_serial 1 -days 1 -extfile server.ext -out server.pem
