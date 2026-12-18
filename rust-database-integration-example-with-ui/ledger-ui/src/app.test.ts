import { afterAll, beforeAll, expect, test } from "bun:test";
import { SQL } from "bun";

const PORT = 3999;
const BASE = `http://localhost:${PORT}`;
const db = new SQL(process.env.DATABASE_URL ?? "postgres://postgres:postgres@localhost:5432/ledger");
const stamp = Date.now();
const emailA = `test-a-${stamp}@example.com`;
const emailB = `test-b-${stamp}@example.com`;
let proc: ReturnType<typeof Bun.spawn>;
let aId = "";
let bId = "";

beforeAll(async () => {
  proc = Bun.spawn(["bun", "src/server.ts"], {
    cwd: `${import.meta.dir}/..`,
    env: { ...process.env, PORT: String(PORT) },
    stdout: "ignore",
    stderr: "ignore",
  });
  for (let i = 0; i < 40; i++) {
    try {
      if ((await fetch(`${BASE}/api/health`)).ok) return;
    } catch {}
    await Bun.sleep(150);
  }
  throw new Error("server did not start");
});

afterAll(async () => {
  const ids = [aId, bId].filter(Boolean);
  for (const id of ids) {
    await db`DELETE FROM transfers WHERE from_account_id = ${id} OR to_account_id = ${id}`;
    await db`DELETE FROM ledger_entries WHERE account_id = ${id}`;
    await db`DELETE FROM accounts WHERE id = ${id}`;
  }
  proc?.kill();
  await db.close();
});

test("full cycle: create accounts, add entry, transfer, idempotency, insufficient funds", async () => {
  const post = async (path: string, body: unknown) => {
    const res = await fetch(`${BASE}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
    return { status: res.status, data: await res.json() };
  };

  const a = await post("/api/accounts", { owner_email: emailA, balance_cents: 50000 });
  expect(a.status).toBe(201);
  aId = a.data.id;
  const b = await post("/api/accounts", { owner_email: emailB, balance_cents: 1000 });
  expect(b.status).toBe(201);
  bId = b.data.id;

  const entry = await post(`/api/accounts/${aId}/entries`, {
    amount_cents: 250,
    reference_code: "TEST-ENTRY",
  });
  expect(entry.status).toBe(201);

  const listed = await (await fetch(`${BASE}/api/accounts/${aId}/entries?min_amount_cents=250`)).json();
  expect(listed.entries.some((e: { reference_code: string }) => e.reference_code === "TEST-ENTRY")).toBe(true);

  const transfer = await post("/api/transfers", {
    from_account_id: aId,
    to_account_id: bId,
    amount_cents: 5000,
    idempotency_key: `test-${stamp}`,
  });
  expect(transfer.status).toBe(201);

  const dup = await post("/api/transfers", {
    from_account_id: aId,
    to_account_id: bId,
    amount_cents: 5000,
    idempotency_key: `test-${stamp}`,
  });
  expect(dup.status).toBe(409);

  const poor = await post("/api/transfers", {
    from_account_id: bId,
    to_account_id: aId,
    amount_cents: 999999,
    idempotency_key: `test-poor-${stamp}`,
  });
  expect(poor.status).toBe(422);

  const ba = await (await fetch(`${BASE}/api/accounts/${aId}`)).json();
  const bb = await (await fetch(`${BASE}/api/accounts/${bId}`)).json();
  expect(ba.balance_cents).toBe(45000);
  expect(bb.balance_cents).toBe(6000);
});
