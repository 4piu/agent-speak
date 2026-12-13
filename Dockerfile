# Agent Speak as a server you use through its web page. See docs/docker.md.
#
# The image is built from the Linux release archive, so it runs the same
# binary as the archive. The build context is the unpacked archive:
#
#   tar -xzf agent-speak-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz
#   docker build -f Dockerfile -t agent-speak \
#     agent-speak-vX.Y.Z-x86_64-unknown-linux-gnu

FROM debian:trixie-slim

ARG VERSION=dev
LABEL org.opencontainers.image.title="Agent Speak" \
      org.opencontainers.image.description="Lets AI agents speak through your phones and browsers" \
      org.opencontainers.image.source="https://github.com/4piu/agent-speak" \
      org.opencontainers.image.licenses="Apache-2.0" \
      org.opencontainers.image.version="${VERSION}"

# ALSA's library is linked even though a container usually has no sound
# card; certificates are for downloading speech engines and models.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates libasound2t64 \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 --home-dir /data --no-create-home \
      --shell /usr/sbin/nologin agent-speak \
 && install -d -m 0700 -o agent-speak -g agent-speak /data

COPY agent-speak /usr/local/bin/agent-speak
COPY LICENSE THIRD_PARTY_LICENSES.html THIRD_PARTY_NOTICES.md /usr/share/doc/agent-speak/

# Everything Agent Speak keeps (accounts, settings, sounds, speech engines and
# their models) lives under /data.
ENV HOME=/data \
    AGENT_SPEAK_DATA_DIR=/data/server
VOLUME /data
USER agent-speak
WORKDIR /data

# Web page and agents (TCP), browser audio (UDP), and the fallback for
# browsers whose network blocks UDP (TCP).
EXPOSE 8787/tcp 8787/udp 8788/tcp
ENTRYPOINT ["agent-speak"]
CMD ["serve", "--http", "0.0.0.0:8787", "--web"]
