# TEST-ONLY TLS fixtures

These certificates and the key exist only for tests and `--selftest`
(`gabriel-net-angel`'s simulated network). Nothing outside tests trusts them:
real connections use the public roots (`webpki-roots`).

- `ca.der`: "Sovereign OS ca (TEST ONLY)", ECDSA P-256, CA, valid 2025-01-01..2125-01-01
- `server.der`: `test.sovereign.internal`, signed by `ca.der`, same validity
- `server.key.der`: the server's PKCS#8 key (ECDSA P-256)
- `other-ca.der`: an unrelated CA, for the "untrusted issuer" test

Regenerate (OpenSSL 3.4+), from this directory:

```sh
for ca in ca other-ca; do
  openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out $ca.key.pem
  openssl req -new -key $ca.key.pem -subj "/CN=Sovereign OS $ca (TEST ONLY)" -out $ca.csr
  openssl x509 -req -in $ca.csr -signkey $ca.key.pem -extfile ca.ext \
    -not_before 20250101000000Z -not_after 21250101000000Z -set_serial 1 -outform DER -out $ca.der
done
openssl genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -out server.key.pem
openssl pkcs8 -topk8 -nocrypt -in server.key.pem -outform DER -out server.key.der
openssl req -new -key server.key.pem -subj "/CN=test.sovereign.internal" -out server.csr
openssl x509 -req -in server.csr -CA ca.der -CAform DER -CAkey ca.key.pem -extfile server.ext \
  -not_before 20250101000000Z -not_after 21250101000000Z -set_serial 2 -outform DER -out server.der
rm -f *.csr *.pem
```
