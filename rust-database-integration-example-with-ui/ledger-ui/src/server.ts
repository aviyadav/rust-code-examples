import { fileURLToPath } from "node:url";
import { sql } from "./db";
import index from "../index.html";

const MIGRATIONS_DIR = fileURLToPath(new URL("../migrations/", import.meta.url));

class ApiErr extends Error {
  constructor(
    public status: number,
    message: string,
  ) {
    super(message);
  }
}

const json = (data: unknown, status = 200) => Response.json(data, { status });

const num = (v: unknown) => (typeof v === "string" ? Number(v) : (v as number));

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const checkUuid = (id: unknown, name = "id") => {
  if (typeof id !== "string" || !UUID_RE.test(id)) throw new ApiErr(400, `${name} must be a UUID`);
  return id;
};

const mapAccount = (a: Record<string, unknown>) => ({
  id: a.id,
  owner_email: a.owner_email,
  balance_cents: num(a.balance_cents),
  frozen_at: a.frozen_at,
  created_at: a.created_at,
});

const mapEntry = (e: Record<string, unknown>) => ({
  id: e.id,
  account_id: e.account_id,
  amount_cents: num(e.amount_cents),
  reference_code: e.reference_code,
  created_at: e.created_at,
});

const mapTransfer = (t: Record<string, unknown>) => ({
  id: t.id,
  from_account_id: t.from_account_id,
  to_account_id: t.to_account_id,
  from_email: t.from_email,
  to_email: t.to_email,
  amount_cents: num(t.amount_cents),
  idempotency_key: t.idempotency_key,
  created_at: t.created_at,
});

// ---------- migrations ----------

async function ensureMigrationTable() {
  await sql`
    CREATE TABLE IF NOT EXISTS schema_migrations (
      version TEXT PRIMARY KEY,
      applied_at TIMESTAMPTZ NOT NULL DEFAULT now()
    )
  `;
}

async function migrationStatus() {
  await ensureMigrationTable();
  const files = await listMigrationFiles();
  const applied = await sql`SELECT version, applied_at FROM schema_migrations`;
  const appliedMap = new Map(applied.map((r: any) => [r.version, r.applied_at]));
  return files.map((version) => ({
    version,
    applied: appliedMap.has(version),
    applied_at: appliedMap.get(version) ?? null,
  }));
}

async function listMigrationFiles() {
  const glob = new Bun.Glob("*.sql");
  const names: string[] = [];
  for await (const f of glob.scan(MIGRATIONS_DIR)) names.push(f);
  return names.sort();
}

async function runMigrations() {
  await ensureMigrationTable();
  const appliedRows = await sql`SELECT version FROM schema_migrations`;
  const applied = new Set(appliedRows.map((r: any) => r.version));
  const files = await listMigrationFiles();
  const ran: string[] = [];
  for (const version of files) {
    if (applied.has(version)) continue;
    const body = await Bun.file(`${MIGRATIONS_DIR}/${version}`).text();
    await sql.begin(async (tx) => {
      // Migration SQL is trusted local files; both IF NOT EXISTS and simple() are idempotent.
      await tx.unsafe(body).simple();
      await tx`INSERT INTO schema_migrations (version) VALUES (${version})`;
    });
    ran.push(version);
  }
  return ran;
}

// ---------- seed (mirrors rust-corner/ledger-api/src/seed.rs) ----------

const ALICE_ID = "11111111-1111-1111-1111-111111111111";
const BOB_ID = "22222222-2222-2222-2222-222222222222";
const CAROL_ID = "33333333-3333-3333-3333-333333333333";

async function seed() {
  const accounts = [
    [ALICE_ID, "alice@example.com", 100_000, null],
    [BOB_ID, "bob@example.com", 25_000, null],
    [CAROL_ID, "carol@example.com", 50_000, new Date()],
  ] as const;
  for (const [id, email, balance, frozenAt] of accounts) {
    await sql`
      INSERT INTO accounts (id, owner_email, balance_cents, frozen_at)
      VALUES (${id}, ${email}, ${balance}, ${frozenAt})
      ON CONFLICT (id) DO NOTHING
    `;
  }
  const entries: [string, number, string, number][] = [
    [ALICE_ID, 100_000, "OPENING-DEPOSIT", 30],
    [ALICE_ID, 25_000, "PAYROLL-2026-11", 14],
    [ALICE_ID, 12_500, "INV-2026-0001", 10],
    [ALICE_ID, 7_500, "INV-2026-0002", 5],
    [ALICE_ID, 3_200, "COFFEE-SUPPLY", 2],
    [BOB_ID, 25_000, "OPENING-DEPOSIT", 30],
    [BOB_ID, 9_900, "INV-2026-0003", 8],
    [BOB_ID, 1_500, "REFUND-0042", 3],
    [CAROL_ID, 50_000, "OPENING-DEPOSIT", 30],
    [CAROL_ID, 2_750, "INV-2026-0004", 6],
  ];
  for (let i = 0; i < entries.length; i++) {
    const [accountId, amount, ref, daysAgo] = entries[i]!;
    const id = `aaaaaaaa-0000-0000-0000-${String(i + 1).padStart(12, "0")}`;
    const createdAt = new Date(Date.now() - daysAgo * 86_400_000);
    await sql`
      INSERT INTO ledger_entries (id, account_id, amount_cents, reference_code, created_at)
      VALUES (${id}, ${accountId}, ${amount}, ${ref}, ${createdAt})
      ON CONFLICT (id) DO NOTHING
    `;
  }
}

