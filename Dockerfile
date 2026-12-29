# syntax=docker/dockerfile:1

# With SCANNERS=yes, the image also has the programs that check code patterns and setup files.
ARG SCANNERS=no

# Official releases, by their checksums. Change the version and all its checksums together, also in
# .github/workflows/release.yml.
FROM scratch AS about-amd64
ADD --checksum=sha256:3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4 \
    https://github.com/EmbarkStudios/cargo-about/releases/download/0.9.3/cargo-about-0.9.3-x86_64-unknown-linux-musl.tar.gz /about.tar.gz

FROM scratch AS about-arm64
ADD --checksum=sha256:eb4d9ff6ebd2518152a8308729431a04b3836e71d2bd5ead7aea69f91a71162e \
    https://github.com/EmbarkStudios/cargo-about/releases/download/0.9.3/cargo-about-0.9.3-aarch64-unknown-linux-musl.tar.gz /about.tar.gz

# It runs on the machine that builds, whatever the image is for.
FROM about-$BUILDARCH AS about

FROM --platform=$BUILDPLATFORM rust:1-slim-trixie AS licenses
COPY --from=about /about.tar.gz /
RUN tar -xzf /about.tar.gz -C /usr/local/cargo/bin --strip-components=1 --no-same-owner \
        --wildcards '*/cargo-about' \
    && cargo about --version
WORKDIR /src
COPY . .
RUN cargo fetch --locked \
    && mkdir /licenses \
    && cargo about generate --fail --manifest-path crates/server/Cargo.toml \
        --config about.toml --output-file /licenses/libraries.txt about.hbs \
    && cp LICENSE /licenses/LICENSE \
    && cp /usr/local/cargo/registry/src/*/aws-lc-sys-*/LICENSE /licenses/aws-lc.txt \
    && cp crates/ui/assets/fonts/inter-LICENSE.txt /licenses/inter-font.txt \
    && cp crates/ui/assets/fonts/chakra-petch-LICENSE.txt /licenses/chakra-petch-font.txt \
    && cp crates/server/assets/file-icons/LICENSE.txt /licenses/material-icon-theme.txt \
    && cp crates/ui/src/components/_proa/LICENSE-APACHE /licenses/proa-ui.txt \
    && cp crates/ui/src/components/_proa/THIRD_PARTY_NOTICES.md /licenses/proa-ui-notices.md \
    && cp "$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html" \
        /licenses/rust-standard-library.html

FROM rust:1-slim-trixie AS build
WORKDIR /src
# Installs the version from this file.
COPY rust-toolchain.toml ./
RUN rustc --version
COPY . .
ARG TARGETARCH
# Cargo compares dates. A file that is older than the last build would count as built already.
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target,id=target-$TARGETARCH \
    find crates -type f -exec touch {} + \
    && cargo build --release --locked -p knightsaber-server \
    && cp target/release/knightsaber-server /knightsaber-server

# Official releases, by their checksums. Change the version and all its checksums together.
FROM scratch AS scanners-amd64
ADD --checksum=sha256:c5c4eaa125fb86348107e90faedee4fb8dfcd69b02eede3d035a7dd798e73a74 \
    https://github.com/opengrep/opengrep/releases/download/v2.2.0/opengrep_linux_x86 /opengrep
ADD --checksum=sha256:c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6 \
    https://github.com/aquasecurity/trivy/releases/download/v0.77.0/trivy_0.77.0_Linux-64bit.tar.gz /trivy.tar.gz

FROM scratch AS scanners-arm64
ADD --checksum=sha256:135a399a546e555f386dec49fd66ccd4a569245d0e304b0109974c98d97470ca \
    https://github.com/opengrep/opengrep/releases/download/v2.2.0/opengrep_linux_aarch64 /opengrep
ADD --checksum=sha256:fd74c0251b136a68532f1cdbe38c3a52c2da1b4f11b0b81f643babfbc36ca595 \
    https://github.com/aquasecurity/trivy/releases/download/v0.77.0/trivy_0.77.0_Linux-ARM64.tar.gz /trivy.tar.gz

FROM scanners-$TARGETARCH AS downloads

FROM --platform=$BUILDPLATFORM rust:1-slim-trixie AS scanners
ADD --checksum=sha256:20c17d8b8c48a600800dfd14f95d5cb9ff47066a9641ddeab48dc54aec96e331 \
    https://raw.githubusercontent.com/opengrep/opengrep/v2.2.0/LICENSE /licenses/opengrep.txt
COPY --from=downloads / /downloads
RUN mkdir /programs \
    && install -m 755 /downloads/opengrep /programs/opengrep \
    && tar -xzf /downloads/trivy.tar.gz -C /programs --no-same-owner trivy \
    && tar -xzOf /downloads/trivy.tar.gz LICENSE > /licenses/trivy.txt \
    && echo "Source code: https://github.com/opengrep/opengrep/tree/v2.2.0" \
        > /licenses/opengrep-source.txt \
    && chmod 644 /licenses/*

# Has no shell and no package manager, and runs as user 65532.
FROM gcr.io/distroless/cc-debian13:nonroot AS server-no
LABEL org.opencontainers.image.source="https://github.com/punk-raven/knightsaber" \
    org.opencontainers.image.description="Reviews pull requests on GitHub, on your own server" \
    org.opencontainers.image.licenses="MIT"
COPY --from=licenses /licenses /licenses
COPY --from=build /knightsaber-server /usr/local/bin/knightsaber-server
ENV LISTEN_ADDR=0.0.0.0:8080
USER 65532:65532
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=10s --start-period=60s --start-interval=1s --retries=3 \
    CMD ["/usr/local/bin/knightsaber-server", "--health"]
ENTRYPOINT ["/usr/local/bin/knightsaber-server"]

FROM server-no AS server-yes
COPY --from=scanners /licenses /licenses
COPY --from=scanners /programs /usr/local/bin

FROM server-$SCANNERS
