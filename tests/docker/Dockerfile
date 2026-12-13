# Test environment with the Rust tool chain and the disk tools the tests need (sfdisk,
# parted, mkfs.fat, mtools). Build and run with tests/docker/run-tests.sh.
FROM rust:1-slim-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
        mtools fdisk dosfstools parted ca-certificates \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
