type Account = {
  id: string;
  owner_email: string;
  balance_cents: number;
  frozen_at: string | null;
  created_at: string;
};
type Entry = {
  id: string;
  account_id: string;
  amount_cents: number;
  reference_code: string;
  created_at: string;
};
type Transfer = {
  id: string;
  from_account_id: string;
  to_account_id: string;
  from_email: string;
  to_email: string;
  amount_cents: number;
  idempotency_key: string;
  created_at: string;
};
type Migration = { version: string; applied: boolean; applied_at: string | null };

const state = {
  healthy: false,
  migrations: [] as Migration[],
  accounts: [] as Account[],
  transfers: [] as Transfer[],
  selectedId: null as string | null,
  entries: [] as Entry[],
  filterMin: "",
  filterLimit: "50",
  key: newKey(),
};

function newKey() {
  return `ui-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

const esc = (v: unknown) =>
  String(v ?? "").replace(/[&<>"']/g, (c) => ({"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"})[c]!);

const money = (cents: number) =>
  (cents < 0 ? "-" : "") +
  "$" +
  (Math.abs(cents) / 100).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

const when = (iso: string | null) => (iso ? new Date(iso).toLocaleString() : "—");

function toast(text: string, ok: boolean) {
  const box = document.getElementById("toast")!;
  const el = document.createElement("div");
  el.className = `msg ${ok ? "ok" : "err"}`;
  el.textContent = text;
  box.appendChild(el);
  setTimeout(() => el.remove(), 4500);
}

async function api(method: string, path: string, body?: unknown) {
  const res = await fetch(path, {
    method,
    headers: body === undefined ? undefined : { "Content-Type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const data = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(data.error ?? `${res.status} ${res.statusText}`);
  return data;
}

async function loadEntries() {
  if (!state.selectedId) {
    state.entries = [];
    return;
  }
  const params = new URLSearchParams();
  if (state.filterMin.trim() !== "") params.set("min_amount_cents", state.filterMin.trim());
  if (state.filterLimit.trim() !== "") params.set("limit", state.filterLimit.trim());
  const qs = params.toString();
  try {
    const data = await api("GET", `/api/accounts/${state.selectedId}/entries${qs ? `?${qs}` : ""}`);
    state.entries = data.entries;
  } catch (e: any) {
    state.entries = [];
    toast(e.message, false);
  }
}

async function refresh() {
  const [health, migrations, accounts, transfers] = await Promise.all([
    api("GET", "/api/health").catch(() => null),
    api("GET", "/api/migrations").catch(() => ({ migrations: [] })),
    api("GET", "/api/accounts").catch(() => ({ accounts: [] })),
    api("GET", "/api/transfers").catch(() => ({ transfers: [] })),
  ]);
  state.healthy = !!health;
  state.migrations = migrations.migrations;
  state.accounts = accounts.accounts;
  state.transfers = transfers.transfers;
  if (state.selectedId && !state.accounts.some((a) => a.id === state.selectedId))
    state.selectedId = null;
  await loadEntries();
  render();
}

async function action(label: string, fn: () => Promise<unknown>) {
  try {
    await fn();
    toast(label, true);
  } catch (e: any) {
    toast(e.message, false);
  }
  await refresh();
}

const account = () => state.accounts.find((a) => a.id === state.selectedId) ?? null;

function render() {
  const app = document.getElementById("app")!;
  const sel = account();
  const pending = state.migrations.filter((m) => !m.applied).length;

  app.innerHTML = `
    <header>
      <h1>Ledger UI</h1>
      <span class="badge ${state.healthy ? "ok" : "err"}">DB ${state.healthy ? "healthy" : "unreachable"}</span>
      <button class="secondary" id="seed">Seed demo data</button>
      <button class="secondary" id="migrate">
        Run migrations${pending ? ` (${pending} pending)` : " (up to date)"}
      </button>
    </header>

    <div class="grid">
      <div class="stack">
        <section class="panel">
          <h2>Migrations</h2>
          ${
            state.migrations.length === 0
              ? `<div class="muted">No migrations found.</div>`
              : `<table><thead><tr><th>Version</th><th>Status</th></tr></thead><tbody>
                  ${state.migrations
                    .map(
                      (m) => `<tr>
                        <td class="mono">${esc(m.version.replace(/\.sql$/, ""))}</td>
                        <td>${
                          m.applied
                            ? `<span class="badge ok" title="${esc(when(m.applied_at))}">applied</span>`
                            : `<span class="badge warn">pending</span>`
                        }</td>
                      </tr>`,
                    )
                    .join("")}
                </tbody></table>`
          }
        </section>

        <section class="panel">
          <h2>Accounts</h2>
          <table>
            <thead><tr><th>Owner</th><th>Balance</th><th></th></tr></thead>
            <tbody>
              ${
                state.accounts.length === 0
                  ? `<tr><td colspan="3" class="muted">No accounts yet.</td></tr>`
                  : state.accounts
                      .map(
                        (a) => `<tr class="clickable ${a.id === state.selectedId ? "selected" : ""}" data-id="${esc(a.id)}">
                          <td>${esc(a.owner_email)}<div class="mono muted">${esc(a.id.slice(0, 8))}…</div></td>
                          <td>${money(a.balance_cents)}</td>
                          <td>${a.frozen_at ? `<span class="badge warn">frozen</span>` : ""}</td>
                        </tr>`,
                      )
                      .join("")
              }
            </tbody>
          </table>
        </section>

        <section class="panel">
          <h2>Create account</h2>
          <form id="create-account">
            <label>Owner email <input name="email" type="email" placeholder="dave@example.com" required /></label>
            <div class="form-row">
              <label>Opening balance (cents) <input name="balance" type="number" min="0" value="0" required /></label>
              <label style="align-content:end">
                <span class="row"><input name="frozen" type="checkbox" style="width:auto" /> Frozen</span>
              </label>
            </div>
            <button type="submit">Create account</button>
          </form>
        </section>
      </div>

      <div class="stack">
        <section class="panel">
          <h2>${sel ? `Entries — ${esc(sel.owner_email)}` : "Entries"}</h2>
          ${
            !sel
              ? `<div class="muted">Select an account to view or add ledger entries.</div>`
              : `
                <div class="row" style="margin-bottom:12px">
                  <label style="flex:1">Min amount (cents)
                    <input id="filter-min" type="number" value="${esc(state.filterMin)}" placeholder="any" />
                  </label>
                  <label style="width:110px">Limit
                    <input id="filter-limit" type="number" min="1" max="200" value="${esc(state.filterLimit)}" />
                  </label>
                  <button class="secondary" id="filter" style="align-self:end">Filter</button>
                </div>
                <table>
                  <thead><tr><th>Reference</th><th>Amount</th><th>Created</th></tr></thead>
                  <tbody>
                    ${
                      state.entries.length === 0
                        ? `<tr><td colspan="3" class="muted">No entries.</td></tr>`
                        : state.entries
                            .map(
                              (e) => `<tr>
                                <td>${esc(e.reference_code)}</td>
                                <td class="${e.amount_cents < 0 ? "amount-neg" : "amount-pos"}">${money(e.amount_cents)}</td>
                                <td class="muted">${esc(when(e.created_at))}</td>
                              </tr>`,
                            )
                            .join("")
                    }
                  </tbody>
                </table>
                <form id="add-entry" style="margin-top:16px">
                  <h2 style="margin:0">Add ledger entry</h2>
                  <div class="form-row">
                    <label>Amount (cents) <input name="amount" type="number" placeholder="5000" required /></label>
                    <label>Reference code <input name="ref" type="text" placeholder="INV-2026-0005" required /></label>
                  </div>
                  <button type="submit">Add entry</button>
                </form>`
          }
        </section>

        <section class="panel">
          <h2>Transfer funds</h2>
          <form id="transfer">
            <div class="form-row">
              <label>From <select name="from" required>
                <option value="">Select account…</option>
                ${state.accounts.map((a) => `<option value="${esc(a.id)}">${esc(a.owner_email)} (${money(a.balance_cents)})</option>`).join("")}
              </select></label>
              <label>To <select name="to" required>
                <option value="">Select account…</option>
                ${state.accounts.map((a) => `<option value="${esc(a.id)}">${esc(a.owner_email)} (${money(a.balance_cents)})</option>`).join("")}
              </select></label>
            </div>
            <div class="form-row">
              <label>Amount (cents) <input name="amount" type="number" min="1" placeholder="5000" required /></label>
              <label>Idempotency key <input name="key" type="text" value="${esc(state.key)}" required /></label>
            </div>
            <button type="submit">Send transfer</button>
          </form>
        </section>

        <section class="panel">
          <h2>Recent transfers</h2>
          <table>
            <thead><tr><th>From → To</th><th>Amount</th><th>Idempotency key</th><th>Created</th></tr></thead>
            <tbody>
              ${
                state.transfers.length === 0
                  ? `<tr><td colspan="4" class="muted">No transfers yet.</td></tr>`
                  : state.transfers
                      .map(
                        (t) => `<tr>
                          <td>${esc(t.from_email)} → ${esc(t.to_email)}</td>
                          <td>${money(t.amount_cents)}</td>
                          <td class="mono">${esc(t.idempotency_key)}</td>
                          <td class="muted">${esc(when(t.created_at))}</td>
                        </tr>`,
                      )
                      .join("")
              }
            </tbody>
          </table>
        </section>
      </div>
    </div>
    <div id="toast"></div>`;

  bind();
}

function bind() {
  document.getElementById("seed")!.addEventListener("click", () =>
    action("Seed complete (idempotent)", () => api("POST", "/api/seed")),
  );
  document.getElementById("migrate")!.addEventListener("click", async () => {
    try {
      const { ran } = await api("POST", "/api/migrations");
      toast(ran.length ? `Applied ${ran.length} migration(s)` : "Schema already up to date", true);
    } catch (e: any) {
      toast(e.message, false);
    }
    await refresh();
  });
  document.querySelectorAll<HTMLTableRowElement>("tr.clickable").forEach((tr) =>
    tr.addEventListener("click", async () => {
      state.selectedId = tr.dataset.id!;
      await loadEntries();
      render();
    }),
  );
  document.getElementById("create-account")!.addEventListener("submit", (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target as HTMLFormElement);
    action(`Account created: ${f.get("email")}`, () =>
      api("POST", "/api/accounts", {
        owner_email: f.get("email"),
        balance_cents: Number(f.get("balance")),
        frozen: f.get("frozen") === "on",
      }),
    );
  });
  const filterBtn = document.getElementById("filter");
  if (filterBtn) {
    filterBtn.addEventListener("click", async () => {
      state.filterMin = (document.getElementById("filter-min") as HTMLInputElement).value;
      state.filterLimit = (document.getElementById("filter-limit") as HTMLInputElement).value;
      await loadEntries();
      render();
    });
  }
  const entryForm = document.getElementById("add-entry");
  if (entryForm) {
    entryForm.addEventListener("submit", (ev) => {
      ev.preventDefault();
      const f = new FormData(ev.target as HTMLFormElement);
      action("Ledger entry added", () =>
        api("POST", `/api/accounts/${state.selectedId}/entries`, {
          amount_cents: Number(f.get("amount")),
          reference_code: f.get("ref"),
        }),
      );
    });
  }
  document.getElementById("transfer")!.addEventListener("submit", (ev) => {
    ev.preventDefault();
    const f = new FormData(ev.target as HTMLFormElement);
    action("Transfer committed", async () => {
      await api("POST", "/api/transfers", {
        from_account_id: f.get("from"),
        to_account_id: f.get("to"),
        amount_cents: Number(f.get("amount")),
        idempotency_key: f.get("key"),
      });
      state.key = newKey();
    });
  });
}

render();
refresh();
