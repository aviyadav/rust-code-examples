import { SQL } from "bun";

const url = process.env.DATABASE_URL ?? "postgres://postgres:postgres@localhost:5432/ledger";

export const sql = new SQL({ url, max: 10, connectionTimeout: 3, idleTimeout: 30 });
