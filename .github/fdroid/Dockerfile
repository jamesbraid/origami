# fdroidserver for the release's fdroid job. The base image and every package are pinned
# (trixie as of 2026-12-01), so a Debian point release cannot break a build after a tag.
FROM docker.io/library/debian:trixie@sha256:3cda3ca472ce45507a5109c6a3907093e24d9ae67d55954c9a07a45665dafba2
RUN rm -f /etc/apt/sources.list.d/debian.sources \
 && echo 'deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/20261201T000000Z/ trixie main' > /etc/apt/sources.list \
 && apt-get -o Acquire::Retries=5 update \
 && apt-get -o Acquire::Retries=5 install -y --no-install-recommends fdroidserver=2.4.2-1 \
 && rm -rf /var/lib/apt/lists/*
