# syntax=docker/dockerfile:1

# Build against musl so the binary is fully static and the final image needs no
# libc at all. The one runtime dependency that is not in the binary is a CJK
# font, without which the generated cover would rasterise as empty boxes.
FROM rust:alpine AS builder

RUN apk add --no-cache musl-dev

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY assets ./assets

RUN cargo build --release --locked \
    && strip target/release/epubforge

FROM alpine:3.21

# font-noto-cjk is what makes `--cover auto` produce a real PNG rather than
# falling back to an embedded SVG.
RUN apk add --no-cache font-noto-cjk ca-certificates

COPY --from=builder /src/target/release/epubforge /usr/local/bin/epubforge

# Mount your books here:  docker run --rm -v "$PWD:/work" ghcr.io/shinycheng/epubforge book.txt
WORKDIR /work

LABEL org.opencontainers.image.title="epubforge" \
      org.opencontainers.image.description="Turn messy TXT novels into proper EPUB 3" \
      org.opencontainers.image.source="https://github.com/shinycheng/epubforge" \
      org.opencontainers.image.licenses="MIT"

ENTRYPOINT ["epubforge"]
CMD ["--help"]
