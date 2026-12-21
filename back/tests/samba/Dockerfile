FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update && apt-get install -y --no-install-recommends samba smbclient \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd synthetic \
    && useradd -M -g synthetic writer \
    && printf 'synthetic-writer-password\nsynthetic-writer-password\n' | smbpasswd -s -a writer
COPY smb.conf /etc/samba/smb.conf
CMD ["sh", "-c", "mkdir -p /shares/synthetic && chown writer:synthetic /shares/synthetic && chmod 2770 /shares/synthetic && exec smbd --foreground --no-process-group --debug-stdout"]
