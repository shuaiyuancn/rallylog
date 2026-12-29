# Deploying rallylog on hs

rallylog runs as a single Docker Compose service on hs (Ubuntu 24.04, Docker 29, AMD integrated graphics). The container listens on port 8080 and uses VAAPI through `/dev/dri` for video decode and encode.

## First-time setup

Clone the repository on hs and create `.env` from the example file:

```bash
cp .env.example .env
```

Set `GEMINI_API_KEY` in `.env`.

Check the numeric GID of the host's `render` group:

```bash
getent group render
```

The container joins that group by number, because the image has no `render` group of its own. Set `RENDER_GID` in `.env` to the number shown. On hs it is 993, which is also the default.

Build the image and start the service:

```bash
docker compose up -d --build
```

Check that the container is healthy:

```bash
docker compose ps
```

The web UI is available at `http://hs:8080`.

## Checking VAAPI inside the container

Run `vainfo` inside the running container to confirm the AMD GPU is reachable and VAAPI profiles are listed:

```bash
docker compose exec rallylog vainfo
```

If `vainfo` reports a permission error on `/dev/dri/renderD128`, check that `RENDER_GID` matches the host `render` group GID from `getent group render` and recreate the container with `docker compose up -d`.

## Where data lives

rallylog stores its SQLite database, uploaded videos, proxies, and generated reports in `/data` inside the container (`RALLYLOG_DATA_DIR=/data`). Compose mounts the named volume `rallylog-data` at `/data`, so data survives container rebuilds and restarts.

To see the volume path on the host:

```bash
docker volume inspect rallylog_rallylog-data
```

## Updating

Pull the latest commits and rebuild:

```bash
git pull
docker compose up -d --build
```

Compose replaces the container and keeps the `rallylog-data` volume intact.
