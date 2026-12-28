---
title: API
description: Do from your programs everything that the web does.
---

Everything that the web does goes through an API that you can use too. In your panel, **API** in the menu shows every method with what it receives and answers. The same in OpenAPI, for other tools, is in `/api/v1/openapi.json`.

Make a token in your profile. It can do the same as you, or less if you choose so. Then send each request with `POST` and JSON:

```bash
PANEL=http://localhost:8080
TOKEN=cb_...

# See the servers
curl "$PANEL/cubel.v1.ServerService/ListServers" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" -d '{}'

# Start one
curl "$PANEL/cubel.v1.ServerService/StartServer" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" -d '{"id":"..."}'
```

From another machine, the address starts with `https://` and the program has to trust the certificate of the panel: `curl --cacert cubel-ca.crt`, with the file from `/ca.crt`. See [HTTPS](/configuration/#with-https).

## Metrics

`/metrics` has the players, TPS, memory and processor of each server for [Prometheus](https://prometheus.io/), with the same token. Only the servers that its owner can see are there. From another machine, it needs `scheme: https` and the file in `tls_config: ca_file`.

## Public status

`/status/ID` is a page that anybody can see with the state of a server, and `/api/v1/status/ID` the same in JSON. They are off until you turn them on in the settings of the server.