// ---------- accounts ----------

async function createAccount(body: any) {
  const email = typeof body.owner_email === "string" ? body.owner_email.trim() : "";
  if (!email || !email.includes("@")) throw new ApiErr(400, "owner_email must be a valid email");
  const balance = body.balance_cents ?? 0;
  if (!Number.isInteger(balance) || balance < 0)
    throw new ApiErr(400, "balance_cents must be a non-negative integer");
  const frozen = Boolean(body.frozen);

  try {
    return await sql.begin(async (tx) => {
      const [account] = await tx`
        INSERT INTO accounts (owner_email, balance_cents, frozen_at)
        VALUES (${email}, ${balance}, ${frozen ? new Date() : null})
        RETURNING id, owner_email, balance_cents, frozen_at, created_at
      `;
      if (balance > 0) {
        await tx`
          INSERT INTO ledger_entries (account_id, amount_cents, reference_code)
          VALUES (${account!.id}, ${balance}, ${"OPENING-DEPOSIT"})
        `;
      }
      return mapAccount(account!);
    });
  } catch (e: any) {
    if (e?.errno === "23505") throw new ApiErr(409, "owner_email is already registered");
    throw e;
  }
}

async function addEntry(accountId: string, body: any) {
  checkUuid(accountId, "account id");
  const amount = body.amount_cents;
  if (!Number.isInteger(amount)) throw new ApiErr(400, "amount_cents must be an integer");
  const ref = typeof body.reference_code === "string" ? body.reference_code.trim() : "";
  if (!ref) throw new ApiErr(400, "reference_code must not be empty");

  const [account] = await sql`SELECT id FROM accounts WHERE id = ${accountId}`;
  if (!account) throw new ApiErr(404, "account not found");

  const [entry] = await sql`
    INSERT INTO ledger_entries (account_id, amount_cents, reference_code)
    VALUES (${accountId}, ${amount}, ${ref})
    RETURNING id, account_id, amount_cents, reference_code, created_at
  `;
  return mapEntry(entry!);
}

async function searchEntries(accountId: string, minAmount: number | null, limit: number) {
  checkUuid(accountId, "account id");
  const [account] = await sql`SELECT id FROM accounts WHERE id = ${accountId}`;
  if (!account) throw new ApiErr(404, "account not found");
  const clamped = Math.min(200, Math.max(1, limit));
  const rows =
    minAmount === null
      ? await sql`
          SELECT id, account_id, amount_cents, reference_code, created_at
          FROM ledger_entries WHERE account_id = ${accountId}
          ORDER BY created_at DESC LIMIT ${clamped}
        `
      : await sql`
          SELECT id, account_id, amount_cents, reference_code, created_at
          FROM ledger_entries WHERE account_id = ${accountId} AND amount_cents >= ${minAmount}
          ORDER BY created_at DESC LIMIT ${clamped}
        `;
  return rows.map(mapEntry);
}

// ---------- transfers ----------

async function transferFunds(body: any) {
  const fromId = body.from_account_id;
  const toId = body.to_account_id;
  const amount = body.amount_cents;
  const key = typeof body.idempotency_key === "string" ? body.idempotency_key.trim() : "";

  if (!fromId || !toId) throw new ApiErr(400, "from_account_id and to_account_id are required");
  checkUuid(fromId, "from_account_id");
  checkUuid(toId, "to_account_id");
  if (key === "") throw new ApiErr(400, "idempotency_key must not be empty");
  if (!Number.isInteger(amount) || amount <= 0) throw new ApiErr(400, "amount must be positive");
  if (fromId === toId) throw new ApiErr(400, "cannot transfer to the same account");

  // Lock both rows in deterministic UUID order (same as ledger-api) to avoid deadlocks.
  const [firstId, secondId] = fromId < toId ? [fromId, toId] : [toId, fromId];
  try {
    await sql.begin(async (tx) => {
      const locked = await tx`
        SELECT id, balance_cents FROM accounts
        WHERE id = ${firstId} OR id = ${secondId}
        ORDER BY id FOR UPDATE
      `;
      const from = locked.find((r: any) => r.id === fromId);
      if (!from) throw new ApiErr(404, `account ${fromId} not found`);
      if (!locked.some((r: any) => r.id === toId))
        throw new ApiErr(404, `account ${toId} not found`);
      if (num(from.balance_cents) < amount) throw new ApiErr(422, "insufficient funds");

      await tx`
        INSERT INTO transfers (id, from_account_id, to_account_id, amount_cents, idempotency_key)
        VALUES (${crypto.randomUUID()}, ${fromId}, ${toId}, ${amount}, ${key})
      `;
      await tx`UPDATE accounts SET balance_cents = balance_cents - ${amount} WHERE id = ${fromId}`;
      await tx`UPDATE accounts SET balance_cents = balance_cents + ${amount} WHERE id = ${toId}`;
    });
  } catch (e: any) {
    if (e instanceof ApiErr) throw e;
    if (e?.errno === "23505")
      throw new ApiErr(409, "duplicate idempotency_key: this transfer was already processed");
    throw e;
  }
  return { status: "committed", idempotency_key: key };
}

