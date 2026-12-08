# Runs `xtask perf` under `tc netem` (needs --cap-add NET_ADMIN). See docs/dev/xtask.md.
FROM ubuntu:26.04
RUN apt-get update \
 && apt-get install -y --no-install-recommends iproute2 xvfb \
 && rm -rf /var/lib/apt/lists/*
