FROM debian:trixie-20260623-slim
RUN apt-get update && apt-get install -y --no-install-recommends samba smbclient \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd synthetic \
    && useradd -M -g synthetic writer \
    && printf 'synthetic-writer-password\nsynthetic-writer-password\n' | smbpasswd -s -a writer
COPY smb.conf /etc/samba/smb.conf
CMD ["sh", "-c", "mkdir -p /shares/synthetic && chown writer:synthetic /shares/synthetic && chmod 2770 /shares/synthetic && exec smbd --foreground --no-process-group --debug-stdout"]
