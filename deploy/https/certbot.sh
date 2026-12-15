#!/bin/sh
set -eu
cd /var/lib/fokus-acme
exec /usr/bin/docker run --rm --pull never \
    -v "$PWD/config:/etc/letsencrypt" \
    -v "$PWD/work:/var/lib/letsencrypt" \
    -v "$PWD/logs:/var/log/letsencrypt" \
    -v "$PWD/webroot:/webroot" \
    certbot/certbot:v5.11.0@sha256:dbab997d266f3a1f7a67f87cb47a86cffa0daf4c8efde1f7b340073b284b1e13 "$@"
