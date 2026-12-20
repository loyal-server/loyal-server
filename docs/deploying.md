# Deploying

An app is one program. To deploy it, copy it to a Linux server, give it a
folder for its data, and keep it running: with systemd, or in Docker. A
reverse proxy in front of it adds HTTPS.

**For now**, develop on a Mac and deploy to Linux on x64. Releases have no
runtime for Linux on arm64.

This guide deploys the app of the [quick start](quick-start.md). To follow it
with a new app instead:

<!-- not run: the test follows the quick start first -->
```sh
loyal-server new hello
cd hello
```

## Build for the server

Build on your own computer, for `linux-x64`. The first time, this downloads the
runtime for Linux. Programs for Linux need glibc 2.28 or newer, and a kernel with
Landlock turned on, from 5.13 on, for the sandbox of the app's code. Without
it, the program's `check` says so, as does the server when it starts, and the
app's workers do not start. It was tried on Ubuntu 24.04.

<!-- in tests: this system for linux-x64 -->

<!-- run -->
```sh
loyal-server build --target linux-x64
```

<!-- output -->
```text
./dist/hello-0.1.0-linux-x64  … MB
```

`--target` can be given more than once. Note the program's checksum, to know
later that the server runs the same file:

<!-- run -->
```sh
shasum -a 256 dist/hello-0.1.0-linux-x64
```

Copy it to the server:

<!-- instead: cp dist/hello-0.1.0-linux-x64 . -->
```sh
scp dist/hello-0.1.0-linux-x64 my-server:
```

The rest happens on the server. First, check the program, with a folder for
its data. `check` makes nothing, so the folder need not exist yet:

<!-- run -->
```sh
DATA_DIR="$HOME/hello-data" ./hello-0.1.0-linux-x64 check
```

<!-- output -->
```text
hello 0.1.0
  ok    sandbox: the app's code cannot open files, use the network or start programs
  ok    environment values
```

It starts a worker with the sandbox, which tries to open a file, use the
network and start a program, and is refused. It checks the environment values
and the data folder, and with them the email and sign-in providers that the
app needs. It changes nothing, and works
while another version of the app runs.

## With systemd

The program prints a service for itself, with its install steps as comments.
Put it where it stays, then read them:

<!-- run on a test server -->
```sh
sudo install -D -m 755 hello-0.1.0-linux-x64 /opt/hello/hello
/opt/hello/hello systemd
```

<!-- output -->
```text
# hello 0.1.0, as a systemd service. Made by `/opt/hello/hello systemd`. To install it:
…
ExecStart=/opt/hello/hello serve --host 127.0.0.1 --port 3000 --worker-memory 512
Environment=DATA_DIR=/var/lib/hello
```

The service runs as a user of its own, keeps the data in `/var/lib/hello`,
and limits each worker of the app's code to 512 MB. It also uses most of the
protection that systemd offers. Install it:

<!-- run on a test server -->
```sh
sudo useradd --system --home-dir /var/lib/hello --shell /usr/sbin/nologin hello
/opt/hello/hello systemd | sudo tee /etc/systemd/system/hello.service > /dev/null
sudo install -d -m 700 /etc/hello
sudo install -m 600 /dev/null /etc/hello/env
sudo systemctl daemon-reload
sudo systemctl enable --now hello
```

It starts now and after every reboot. Its log:

<!-- run on a test server -->
```sh
sleep 2
sudo journalctl -u hello --no-pager
```

<!-- output -->
```text
…hello 0.1.0  http://127.0.0.1:3000
…First admin  open the dashboard and enter the code … (valid 1 hour)
```

