# Prototype: a relay that can't read the traffic

A cloud agent, such as Claude on the web, speaks ordinary HTTPS and can't run
our software, so something has to end that encryption. Here it is the person's
own computer. The relay only reads the name that an agent asks for, which TLS
sends unencrypted, and passes the encrypted bytes on.

```
cloud agent ──HTTPS──▶ relay ──the same bytes──▶ computer ──▶ anycomputer http
                       no keys                   has the key and certificate
```

- `src/relay.rs`: the public server. It has no key or certificate.
- `src/computer.rs`: the computer's side. It dials out to the relay, makes its
  own key, and ends the encryption.
- `src/certificate.rs`: gets the certificate. The authority's check arrives
  through the relay like any other visitor, so the relay has no part in it.
- `src/tunnel.rs`: how the two talk. A computer's name is the hash of its key.
- `src/hostile.rs`: a relay whose owner turned hostile, for the tests.

## What it shows

`demo.py` runs all of it on one machine, with a real MCP client and a real
`anycomputer` on a virtual desktop, and attacks it:

| Attack | Result |
| --- | --- |
| The relay searches what it passes on | Finds no token, text, request or picture |
| The relay changes a bit | The connection breaks, no request arrives |
| The relay poses as the computer with a made-up certificate | The agent refuses |
| The relay poses as the computer with a **real** certificate for the name | **The agent is fooled, and the relay reads everything** |

The last one is the limit of the idea. A certificate authority gives a
certificate to whoever answers for the name, and a relay can do that. What
prevents it is a CAA record, in the DNS, that allows only the computer's own
account at the authority. `computer` prints that account. `caa_test.go.txt`
asks Let's Encrypt's own code about this:

| DNS | Computer gets a certificate | Relay gets one |
| --- | --- | --- |
| No CAA record | yes | **yes** |
| CAA record with the computer's account, on the name or the domain above it | yes | no |
| The same record on the domain, but the name is an alias (CNAME) of one of the relay's names | no | **yes** |

So whoever controls the DNS decides, not whoever runs the relay. The name must
point to the relay's address (A or AAAA records) and never be an alias, because
the authority follows aliases and then asks the relay's DNS.

## What it leaves out

- Pairing. A computer proves it has a key, and agents send the token of
  `anycomputer http`. Real pairing is built in another project.
- Encryption between the computer and the relay. Someone on that network sees
  what the relay sees.
- Renewing certificates, limits against floods, sign-in with OAuth, and names
  on the person's own domain.
- Anything public. Claude on the web has not been tried. It needs a public
  server on port 443 and a certificate from a public authority.

## Running it

```sh
cargo build -p anycomputer-cli                    # in the repository's root
cargo build                                       # here
go install github.com/letsencrypt/pebble/v2/cmd/pebble{,-challtestsrv}@latest
pip install mcp cryptography                      # mcp 2.x; also needs xterm and Xvfb
xvfb-run -a -s "-screen 0 1280x800x24" python3 demo.py ~/go/bin/pebble ~/go/bin/pebble-challtestsrv
```

It clicks and types on the screen it runs on, so use a virtual one.

For the CAA check, in a clone of github.com/letsencrypt/boulder (tested with
the version of 18 December 2026):

```sh
cp caa_test.go.txt <boulder>/va/relay_caa_test.go
cd <boulder> && go test ./va -run TestRelayCertificate -v
```
