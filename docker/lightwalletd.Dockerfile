FROM golang:1.26-bookworm AS build
ARG LIGHTWALLETD_COMMIT=b29ac5601d822012cbabff05ad0bb7e337187a6d
RUN git clone https://github.com/zcash/lightwalletd.git /src && cd /src && git checkout "$LIGHTWALLETD_COMMIT"
WORKDIR /src
RUN CGO_ENABLED=0 go build -trimpath -ldflags='-s -w' -o /lightwalletd ./

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /lightwalletd /usr/local/bin/lightwalletd
ENTRYPOINT ["/usr/local/bin/lightwalletd"]

