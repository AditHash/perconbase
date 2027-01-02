/** Operator commands: list, disconnect <client id>, reconnect <client id>. */
import { checkDatabaseUrl } from "./config.ts";
import { createPool } from "./db.ts";
import { disconnect, listConnections, reconnect } from "./status.ts";

const [command, clientId] = process.argv.slice(2);
const pool = createPool(checkDatabaseUrl(process.env.DATABASE_URL ?? ""));
try {
  if (command === "list") {
    const { rows } = await pool.query(
      `SELECT "clientId" AS id FROM "oauthClient" ORDER BY "createdAt"`,
    );
    const connections = await listConnections(pool);
    for (const [i, c] of connections.entries())
      console.log(
        `${c.active ? "connected   " : "disconnected"} ${rows[i]?.id} [${c.scopes.join(", ")}]`,
      );
  } else if ((command === "disconnect" || command === "reconnect") && clientId) {
    const done = await (command === "disconnect" ? disconnect : reconnect)(pool, clientId);
    if (!done) throw new Error(`no client ${clientId} has ever connected`);
    console.log(`${command}ed ${clientId}`);
  } else {
    throw new Error("usage: admin.ts list | disconnect <client id> | reconnect <client id>");
  }
} catch (e) {
  console.error(e instanceof Error ? e.message : "failed");
  process.exitCode = 1;
} finally {
  await pool.end();
}
