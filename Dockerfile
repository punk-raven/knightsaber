# syntax=docker/dockerfile:1

FROM --platform=$BUILDPLATFORM rust:1-slim-trixie AS licenses
RUN cargo install --locked --features cli cargo-about@0.9.3
WORKDIR /src
COPY . .
RUN cargo fetch --locked \
    && cargo about --version \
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

# Has no shell and no package manager, and runs as user 65532.
FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=licenses /licenses /licenses
COPY --from=build /knightsaber-server /usr/local/bin/knightsaber-server
ENV LISTEN_ADDR=0.0.0.0:8080
USER 65532:65532
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=10s --start-period=60s --start-interval=1s --retries=3 \
    CMD ["/usr/local/bin/knightsaber-server", "--health"]
ENTRYPOINT ["/usr/local/bin/knightsaber-server"]
