# Navigate Core Major in dimostrazione sul computer (Mac, Windows, Linux) con Docker.
# Parte sempre in modalità dimostrazione (manca il codice di attivazione): barca simulata nel
# Golfo di Trieste, Setup completo da provare con le proprie schede immaginarie.
#
#   docker build -f deploy/docker/Dockerfile -t navigate-demo .
#   docker run -d --name navigate -p 8080:8080 -v navigate-dati:/var/lib/navigate navigate-demo
#   poi nel browser: http://localhost:8080

# --- 1. core ------------------------------------------------------------------------------------
FROM rust:1-bookworm AS core
WORKDIR /src
COPY core core
RUN cargo build --release --locked --manifest-path core/Cargo.toml

# --- 2. mappa del Golfo di Trieste (OpenStreetMap via Protomaps) --------------------------------
FROM python:3.12-slim-bookworm AS mappa
ARG ZONA=45.40,13.05,45.85,13.95
ARG MAPPA=1
WORKDIR /lavoro
COPY deploy/raspberry-pi/scarica-mappa.py .
# Se non si scarica (niente Internet durante la compilazione) l'immagine esce senza mappa:
# la carta mostra lo sfondo vuoto ma il resto funziona.
RUN mkdir -p /out && if [ "$MAPPA" = 1 ]; then \
      HOME=/lavoro python3 scarica-mappa.py --zona "$ZONA" --non-copiare \
      && cp /lavoro/navigate-mappe/*.pmtiles /out/golfo-trieste.pmtiles \
      || echo "ATTENZIONE: mappa non scaricata"; fi

# --- 3. immagine finale -------------------------------------------------------------------------
FROM debian:bookworm-slim
# Versione scritta nella pagina Setup → Sistema (la mette il workflow demo.yml col commit di main).
ARG COMMIT=demo
ARG COMMIT_DATE=
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY --from=core /src/core/target/release/navigate-core /opt/navigate-core/bin/navigate-core
COPY ui /opt/navigate-core/ui
COPY deploy/fabbrica/setup.json /opt/navigate-core/fabbrica/setup.json
COPY --from=mappa /out/ /opt/navigate-core/mappe/
COPY deploy/docker/core.toml /etc/navigate/core.toml
COPY deploy/docker/avvio.sh /opt/navigate-core/avvio.sh
RUN chmod 755 /opt/navigate-core/avvio.sh && mkdir -p /var/lib/navigate \
    && printf '{"commit":"%s","commitDate":"%s","installed":"","localChanges":false,"docker":true}\n' "$COMMIT" "$COMMIT_DATE" > /opt/navigate-core/ui/version.json
VOLUME /var/lib/navigate
EXPOSE 8080
ENTRYPOINT ["/opt/navigate-core/avvio.sh"]
