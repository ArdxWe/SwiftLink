// Temporary signalling only. The two roles have independent bearer tokens.
const reply = (data, status = 200) =>
  Response.json(data, { status, headers: { "cache-control": "no-store" } });
const fail = status => reply({ error: status }, status);
const lifetime = 180_000;
const validKey = key => typeof key === "string" && /^[A-Za-z0-9_-]{43}$/.test(key);
const validBody = body => typeof body === "string" && /^[A-Za-z0-9_-]{48,46000}$/.test(body);

export default {
  async fetch(req, env) {
    if (req.method !== "POST" || new URL(req.url).pathname !== "/pair") return fail(404);
    const n = Number(req.headers.get("Content-Length"));
    if (!n || n > 48000 || req.headers.has("Content-Encoding")) return fail(413);
    if (req.headers.get("Content-Type")?.split(";")[0] !== "application/json") return fail(415);
    // Keep the existing Durable Object namespace but isolate new sessions.
    return env.HUB.get(env.HUB.idFromName("swiftlink-pair")).fetch(req);
  }
};

export class Hub {
  constructor(ctx) {
    this.ctx = ctx;
    this.sql = ctx.storage.sql;
    this.sql.exec(`CREATE TABLE IF NOT EXISTS sessions (
      host TEXT PRIMARY KEY, guest TEXT UNIQUE, code TEXT UNIQUE, expires INTEGER,
      hostKey TEXT, guestKey TEXT, offer TEXT, answer TEXT, phase INTEGER)`);
    this.rates = new Map();
  }
  limit(key, maximum, now) {
    const minute = Math.floor(now / 60000);
    if (this.minute !== minute) {
      this.minute = minute;
      this.rates.clear();
    }
    const count = (this.rates.get(key) || 0) + 1;
    this.rates.set(key, count);
    return count <= maximum;
  }
  async alarm() {
    this.sql.exec("DELETE FROM sessions WHERE expires<=?", Date.now());
    const next = this.sql.exec("SELECT min(expires) AS t FROM sessions").one().t;
    if (next) await this.ctx.storage.setAlarm(next);
  }
  async fetch(req) {
    const data = await req.json().catch(() => null);
    if (!data || typeof data !== "object") return fail(400);
    const { op, code, key, body } = data;
    const now = Date.now();
    const ip = req.headers.get("CF-Connecting-IP") || "local";
    if (!this.limit("global", 2400, now) || !this.limit("ip:" + ip, 360, now)) return fail(429);
    const run = (...args) => this.sql.exec(...args);
    const one = (...args) => run(...args).toArray()[0];
    if (op === "status") return reply({ directOnly: true });
    if (op === "create" || op === "join") {
      if (!this.limit(op + ":" + ip, 8, now) || !this.limit("total:" + op, 60, now)) return fail(429);
      if (!validKey(key)) return fail(400);
      if (op === "create") {
        run("DELETE FROM sessions WHERE expires<=?", now);
        for (let i = 0; i < 8; i++) {
          const candidate = String(100000 + crypto.getRandomValues(new Uint32Array(1))[0] % 900000);
          if (one("SELECT 1 FROM sessions WHERE code=?", candidate)) continue;
          const token = crypto.randomUUID();
          const expires = now + lifetime;
          run("INSERT INTO sessions (host,code,expires,hostKey,phase) VALUES (?,?,?,?,0)",
              token, candidate, expires, key);
          // Never postpone cleanup of an older code.
          const first = one("SELECT min(expires) AS t FROM sessions").t;
          await this.ctx.storage.setAlarm(first);
          return reply({ token, code: candidate });
        }
        return fail(503);
      }
      if (typeof code !== "string" || !/^\d{6}$/.test(code)) return fail(400);
      const token = crypto.randomUUID();
      const row = one("UPDATE sessions SET phase=1,guest=?,guestKey=? WHERE code=? AND phase=0 AND expires>? RETURNING hostKey",
          token, key, code, now);
      return row ? reply({ token, key: row.hostKey }) : fail(404);
    }
    const token = req.headers.get("Authorization")?.match(/^Bearer ([a-f0-9-]{36})$/)?.[1];
    if (!token) return fail(403);
    const row = one("SELECT * FROM sessions WHERE (host=? OR guest=?) AND expires>?", token, token, now);
    if (!row) return fail(410);
    const host = token === row.host;
    if (op === "close") {
      run("DELETE FROM sessions WHERE host=?", row.host);
      return reply({});
    }
    if (op === "poll") {
      if (host && row.phase === 1) return reply({ key: row.guestKey });
      if (!host && row.phase === 2) return reply({ body: row.offer });
      if (host && row.phase === 3) {
        run("DELETE FROM sessions WHERE host=?", row.host);
        return reply({ body: row.answer });
      }
      return reply({});
    }
    if (!validBody(body)) return fail(400);
    if (host && op === "offer" && row.phase === 1) {
      run("UPDATE sessions SET offer=?,phase=2 WHERE host=?", body, token);
    } else if (!host && op === "answer" && row.phase === 2) {
      run("UPDATE sessions SET offer=NULL,answer=?,phase=3 WHERE guest=?", body, token);
    } else return fail(403);
    return reply({});
  }
}
