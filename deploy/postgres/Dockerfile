# syntax=docker/dockerfile:1

# The usual Postgres with pgvector, which finds memories by their meaning. The image that pgvector
# itself offers has another system below it, which sorts text and numbers its users differently. An
# existing database would break there without a word, so this one stays on Alpine.
FROM postgres:18-alpine AS build
RUN apk add --no-cache build-base
# Change the version and the checksum together.
ADD --checksum=sha256:cac0b10c360f05b2d521200105ba3697e773d4cd3731f5a915a7e37ebe0bea85 \
    https://github.com/pgvector/pgvector/archive/refs/tags/v0.8.7.tar.gz /pgvector.tar.gz
# Without the options for the machine that builds it, it runs on every processor of its kind.
RUN mkdir /pgvector \
    && tar -xzf /pgvector.tar.gz -C /pgvector --strip-components=1 \
    && make -C /pgvector -j4 OPTFLAGS="" with_llvm=no \
    && make -C /pgvector install with_llvm=no DESTDIR=/out \
    && install -Dm 644 /pgvector/LICENSE /out/usr/local/share/licenses/pgvector/LICENSE

FROM postgres:18-alpine
LABEL org.opencontainers.image.source="https://github.com/punk-raven/knightsaber" \
    org.opencontainers.image.description="Postgres with pgvector, for knightsaber" \
    org.opencontainers.image.licenses="PostgreSQL"
COPY --from=build /out /
