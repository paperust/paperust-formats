# Linux environment for the C++ oracle of papyrix-reader. Its CMake files use GNU ld options, so it
# does not link on macOS.
FROM debian:trixie-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential cmake make pkg-config libexpat1-dev python3 python3-pil ca-certificates git \
 && rm -rf /var/lib/apt/lists/*
WORKDIR /work/repo
