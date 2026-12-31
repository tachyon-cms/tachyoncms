# The release image, built by .github/workflows/release.yml from the static
# binaries it has already tested.

# The base has no shell to mkdir with, so the uploads folder is made here.
FROM scratch AS dirs
WORKDIR /uploads

FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
ARG TARGETPLATFORM
COPY $TARGETPLATFORM/tachyon /usr/local/bin/tachyon
COPY THIRD-PARTY-NOTICES /usr/share/doc/tachyon/THIRD-PARTY-NOTICES
# Local storage's default root, ./uploads, owned by the server's user, so a new
# named volume mounted on it starts with that owner and uploads can write to it.
COPY --from=dirs --chown=65532:65532 /uploads /home/nonroot/uploads
# Listening beyond the container also needs TACHYON_PUBLIC_URL, and the
# database needs TACHYON_DATABASE_URL.
ENV TACHYON_LISTEN=0.0.0.0:3000
EXPOSE 3000
# Liveness, so an orchestrator that replaces unhealthy containers never kills a server
# mid-migration or restarts the fleet over a database blip. For readiness, run
# `tachyon health` from a readiness probe (see the docs).
HEALTHCHECK --interval=10s --timeout=5s --start-period=30s --retries=3 CMD ["/usr/local/bin/tachyon", "health", "--live"]
ENTRYPOINT ["/usr/local/bin/tachyon"]
CMD ["serve"]
