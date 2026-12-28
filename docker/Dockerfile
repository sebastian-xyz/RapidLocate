# The rapidlocate command line for a NAS: watches /photos and tags new photos.
# CI builds the binary as a static musl executable and copies it next to this file:
#   cargo build --release --locked -p rapidlocate-cli --target x86_64-unknown-linux-musl
#   cp target/x86_64-unknown-linux-musl/release/rapidlocate docker/
#   docker build -t rapidlocate-cli docker/
# Alpine for ExifTool (other raw formats with --embed-raw) and the CA certificates the online
# services need.
# Digest-pinned for reproducibility; Dependabot keeps it current (14-day cooldown) and
# CI/publish scans the built image with Trivy before pushing to GHCR.
FROM alpine:3.22@sha256:49340b346798875b5592e5d420241f2f9cfba5f47e62ebb1446a1b34734e898f

RUN apk add --no-cache ca-certificates exiftool \
    && addgroup -S -g 1000 rapidlocate \
    && adduser -S -D -H -u 1000 -G rapidlocate rapidlocate

COPY --chmod=0755 rapidlocate /usr/local/bin/rapidlocate

# Never as root; on a NAS pass the owner of the photos instead (`user:` in compose.yml).
USER 1000:1000
ENV RAPIDLOCATE_CONFIG=/config/rapidlocate.toml
VOLUME ["/photos", "/config"]
ENTRYPOINT ["/usr/local/bin/rapidlocate"]
CMD ["watch"]

LABEL org.opencontainers.image.title="RapidLocate CLI" \
      org.opencontainers.image.description="Geotag photos from GPS tracks, watching a folder" \
      org.opencontainers.image.source="https://github.com/sebastian-xyz/RapidLocate" \
      org.opencontainers.image.licenses="AGPL-3.0-only"
