// The same endpoints on plain Node: one process per worker, no sandbox.
import cluster from "node:cluster";
import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { DatabaseSync } from "node:sqlite";

const [port, workers, file] = process.argv.slice(2);
if (cluster.isPrimary) {
  for (let i = 0; i < Number(workers); i++) cluster.fork();
} else {
  const source = readFileSync(new URL("app.js", import.meta.url), "utf8");
  const app = (await import("data:text/javascript," + encodeURIComponent(source))).default;
  const database = new DatabaseSync(file, { readOnly: true });
  const statements = new Map();
  const db = {
    all: async (sql, ...params) => {
      let statement = statements.get(sql);
      if (!statement) statements.set(sql, (statement = database.prepare(sql)));
      return statement.all(...params);
    },
  };
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  createServer((request, response) => {
    let text = "";
    request.on("data", (chunk) => (text += chunk));
    request.on("end", async () => {
      try {
        const input = { route: request.url.slice(1), body: text ? JSON.parse(text) : null };
        const body = JSON.stringify(await app.handler({ input, db, sleep }));
        response.writeHead(200, { "content-type": "application/json" }).end(body);
      } catch (error) {
        response.writeHead(500).end(String(error));
      }
    });
  }).listen(Number(port), "127.0.0.1");
}
