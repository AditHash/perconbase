import type { Pool, PoolClient } from "pg";
import { MEMORY_SCOPES } from "./clients.ts";
import type { Connection } from "./pages.ts";

/** Better Auth stores string lists as JSON text. */
const parseList = (v: unknown): string[] => {
  const list = typeof v === "string" ? JSON.parse(v) : v;
  return Array.isArray(list) ? list.filter((s) => typeof s === "string") : [];
};

export async function listConnections(pool: Pool): Promise<Connection[]> {
  const { rows } = await pool.query(
    `SELECT c."clientId" AS id, c."name", COALESCE(c."disabled", false) AS disabled, k."scopes"
     FROM "oauthClient" c LEFT JOIN "oauthConsent" k ON k."clientId" = c."clientId"
     ORDER BY c."createdAt"`,
  );
  return rows.map((r) => ({
    name: r.name ?? r.id,
    host: new URL(r.id).host,
    scopes: MEMORY_SCOPES.filter((s) => parseList(r.scopes).includes(s)),
    active: !r.disabled && r.scopes !== null,
  }));
}

async function transaction<T>(pool: Pool, f: (c: PoolClient) => Promise<T>): Promise<T> {
  const c = await pool.connect();
  try {
    await c.query("BEGIN");
    const out = await f(c);
    await c.query("COMMIT");
    return out;
  } catch (e) {
    await c.query("ROLLBACK").catch(() => {});
    throw e;
  } finally {
    c.release();
  }
}

/**
 * Cut a client off. PerconBase reads this state on every request, so tokens the client
 * already holds stop working too. Only `reconnect` undoes it.
 */
export const disconnect = (pool: Pool, clientId: string) =>
  transaction(pool, async (c) => {
    const { rowCount } = await c.query(
      `UPDATE "oauthClient" SET "disabled" = true WHERE "clientId" = $1`,
      [clientId],
    );
    if (rowCount !== 1) return false;
    await c.query(`DELETE FROM "oauthConsent" WHERE "clientId" = $1`, [clientId]);
    await c.query(`DELETE FROM "oauthRefreshToken" WHERE "clientId" = $1`, [clientId]);
    await c.query(`DELETE FROM "oauthAccessToken" WHERE "clientId" = $1`, [clientId]);
    return true;
  });

/** Let a client ask again. It gets nothing until the owner signs in and consents. */
export const reconnect = async (pool: Pool, clientId: string) =>
  (
    await pool.query(`UPDATE "oauthClient" SET "disabled" = false WHERE "clientId" = $1`, [
      clientId,
    ])
  ).rowCount === 1;