// ---------- HTTP ----------

const handle = (fn: () => Promise<unknown>, status = 200) => async () => {
  try {
    return json(await fn(), status);
  } catch (e: any) {
    if (e instanceof ApiErr) return json({ error: e.message }, e.status);
    if (e?.errno === "23505") return json({ error: "conflict: duplicate value" }, 409);
    if (e?.code === "ERR_POSTGRES_CONNECTION_TIMEOUT" || e?.code === "ERR_POSTGRES_CONNECTION_CLOSED")
      return json({ error: "database busy: no connection available" }, 503);
    console.error(e);
    return json({ error: "internal server error" }, 500);
  }
};

const server = Bun.serve({
  port: Number(process.env.PORT ?? 3000),
  routes: {
    "/": index,

    "/api/health": {
      GET: handle(async () => {
        await sql`SELECT 1`;
        return { status: "ok" };
      }),
    },

    "/api/migrations": {
      GET: handle(async () => ({ migrations: await migrationStatus() })),
      POST: handle(async () => ({ ran: await runMigrations() })),
    },

    "/api/seed": {
      POST: handle(async () => {
        await seed();
        return { status: "seeded" };
      }),
    },

    "/api/accounts": {
      GET: handle(async () => {
        const rows = await sql`
          SELECT id, owner_email, balance_cents, frozen_at, created_at
          FROM accounts ORDER BY owner_email LIMIT 100
        `;
        return { accounts: rows.map(mapAccount) };
      }),
      POST: async (req) => {
        const fn = handle(async () => createAccount(await req.json().catch(() => ({}))), 201);
        return fn();
      },
    },

    "/api/accounts/:id": {
      GET: async (req) => {
        const { id } = req.params;
        return handle(async () => {
          checkUuid(id, "account id");
          const [row] = await sql`
            SELECT id, owner_email, balance_cents, frozen_at, created_at
            FROM accounts WHERE id = ${id}
          `;
          if (!row) throw new ApiErr(404, "account not found");
          return mapAccount(row);
        })();
      },
    },

    "/api/accounts/:id/entries": {
      GET: async (req) => {
        const { id } = req.params;
        const url = new URL(req.url);
        const minRaw = url.searchParams.get("min_amount_cents");
        const min = minRaw !== null && minRaw !== "" ? Number(minRaw) : null;
        const limitRaw = url.searchParams.get("limit");
        const limit = limitRaw !== null && limitRaw !== "" ? Number(limitRaw) : 50;
        return handle(async () => {
          if (min !== null && !Number.isFinite(min))
            throw new ApiErr(400, "min_amount_cents must be a number");
          if (!Number.isFinite(limit)) throw new ApiErr(400, "limit must be a number");
          const entries = await searchEntries(id, min, limit);
          return { entries };
        })();
      },
      POST: async (req) => {
        const { id } = req.params;
        const body = await req.json().catch(() => ({}));
        return handle(async () => addEntry(id, body), 201)();
      },
    },

    "/api/transfers": {
      GET: handle(async () => {
        const rows = await sql`
          SELECT t.id, t.from_account_id, t.to_account_id, t.amount_cents,
                 t.idempotency_key, t.created_at,
                 fa.owner_email AS from_email, ta.owner_email AS to_email
          FROM transfers t
          JOIN accounts fa ON fa.id = t.from_account_id
          JOIN accounts ta ON ta.id = t.to_account_id
          ORDER BY t.created_at DESC LIMIT 50
        `;
        return { transfers: rows.map(mapTransfer) };
      }),
      POST: async (req) => {
        const body = await req.json().catch(() => ({}));
        return handle(async () => transferFunds(body), 201)();
      },
    },
  },
});

console.log(`ledger-ui listening on http://localhost:${server.port}`);
