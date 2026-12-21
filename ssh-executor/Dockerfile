FROM ubuntu:26.04@sha256:a8417def3fc37c2d8cf513fe69ef871d415a45a27847779fae461c5047710edd

LABEL org.opencontainers.image.title="galaris-ssh-executor"

ENV DEBIAN_FRONTEND=noninteractive \
    PYTHONDONTWRITEBYTECODE=1 \
    PYTHONUNBUFFERED=1

RUN apt-get update \
    && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends \
        bash \
        build-essential \
        ca-certificates \
        coreutils \
        curl \
        git \
        jq \
        openssh-client \
        openssh-server \
        procps \
        python3 \
        python3-dev \
        python3-venv \
        rsync \
        tini \
        util-linux \
    && rm -rf /var/lib/apt/lists/*

# Ubuntu ships Pebble outside dpkg. This image uses tini as its only init.
RUN rm -f /usr/bin/pebble

COPY sshd_config /etc/ssh/sshd_config
COPY executord.py /opt/galaris-executor/executord.py
COPY galaris-exec /usr/local/bin/galaris-exec
COPY entrypoint.sh /usr/local/bin/galaris-executor-entrypoint

RUN chmod 0755 \
        /opt/galaris-executor/executord.py \
        /usr/local/bin/galaris-exec \
        /usr/local/bin/galaris-executor-entrypoint \
    && mkdir -p \
        /data/ssh-executor/home \
        /data/ssh-executor/run \
        /data/ssh-executor/authorized_keys \
        /data/ssh-executor/state/host_keys

EXPOSE 22

ENTRYPOINT ["/usr/local/bin/galaris-executor-entrypoint"]
