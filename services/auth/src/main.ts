import { createApp } from "./app.ts";
import { APPROVED_CLIENTS } from "./clients.ts";
import { parseConfig } from "./config.ts";
import { createPool } from "./db.ts";
import { serve } from "./server.ts";

const config = parseConfig(process.env);
const pool = createPool(config.databaseUrl);
const { handle } = createApp({ config, pool, clients: APPROVED_CLIENTS });
const port = Number(process.env.PORT ?? 8788);
// Loopback unless a container platform says otherwise.
const host = process.env.AUTH_BIND ?? "127.0.0.1";
const server = serve(handle, {
  publicUrl: config.publicUrl,
  trustProxy: process.env.TRUST_PROXY === "true",
});
server.listen(port, host, () =>
  console.log(`sign-in service for ${config.publicUrl} on ${host}:${port}`),
);
for (const signal of ["SIGTERM", "SIGINT"] as const)
  process.once(signal, () => server.close(() => pool.end().then(() => process.exit(0))));
