import { randomUUID } from "node:crypto";
import { type CimdOptions, cimd } from "@better-auth/cimd";
import { fetchClientMetadataResource } from "@better-auth/cimd/node";
import { mcp } from "@better-auth/mcp";
import { APIError, type BetterAuthOptions, betterAuth } from "better-auth";
import { jwt } from "better-auth/plugins";
import type { Pool } from "pg";
import { ALL_SCOPES, type ApprovedClient } from "./clients.ts";
import type { Config } from "./config.ts";

export const AUTH_PATH = "/api/auth";
export const ACCESS_TOKEN_SECONDS = 5 * 60;
export const CODE_SECONDS = 60;
export const SIGN_IN_WINDOW_SECONDS = 10 * 60;
/** Idle limit: it restarts each time the client refreshes. */
export const REFRESH_IDLE_SECONDS = 8 * 60 * 60;

export interface AuthDeps {
  config: Config;
  pool: Pool;
  clients: ApprovedClient[];
  /** Replaced in tests, which must not depend on other people's servers. */
  fetchMetadata?: CimdOptions["fetchClientMetadataResource"];
}

const refused = () =>
  new APIError("FORBIDDEN", {
    code: "ACCOUNT_NOT_ALLOWED",
    message: "This GitHub account is not allowed to sign in.",
  });

export function authOptions({ config, pool, clients, fetchMetadata }: AuthDeps) {
  const approved = new Set(clients.map((c) => c.id));

  /** The user must still be backed by the allowed GitHub account. */
  const requireOwner = async (userId: string | undefined) => {
    const { rowCount } = await pool.query(
      `SELECT 1 FROM "account" WHERE "userId" = $1 AND "providerId" = 'github' AND "accountId" = $2`,
      [userId ?? "", config.ownerGithubId],
    );
    if (rowCount !== 1) throw refused();
  };

  return {
    appName: "PerconBase",
    baseURL: config.publicUrl,
    basePath: AUTH_PATH,
    secret: config.secret,
    database: pool,
    trustedOrigins: [config.publicUrl],
    telemetry: { enabled: false },
    logger: { level: "error", disableColors: true },
    onAPIError: { errorURL: `${config.publicUrl}/error` },
    // The JWT plugin's session tokens share the access token key, so that route stays off.
    disabledPaths: ["/token"],
    emailAndPassword: { enabled: false },
    account: { accountLinking: { enabled: false }, encryptOAuthTokens: true },
    session: { expiresIn: REFRESH_IDLE_SECONDS, disableSessionRefresh: true },
    rateLimit: { enabled: true, window: 60, max: 60, storage: "memory" },
    advanced: {
      useSecureCookies: config.publicUrl.startsWith("https:"),
      defaultCookieAttributes: { httpOnly: true, sameSite: "lax" },
      ipAddress: { ipAddressHeaders: ["x-pcb-client-ip"] },
      database: {
        // One known person can exist, with a subject PerconBase can be configured for up front.
        generateId: ({ model }: { model: string }) =>
          model === "user" ? config.ownerSubject : randomUUID(),
      },
    },
    socialProviders: {
      github: {
        clientId: config.githubClientId,
        clientSecret: config.githubClientSecret,
        // No scopes: the public account id is all that is needed.
        disableDefaultScope: true,
        mapProfileToUser: (profile) => {
          if (String(profile.id) !== config.ownerGithubId) throw refused();
          // Better Auth requires an email. Store a placeholder instead of the real one.
          return { name: "Owner", email: "owner@perconbase.invalid", image: undefined };
        },
      },
    },
    databaseHooks: {
      account: {
        create: {
          before: async (account) => {
            if (account.providerId !== "github" || account.accountId !== config.ownerGithubId)
              throw refused();
          },
        },
      },
      session: { create: { before: async (session) => requireOwner(session.userId) } },
    },
    plugins: [
      jwt({
        disableSettingJwtHeader: true,
        jwks: { keyPairConfig: { alg: "EdDSA", crv: "Ed25519" } },
      }),
      mcp({
        loginPage: "/sign-in",
        consentPage: "/consent",
        resource: config.resource,
        scopes: [...ALL_SCOPES],
        grantTypes: ["authorization_code", "refresh_token"],
        accessTokenExpiresIn: ACCESS_TOKEN_SECONDS,
        codeExpiresIn: CODE_SECONDS,
        signedQueryExpiresIn: SIGN_IN_WINDOW_SECONDS,
        refreshTokenExpiresIn: REFRESH_IDLE_SECONDS,
        refreshTokenReuseInterval: 0,
        clientPrivileges: () => false,
        // Runs for every token, including refreshes.
        customAccessTokenClaims: async ({ user }) => {
          await requireOwner(user?.id);
          return {};
        },
      }),
      cimd({
        fetchClientMetadataResource: fetchMetadata ?? fetchClientMetadataResource,
        metadataProfile: "mcp-2026-07-28",
        isMetadataDocumentUrlAllowed: (url) => approved.has(url),
      }),
    ],
  } satisfies BetterAuthOptions;
}

export const createAuth = (deps: AuthDeps) => betterAuth(authOptions(deps));
export type Auth = ReturnType<typeof createAuth>;
