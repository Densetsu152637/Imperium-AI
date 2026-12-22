# syntax=docker/dockerfile:1
#
# The Imperium daemon for a server: the release's own `imperium` and `imperium-core`, not a second
# compile. The release archives (imperium-linux-x64.tar.gz and imperium-linux-arm64.tar.gz, made by
# scripts/ci/package-cli.sh) come in as the named build context `archives`:
#
#   docker build --build-context archives=dist -t imperium-server deploy/server
#
# The archive for the architecture being built is picked by TARGETARCH. Both stages start from the
# same Debian release, pinned by digest (refresh with `docker buildx imagetools inspect
# debian:trixie-slim`).

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS payload

ARG TARGETARCH
RUN --mount=type=bind,from=archives,target=/archives,readonly \
    set -eu; \
    case "${TARGETARCH}" in \
      amd64) platform=x64 ;; \
      arm64) platform=arm64 ;; \
      *) echo "unsupported architecture: ${TARGETARCH}" >&2; exit 1 ;; \
    esac; \
    mkdir /opt/imperium; \
    tar -xzf "/archives/imperium-linux-${platform}.tar.gz" -C /opt/imperium --strip-components=1; \
    chmod -R go-w /opt/imperium; \
    test -x /opt/imperium/imperium; \
    test -x /opt/imperium/imperium-core; \
    test -d /opt/imperium/policy

FROM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0

# Agents run commands in the daemon's environment, so the image has a shell, git and ssh. libdbus-1-3 is
# the shared library the release binary links for its keyring backend (unused here: the store is
# `directory`). Package versions follow the pinned base's release repositories; the base digest is
# what fixes them.
# hadolint ignore=DL3008
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        bash ca-certificates git libdbus-1-3 libnss-wrapper openssh-client tini \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 imperium \
    && useradd --uid 10001 --gid 10001 --home-dir /home/imperium --shell /bin/bash --no-create-home imperium \
    && install -d -o imperium -g imperium \
        /home/imperium /var/lib/imperium /var/lib/imperium/config /var/lib/imperium/data \
        /var/lib/imperium/cache /workspaces /models \
    && install -d -m 0700 -o imperium -g imperium /run/imperium

COPY --from=payload /opt/imperium /opt/imperium
RUN ln -s /opt/imperium/imperium /usr/local/bin/imperium \
    && ln -s /opt/imperium/imperium-core /usr/local/bin/imperium-core
COPY --chmod=0755 entrypoint.sh prepare-volumes /usr/local/lib/imperium/

# IMPERIUM_SECRETS__STORE and IMPERIUM_GITHUB__TOKEN_SOURCE name a backend and a source; no secret is set.
# hadolint ignore=DL3064
ENV HOME=/home/imperium \
    IMPERIUM_HOME=/var/lib/imperium \
    IMPERIUM_DAEMON__SERVER=true \
    IMPERIUM_SECRETS__STORE=directory \
    IMPERIUM_GITHUB__TOKEN_SOURCE=secret \
    IMPERIUM_ISOLATION__TIER=os \
    IMPERIUM_ISOLATION__OS_BACKEND=landlock \
    IMPERIUM_DAEMON__SOCKET_DIR=/run/imperium \
    IMPERIUM_WORKSPACES__ROOT=/workspaces \
    IMPERIUM_NO_DAEMON_SPAWN=1

LABEL org.opencontainers.image.title="imperium-server" \
      org.opencontainers.image.description="The Imperium daemon as a long-lived server" \
      org.opencontainers.image.source="https://github.com/Densetsu152637/Imperium-App" \
      org.opencontainers.image.licenses="see /opt/imperium/LICENSE"

# The compose file mounts these; a plain `docker run` gets volumes of the same names' shape.
VOLUME ["/var/lib/imperium/config", "/var/lib/imperium/data", "/var/lib/imperium/cache", "/workspaces", "/models", "/home/imperium"]

USER 10001:10001
WORKDIR /workspaces
STOPSIGNAL SIGTERM
HEALTHCHECK --interval=30s --timeout=5s --start-period=60s --retries=3 \
    CMD ["imperium", "ping"]
ENTRYPOINT ["tini", "--", "/usr/local/lib/imperium/entrypoint.sh"]
CMD ["imperium-core"]