Options for `systemd`, such as `--port` and `--worker-memory`, go into the
service it prints. Environment values, such as `PUBLIC_URL`, go into
`/etc/hello/env`, one `NAME=value` on each line. [Operating](operating.md#settings)
lists them all.

<!-- run on a test server -->
```sh
echo PUBLIC_URL=https://hello.example | sudo tee -a /etc/hello/env
sudo systemctl restart hello
```

The app now answers only for that address, as a reverse proxy passes it on.
To try it:

<!-- run on a test server -->
```sh
sleep 2
curl -sS -X POST localhost:3000/api/greet -H 'Host: hello.example' -H 'content-type: application/json' -d '{"name": "Ada"}'
```

<!-- output -->
```text
{"text":"Hello, Ada!"}
```

To use the app's commands, such as `users` and `snapshot`, run them as the
service runs, with its user, its data folder and its environment values:

<!-- run on a test server -->
```sh
sudo systemd-run --quiet --pipe --wait --collect --uid=hello --gid=hello \
  -p EnvironmentFile=/etc/hello/env -E DATA_DIR=/var/lib/hello /opt/hello/hello logs --limit 1
```

<!-- output -->
```text
…  POST greet  200  … ms
    warn: the proxy does not say who its visitors are, so there are no rate limits for them. It must set the X-Forwarded-For header
```

Here `curl` played the proxy, without `X-Forwarded-For`, so the log warns that
the app cannot tell its visitors apart. A real proxy must send it, as
[below](#a-reverse-proxy).

To remove it all, with its data:

<!-- run on a test server -->
```sh
sudo systemctl disable --now hello
sudo rm -r /etc/systemd/system/hello.service /etc/hello /opt/hello /var/lib/hello
sudo userdel hello
sudo systemctl daemon-reload
```

## The dashboard

The dashboard listens on port 3001 of the server only, since whoever reaches it
can try to sign in as an admin. Reach it through SSH:

<!-- not run: needs a server -->
```sh
ssh -L 3001:localhost:3001 my-server
```

Then open <http://localhost:3001>, and enter the code from the log to become
the first admin, with a passkey. `hello admin invite` makes another code. To
offer the dashboard at an address of its own anyway, see `ADMIN_ADDRESS` and
`ADMIN_URL` in [Operating](operating.md#settings).

## A reverse proxy

The app speaks HTTP on `127.0.0.1:3000`. A reverse proxy in front of it adds
HTTPS, which browsers need for passkeys and agents need to connect. Set
`PUBLIC_URL` to the address that people use. The proxy must pass on the `Host`
header, and add the client's address to `X-Forwarded-For`, which rate limits
use. A proxy on the same computer is trusted. For another one, list it in
`TRUSTED_PROXIES`.

[Caddy](https://caddyserver.com) gets certificates by itself, and does all of
that. Its whole `Caddyfile`:

<!-- not run: needs a domain -->
```text
hello.example {
	reverse_proxy 127.0.0.1:3000
}
```

With nginx, and certificates from elsewhere:

<!-- not run: needs a domain and certificates -->
```nginx
server {
    listen 443 ssl;
    server_name hello.example;
    ssl_certificate     /etc/ssl/hello.example.pem;
    ssl_certificate_key /etc/ssl/hello.example.key;
    client_max_body_size 8m;

    location / {
        proxy_pass http://127.0.0.1:3000;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    }
}
```

Without `proxy_set_header X-Forwarded-For`, nginx passes on what the client
wrote there, which the server cannot tell apart.

## Docker

New projects have a `Dockerfile`. It makes an image with only the program, on
[distroless](https://github.com/GoogleContainerTools/distroless): no shell and
no package manager. Build the program for the system that runs Docker first:

On a Mac with Apple silicon, add `--platform linux/amd64` to `docker build`,
so that the image is for x64, as the program is.

<!-- run where Docker is -->
```sh
loyal-server build --target linux-x64
docker build -t hello .
docker run -d --name hello --restart unless-stopped \
  -p 127.0.0.1:3000:3000 -p 127.0.0.1:3001:3001 -v hello-data:/data \
  --memory 1g hello
```

The data stays in the volume `hello-data`. As without Docker, the dashboard
is only for this computer. Environment values go in with `-e`, such as
`-e PUBLIC_URL=https://hello.example`, or with `--env-file`. The app's
commands run in the container:

<!-- run where Docker is -->
```sh
sleep 2
docker exec hello /app/server logs --limit 5
docker logs hello
```

<!-- output -->
```text
…First admin  open the dashboard and enter the code … (valid 1 hour)
```

`--worker-memory` does not work in a container. Limit the container's memory
with `--memory` instead. The sandbox of the app's code works with Docker's
usual security settings, as tried with Docker 29. Older versions may refuse
system calls that it needs, and then the app's workers do not start. In the
container, `/app/server check` says so.

To remove it, with its data:

<!-- run where Docker is -->
```sh
docker rm -f hello
docker volume rm hello-data
docker image rm hello
```

## Staging and production

Each environment is a separate deployment, with its own data, users, admins
and settings. Nothing moves between them by itself.

1. Deploy the program to staging, with `ENVIRONMENT_NAME=staging`, which the
   dashboard shows on every screen.
2. When it works there, copy **the same file** to production, and compare its
   checksum with the one from the build. Do not build again.
3. Start it with the values of production.

Both can run on one server, as two services. Give the second its own name and
port, such as `hello systemd --name hello-staging --port 3100`, and its own
dashboard port in its env file, such as `ADMIN_ADDRESS=127.0.0.1:3101`.

[Operating](operating.md) says how to upgrade to a new version, and how to go
back.
