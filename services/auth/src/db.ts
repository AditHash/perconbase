import { Pool } from "pg";

export const createPool = (connectionString: string) =>
  new Pool({
    connectionString,
    max: 5,
    // Long enough for a sleeping Neon database to wake.
    connectionTimeoutMillis: 8_000,
    idleTimeoutMillis: 30_000,
    statement_timeout: 8_000,
  }).on("error", (e) => console.error(`database connection lost: ${e.name}`));
