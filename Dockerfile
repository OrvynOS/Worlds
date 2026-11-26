# Orvyn Worlds. Build:
#   docker build -t orvyn-worlds .
# The dream world needs no GPU. For GPU world models, build FROM a CUDA image instead of debian,
# mount the models (-v /srv/models:/models:ro) and run with --gpus all.
#   docker run -e WORLDS_KEY=... -e ORVYN_API_URL=https://api.orvyn.cash -p 8091:8091 orvyn-worlds

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --bins

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates python3 && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/orvyn-worlds /usr/local/bin/orvyn-worlds
COPY --from=build /src/target/release/worlds-mock-model /usr/local/bin/worlds-mock-model
COPY models/orvyn_world.py /opt/orvyn/orvyn_world.py
ENV DATA_DIR=/data PORT=8091 PYTHONPATH=/opt/orvyn
RUN useradd --create-home worlds && mkdir -p /data && chown worlds /data
USER worlds
EXPOSE 8091
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/bin/sh", "-c", "exec 3<>/dev/tcp/127.0.0.1/${PORT:-8091} && printf 'GET /health HTTP/1.0\\r\\n\\r\\n' >&3 && grep -q '\"ok\":true' <&3"]
CMD ["orvyn-worlds"]
