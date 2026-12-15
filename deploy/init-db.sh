#!/bin/sh
# PostgreSQL runs this once when the data volume is empty.
set -eu
export MINIFLUX_DB_PASSWORD="$(cat /run/secrets/miniflux_db_password)"
test -n "$MINIFLUX_DB_PASSWORD"
psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname "$POSTGRES_DB" <<'SQL'
\getenv dbpass MINIFLUX_DB_PASSWORD
CREATE ROLE miniflux LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE PASSWORD :'dbpass';
ALTER DATABASE miniflux OWNER TO miniflux;
SQL
unset MINIFLUX_DB_PASSWORD
