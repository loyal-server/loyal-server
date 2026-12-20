# The app's program for Linux, in an image with nothing else in it: no shell and
# no package manager. Build the program first, for the system that runs Docker:
#
#   loyal-server build --target linux-x64      (or linux-arm64)
#   docker build -t my-app .
#   docker run -d --name my-app --restart unless-stopped \
#     -p 3000:3000 -p 127.0.0.1:3001:3001 -v my-app-data:/data \
#     -e PUBLIC_URL=https://my-app.example my-app
#
# The data stays in the volume my-app-data. The dashboard is only for this
# machine, as without Docker. Commands for the running app:
#
#   docker exec my-app /app/server users
#
# For an x64 server, on a Mac with Apple silicon, add --platform linux/amd64 to
# docker build.

# Picks the newest program for the image's system from dist/.
FROM --platform=$BUILDPLATFORM busybox:1.37 AS program
ARG TARGETARCH
COPY dist/ /dist/
RUN set -e; \
    case "$TARGETARCH" in amd64) system=linux-x64 ;; arm64) system=linux-arm64 ;; *) exit 1 ;; esac; \
    program=$(ls -t /dist/*-"$system" | head -n 1); \
    cp "$program" /server; \
    mkdir /data

FROM gcr.io/distroless/cc-debian13:nonroot
COPY --from=program /server /app/server
# Owned by the user that the app runs as, as is a new volume there.
COPY --from=program --chown=nonroot:nonroot /data /data
ENV DATA_DIR=/data ADMIN_ADDRESS=0.0.0.0:3001
VOLUME /data
EXPOSE 3000 3001
ENTRYPOINT ["/app/server"]
CMD ["serve", "--host", "0.0.0.0"]
