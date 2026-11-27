FROM rust:alpine as cargo-build

RUN apk add --no-cache -U libc-dev
RUN rustup target add x86_64-unknown-linux-musl

WORKDIR /build

COPY . .

RUN cargo build --release --target=x86_64-unknown-linux-musl

FROM alpine

RUN addgroup -S prosafe && adduser -S -G prosafe prosafe

WORKDIR /app

COPY --from=cargo-build /build/target/x86_64-unknown-linux-musl/release/prosafe_exporter /app/prosafe_exporter
RUN chown prosafe:prosafe /app/prosafe_exporter && chmod 755 /app/prosafe_exporter

USER prosafe

EXPOSE 9493/tcp
ENTRYPOINT ["/app/prosafe_exporter"]
