# 05: HTTP server

> **Design approved 2026-12-16.**

**Goal:** make the server ready for the open internet, behind a reverse proxy.

## Where we are

Phases 03 and 04 built the worker pool, loading at startup, replacing workers, the queue, static files with cache headers, body limits, limits per endpoint and graceful shutdown.

Tried with a finished app on 2026-12-16:

| Test | Result now |
|---|---|
| Form sent from another website to an endpoint without input | **Accepted.** Harmless today, but with sign-in (phase 07) another site could act for a user |
| Request for another host name | **Answered** |
| 200 connections that never finish their request | **All still open after 46 s.** Enough of them stop the server |
| Part of a file (range request) | The whole file is sent |
| Compressed files | None are sent |
| Security headers | Only `nosniff` |
| Speed of static files | 131,000 requests/s on a Mac, p99 0.6 ms |

## Main choices

1. **The server must know its public address.** The operator sets `PUBLIC_URL=https://my-app.example`, as in [flow 7](01-app-flows.md#7-deploy). Without it, the app answers only at `localhost`, which is enough to try it. Requests for any other host name are refused.
2. **No TLS in v1.** A reverse proxy such as Caddy handles HTTPS. Certificates, renewal and HTTP/2 are a lot of security-critical work that proxies already do well.
3. **No WebSockets or streamed answers from endpoints in v1.** This changes the earlier suggestion to allow streams. Output is checked as a whole before anything is sent (decision 36), and a stream would get around that. MCP works without streams, since a server may answer with plain JSON. The server itself can still stream, for example the live log in the dashboard.
4. **Browsers get strict rules by default.** Pages can load scripts and send data only to the app itself, and cannot be shown inside other sites. An app that needs more lists it in `app.config.ts`. Inline scripts in HTML do not run, and `check` points them out.
5. **Every endpoint has a rate limit for each client address**, 300 calls a minute unless it sets its own.
6. **A proxy on the same machine is trusted by default** to say who the client is. This loosens the earlier rule that every proxy must be configured. Without it, forgetting the setting would count all visitors as one client and block them together. Proxies on other machines must be listed in `TRUSTED_PROXIES`.

## Details

### Requests from other sites

- For every method except `GET`, a request with an `Origin` must come from `PUBLIC_URL`. Without `Origin`, `Sec-Fetch-Site` must not say that it comes from another site. Programs and agents send neither, and are not affected.
- `GET` endpoints must not change anything. The docs say so, and `check` cannot verify it.
- With `PUBLIC_URL` set, `localhost` is refused too. The proxy must pass on the `Host` header, which nginx does only if told to. The first refused request is logged with this advice.
- No CORS headers, so other sites cannot read answers. An option for it can come later.

### Headers

- `Content-Security-Policy`, `X-Frame-Options`, `Referrer-Policy`, `Permissions-Policy`, `Cross-Origin-Opener-Policy`, and `Strict-Transport-Security` if `PUBLIC_URL` is HTTPS.
- Inline styles stay allowed, because many frameworks need them. So does WebAssembly, which can do no more than the app's own scripts.
- An entry is one exact `https://` site, or `wss://` for `connect`. Other lists are `styles`, `fonts`, `media` and `features`, such as `camera`. Features are off unless listed.
- `check` and `build` name inline scripts and unlisted sites in HTML. They do not see what scripts load later.
- The same headers apply in `dev`, so nothing breaks only after a release.

```ts
browser: {
  scripts: ["https://js.payments.example"],
  connect: ["https://api.maps.example"],
  images: ["https://images.example"],
  frames: ["https://js.payments.example"],
},
```

### Connections

| Limit | Value |
|---|---|
| Time to send the request's headers | 10 s |
| Time to send the body | 10 s, as now |
| Idle connection | 150 s |
| Client that stops reading the answer | 30 s |
| Open connections | 10,000, or less if the system allows fewer open files |
| Headers of one request | 32 KB |
| Request bodies in memory together | 256 MB, then 503. The process itself reached about 550 MB in a flood of 1 MB bodies |

- The idle time was 60 s in the approved design. Caddy keeps connections to the server for 2 minutes, and loses a request if the server closes one just as Caddy uses it.
- The server raises its own limit for open files as far as the system lets it, and uses at most half of them for connections. When all are in use, new ones wait, and the log says so.
- A request can be refused before all of it has arrived. The server then reads and discards the rest for up to 10 s, because closing at once can lose the answer.

### Log

The server keeps up to 10,000 lines or 16 MB for a reader that is slow, then drops new lines and later logs how many. It never waits for the reader, and goes on if the log is closed.

### Rate limits

- `limits: { perMinute: 20 }` sets it for one endpoint. A client may make all 20 calls at once, and gets them back evenly over a minute.
- Past the limit, the answer is 429 with `Retry-After`, and no worker is used. The log says so at most once a minute for each endpoint, without the client's address.
- The limits also apply in `dev` and when trying a finished app at `localhost`, where this computer is one client. They do not apply in `test`.
- Counted in memory, so a restart starts again. The table has a fixed size of 8 MB, so clients with many addresses cannot fill the memory. An IPv6 client counts by its /64 network, since one client has that many addresses.
- Sign-in gets its own limits in phase 07, and agents get limits per grant in phase 10.

### Who the client is

- It is the address that connects to us. If that is a trusted proxy, it is the last address in `X-Forwarded-For` that is not a trusted proxy. Clients can send this header too, so what comes before that does not count.
- `TRUSTED_PROXIES` lists addresses or networks, such as `172.16.0.0/12` for a proxy in another Docker container. With a service such as Cloudflare in front of the proxy, its networks must be listed too.
- If the proxy does not send the header, there are no rate limits, and the log says so. The same goes for the log if an unlisted proxy in a private network seems to pass on requests: all its visitors count as one client until it is listed.
- Nginx passes on the header as the client wrote it, unless told otherwise. It needs `proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;`, and we cannot notice if it is missing. Caddy does the right thing by itself.

### Static files

- `build` compresses text, scripts, JSON, SVG, WASM and uncompressed fonts with Brotli and gzip, where that makes them smaller. Nothing is compressed while serving. The executable holds all three forms.
- `dev` does not compress, since nothing is gained on one computer.
- Answers of endpoints are not compressed, because their size could then reveal secrets in them.
- Range requests work, which Safari needs for video, and downloads can be resumed. Parts are always of the uncompressed file. A request for several parts at once gets the whole file, which the standard allows: otherwise a small request could ask for a huge answer.

### Public environment values

- The server puts values marked `public` into the page as data, not as a script. Front-end code reads them with `import { env } from "script-server/client"`, with types.
- Every HTML file of the front end gets them when the server starts, and its compressed copies are made again. The cache tag covers the values, so a restart with new ones reaches browsers.
- The types know only the public ones. Using another is a type error, and it is not in the page either.
- Front ends with their own build import `env` from `.script-server/call.js`. It is empty while their own development server sends the page, such as that of Vite. `script-server dev` fills it in.
- Apps cannot declare names that the server uses itself: `PUBLIC_URL`, `TRUSTED_PROXIES`, `DATA_DIR` and `ENVIRONMENT_NAME`.

### Health

- `/_app/health` says whether the process answers, and `/_app/ready` whether a worker can take calls. Neither shows anything else.
- Both answer at any host name, because Docker, load balancers and others ask at the server's own address. `ready` waits up to 2 s while workers are being replaced, and then says 503.

### Speed

`cargo run --release -p bench -- new-runtime [old-runtime]` measures one runtime, or compares two. Fixed targets do not work, since computers differ too much and change from minute to minute. So both builds run on the same one, taking turns, and the new one fails if it has less than 85% of the old speed, or if its slowest 1% take more than 1.5 times as long. Comparing a build with itself showed differences of up to 8%.

On 2026-12-16, with the load made on the same computer:

| Test | Mac, 14 cores | Linux arm64 VM on it, 6 cores |
|---|---|---|
| Static file, 64 clients | 167,000/s, 99% below 0.5 ms | 336,000/s, 0.4 ms |
| Call, 2 clients | 8,400/s, 0.3 ms | 4,400/s, 1.2 ms |
| Call, 64 clients, all cores busy | 12,500/s, 8 ms | 4,800/s, 16 ms |
| Call with `reuse`, 64 clients | 101,000/s, 1.4 ms | 81,000/s, 1.9 ms |

- With all cores busy, 1% of calls on a Mac used to take 124 ms. Every thread made its next fresh runtime at once, and macOS let some of them wait. Now as many are made at a time as there are processors, and calls go only to runtimes that are ready. This costs up to 10% of the highest speed on a Mac. On Linux, there was no such wait, and nothing changed.

## Moved to phase 09

The separate listener for admin pages. There is nothing to serve on it yet.

## Steps

Each ends with something that runs:

1. **Who may ask.** `PUBLIC_URL`, checks of host and origin, security headers, and `browser` in the config. *Built 2026-12-16. Tested on macOS, also in Chrome, and on Linux arm64. Not tried with a real Vue or Svelte project.*
2. **Connections.** Time limits and the most that can be open, with tests for slow clients. Also, the server must go on when nobody reads its log any more: printing to a closed log now stops the task that does it, which can be one that runs workers. *Built 2026-12-16. Tested on macOS and Linux arm64, with a finished app on macOS: 200 connections that never finish their request are closed after 10 s, while others get answers at once. Static files stay at 130,000 requests/s.*
3. **Rate limits** and trusted proxies. *Built 2026-12-16. Tested on macOS and Linux arm64, and with the example app behind Caddy 2.6 and nginx 1.24 with HTTPS.*
4. **Static files.** Compression and range requests. *Built 2026-12-16. Tested on macOS and Linux arm64, and with curl and the media player that Safari uses. Not tried in Safari itself.*
5. **Public environment values and health.** *Built 2026-12-16. Tested on macOS, also in Chrome, and on Linux arm64.*
6. **Benchmarks** that compare a change with the commit before, also in CI. *Built 2026-12-16. Tried on macOS and Linux arm64. The CI job has never run.*

## Done when

- Benchmarks for static files and a simple endpoint are recorded and run in CI to catch regressions. *The job exists, but has never run, as below.*
- A crashed worker restarts without manual action.
- Spike D's probes run in CI on Linux x64 and arm64, and all are blocked. The workflow exists, but has never run: the repository is not on GitHub, and nothing has been tested on Linux x64.
- Overload, slow clients, oversized bodies and requests from other sites are covered by tests.
- The example app works behind a real reverse proxy with HTTPS. *Tried by hand with step 3.*
- **Milestone 1:** the example app runs as a single executable.
