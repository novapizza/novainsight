#!/bin/sh
# A certificate authority and a server certificate for the local test servers.
# Runs in a container: the folder it writes to is mounted at /out.
set -e
cd /out
[ -f server.crt ] && openssl x509 -checkend 604800 -noout -in server.crt >/dev/null && exit 0
openssl req -x509 -newkey rsa:2048 -nodes -days 825 -subj "/CN=NovaInsight test CA" -keyout ca.key -out ca.crt \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign"
openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout server.key -out server.csr
printf 'subjectAltName=DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\nbasicConstraints=CA:FALSE\n' > ext
openssl x509 -req -in server.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 397 -extfile ext -out server.crt
rm -f ext server.csr ca.key
chmod 644 server.key
