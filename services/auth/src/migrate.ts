/** Run with a database administrator's URL in DATABASE_URL, never the runtime role's. */
import { APPROVED_CLIENTS } from "./clients.ts";
import { parseConfig } from "./config.ts";
import { createPool } from "./db.ts";
import { migrate } from "./schema.ts";

const config = parseConfig(process.env);
const pool = createPool(config.databaseUrl);
try {
  await migrate(
    { config, pool, clients: APPROVED_CLIENTS },
    { auth: process.env.AUTH_DB_ROLE, status: process.env.STATUS_DB_ROLE },
  );
  console.log("database is up to date");
} finally {
  await pool.end();
}
