#!/bin/sh
# Run once as root in the same directory as compose.yaml.
set -eu
cd "$(dirname "$0")"
test "$(id -u)" = 0
test ! -e secrets || { echo "Existing secrets left untouched." >&2; exit 1; }
umask 077
mkdir -m 0700 secrets
openssl rand -hex 32 > secrets/postgres_password
openssl rand -hex 32 > secrets/miniflux_db_password
openssl rand -hex 16 > secrets/admin_password
printf 'postgres://miniflux:%s@db:5432/miniflux?sslmode=disable\n' "$(cat secrets/miniflux_db_password)" > secrets/miniflux_database_url
# The parent directory is root-only. Non-root containers get individual read-only mounts.
chmod 0444 secrets/postgres_password secrets/miniflux_db_password secrets/miniflux_database_url secrets/admin_password
trap 'chmod 0600 secrets/admin_password' EXIT
docker compose -f compose.yaml -f - up --wait --wait-timeout 120 -d db miniflux <<'YAML'
services:
  miniflux:
    environment:
      CREATE_ADMIN: "1"
      ADMIN_USERNAME: admin
      ADMIN_PASSWORD_FILE: /run/secrets/admin_password
    volumes:
      - ./secrets/admin_password:/run/secrets/admin_password:ro
YAML
docker compose up -d --wait --wait-timeout 90 --no-deps --force-recreate miniflux
