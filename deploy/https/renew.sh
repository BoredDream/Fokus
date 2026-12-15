#!/bin/sh
set -eu
cd /var/lib/fokus-acme
/srv/fokus/https/certbot.sh renew --cert-name fokus-ip --non-interactive --no-random-sleep-on-renew
cert=config/live/fokus-ip/fullchain.pem
openssl x509 -in "$cert" -checkend 3600 -noout >/dev/null
openssl x509 -in "$cert" -checkip 203.0.113.10 -noout | grep -q 'does match'
expected=$(openssl x509 -in "$cert" -noout -fingerprint -sha256)
served_cert() {
    timeout 8 openssl s_client -connect 127.0.0.1:8443 -noservername </dev/null 2>/dev/null |
        openssl x509 -noout -fingerprint -sha256
}
if [ "$expected" != "$(served_cert)" ]; then
    /usr/sbin/nginx -t
    systemctl reload nginx
    sleep 2
    test "$(served_cert)" = "$expected"
fi
openssl x509 -in "$cert" -noout -enddate
