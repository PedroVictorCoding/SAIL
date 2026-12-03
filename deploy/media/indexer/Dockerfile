# The 1337x indexer, built from a pinned commit of dhimanparas20/1337x-API.
# Playwright needs its browser and OS dependencies, hence the heavyweight base;
# its bundled Node needs libatomic1, which the slim image lacks.
FROM python:3.11.11-slim-bookworm

ARG INDEXER_COMMIT=b8c3dc0ff1e39d9989c19fcaf5f8bbf5016e94cb

RUN apt-get update \
    && apt-get install -y --no-install-recommends git ca-certificates libatomic1 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
RUN git clone https://github.com/dhimanparas20/1337x-API.git . \
    && git checkout --detach "$INDEXER_COMMIT" \
    && test "$(git rev-parse HEAD)" = "$INDEXER_COMMIT"

RUN pip install --no-cache-dir -r requirements.txt \
    && playwright install --with-deps

EXPOSE 8000
# One worker: this sits behind gluetun on the HDD host and serves one owner.
CMD ["gunicorn", "--bind", "0.0.0.0:8000", "--workers", "1", "--timeout", "120", "app:app"]
