import { getMigrations } from "better-auth/db/migration";
import type { Pool } from "pg";
import { type AuthDeps, authOptions } from "./auth.ts";

/**
 * The only thing PerconBase's database role can read: which client may act for which user,
 * and with which scopes. A disconnected client has no consent row, so it has no row here.
 */
const STATUS_VIEW = `
CREATE SCHEMA IF NOT EXISTS perconbase_status;
CREATE OR REPLACE VIEW perconbase_status.active_clients WITH (security_barrier) AS
  SELECT c."clientId"::text AS client_id, k."userId"::text AS subject, k."scopes"::text AS scopes
  FROM "oauthClient" c JOIN "oauthConsent" k ON k."clientId" = c."clientId"
  WHERE COALESCE(c."disabled", false) = false AND k."referenceId" IS NULL;
`;

const ROLE = /^[a-z_][a-z0-9_]{0,62}$/;

/** Create or update tables, then grant the two runtime roles only what they use. */
export async function migrate(
  deps: AuthDeps,
  roles: { auth?: string | undefined; status?: string | undefined } = {},
) {
  await (await getMigrations(authOptions(deps))).runMigrations();
  await deps.pool.query(STATUS_VIEW);
  await grant(deps.pool, roles);
}

async function grant(
  pool: Pool,
  roles: { auth?: string | undefined; status?: string | undefined },
) {
  for (const r of [roles.auth, roles.status])
    if (r !== undefined && !ROLE.test(r)) throw new Error(`invalid role name: ${r}`);
  if (roles.auth)
    await pool.query(
      `GRANT USAGE ON SCHEMA public TO ${roles.auth};
       GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO ${roles.auth}`,
    );
  if (roles.status)
    await pool.query(
      `GRANT USAGE ON SCHEMA perconbase_status TO ${roles.status};
       GRANT SELECT ON perconbase_status.active_clients TO ${roles.status}`,
    );
}
