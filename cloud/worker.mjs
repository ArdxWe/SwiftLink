import {configured, allowed, issue, supports, verifiedDevice, selfHosted, selectRoute} from "./turn.mjs";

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
  constructor(ctx, env) {
    this.env = env;
    this.ctx = ctx;
    this.sql = ctx.storage.sql;
    this.sql.exec(`CREATE TABLE IF NOT EXISTS sessions (
      host TEXT PRIMARY KEY, guest TEXT UNIQUE, code TEXT UNIQUE, expires INTEGER,
      hostKey TEXT, guestKey TEXT, offer TEXT, answer TEXT, phase INTEGER)`);
    this.sql.exec("CREATE TABLE IF NOT EXISTS fallback (host TEXT PRIMARY KEY REFERENCES sessions(host) ON DELETE CASCADE, trusted INTEGER, ready INTEGER DEFAULT 0, issued INTEGER DEFAULT 0)");
    this.sql.exec("CREATE TABLE IF NOT EXISTS proofs (pub TEXT PRIMARY KEY, expires INTEGER)");
    this.sql.exec("CREATE TABLE IF NOT EXISTS relay_routes (host TEXT PRIMARY KEY REFERENCES fallback(host) ON DELETE CASCADE, route TEXT NOT NULL)");
    this.rates = new Map();
    this.locks = new Set();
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
    if (op === "status") return reply({ directOnly: !configured(this.env) });
    if (op === "create" || op === "join") {
      if (!this.limit(op + ":" + ip, 8, now) || !this.limit("total:" + op, 60, now)) return fail(429);
      if (!validKey(key)) return fail(400);
      if (op === "join" && (typeof code !== "string" || !/^\d{6}$/.test(code))) return fail(400);
      let trusted = allowed(this.env, ip);
      if (await verifiedDevice(this.env, data, now)) {
        run("DELETE FROM proofs WHERE expires<=?", now);
        trusted = !!one("INSERT OR IGNORE INTO proofs VALUES (?,?) RETURNING pub", key, now+181000);
      }
      if (op === "create") {
        run("DELETE FROM sessions WHERE expires<=?", now);
        for (let i = 0; i < 8; i++) {
          const candidate = String(100000 + crypto.getRandomValues(new Uint32Array(1))[0] % 900000);
          if (one("SELECT 1 FROM sessions WHERE code=?", candidate)) continue;
          const token = crypto.randomUUID();
          const expires = now + lifetime;
          run("INSERT INTO sessions (host,code,expires,hostKey,phase) VALUES (?,?,?,?,0)",
              token, candidate, expires, key);
          if (supports(this.env, data.turn) && configured(this.env)) {
            run("INSERT INTO fallback(host,trusted) VALUES (?,?)", token, Number(trusted));
            if (selfHosted(this.env))
              run("INSERT INTO relay_routes VALUES (?,?)", token, selectRoute(this.env,data.turn === "2"));
          }
          // Never postpone cleanup of an older code.
          const first = one("SELECT min(expires) AS t FROM sessions").t;
          await this.ctx.storage.setAlarm(first);
          return reply({ token, code: candidate });
        }
        return fail(503);
      }

      const token = crypto.randomUUID();
      const row = one("UPDATE sessions SET phase=1,guest=?,guestKey=? WHERE code=? AND phase=0 AND expires>? RETURNING hostKey,host",
          token, key, code, now);
      if (!row) return fail(404);
      if (!supports(this.env, data.turn) || !configured(this.env))
        run("DELETE FROM fallback WHERE host=?",row.host);
      else if (trusted)
        run("UPDATE fallback SET trusted=1 WHERE host=?",row.host);
      // A legacy guest requires the same original endpoint as a legacy host.
      if (selfHosted(this.env) && data.turn === "2" && supports(this.env,"2"))
        run("UPDATE relay_routes SET route=? WHERE host=?",selectRoute(this.env,true),row.host);
      const retry = one("SELECT 1 FROM fallback WHERE host=? AND trusted=1",row.host);
      return reply({token, key:row.hostKey, ...(retry && {retry:true})});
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
    // Direct offers are exchanged first. Only two upgraded peers can retry once.
    const retry = one("SELECT * FROM fallback WHERE host=? AND trusted=1",row.host);
    if (op === "turn" && retry && row.phase === 7) return reply({turn:null});
    if (op === "turn" && retry && !host && row.phase === 3) return reply({waiting:true});
    if (op === "turn" && retry && configured(this.env) && [4,5].includes(row.phase)) {
      const bit = host ? 1 : 2;
      if (retry.issued & bit) return fail(403);
      run("UPDATE fallback SET ready=ready|? WHERE host=?",bit,row.host);
      if ((retry.ready | bit) !== 3) return reply({waiting:true});
      // One in-flight mint per session so a failure cannot split the two roles.
      if (this.locks.has(row.host)) return reply({waiting:true});
      if (!this.limit("turn:"+ip, 6, now) || !this.limit("total:turn", 20, now)) return fail(429);
      // Reserve before awaiting the provider so concurrent replays cannot mint more.
      run("UPDATE fallback SET issued=issued|? WHERE host=?",bit,row.host);
      this.locks.add(row.host);
      try {
        // Pre-upgrade sessions without a route also use the legacy endpoint.
        const route = selfHosted(this.env)
          ? one("SELECT route FROM relay_routes WHERE host=?",row.host)?.route ?? selectRoute(this.env,true)
          : null;
        const turn = await issue(this.env, now, route);
        if (!one("SELECT 1 FROM sessions WHERE host=? AND expires>?",row.host,Date.now())) return fail(410);
        if (!turn) run("UPDATE sessions SET phase=7 WHERE host=?",row.host);
        return reply({turn});
      } catch (e) {
        console.warn("TURN issuance unavailable", e.name);
        run("UPDATE sessions SET phase=7 WHERE host=?",row.host);
        return reply({turn:null});
      } finally {
        this.locks.delete(row.host);
      }
    }
    if (op === "turn") return fail(403);
    if (op === "poll") {
      if (!host && row.phase === 5 && (retry?.issued & 2)) return reply({body:row.offer});
      if (host && row.phase === 6) {
        run("DELETE FROM sessions WHERE host=?",row.host);
        return reply({body:row.answer});
      }
      if (host && row.phase === 1) return reply({ key: row.guestKey });
      if (!host && row.phase === 2) return reply({ body: row.offer });
      if (host && row.phase === 3) {
        if (retry) {
          run("UPDATE sessions SET phase=4,answer=NULL,expires=? WHERE host=?",now+90000,row.host);
          await this.ctx.storage.setAlarm(one("SELECT min(expires) AS t FROM sessions").t);
          return reply({body:row.answer,retry:true});
        }
        run("DELETE FROM sessions WHERE host=?", row.host);
        return reply({ body: row.answer });
      }
      return reply({});
    }
    if (!validBody(body)) return fail(400);
    if (host && op === "relayOffer" && row.phase === 4 && (retry?.issued & 1)) {
      run("UPDATE sessions SET phase=5,offer=? WHERE host=?",body,row.host);
    } else if (!host && op === "relayAnswer" && row.phase === 5 && (retry?.issued & 2)) {
      run("UPDATE sessions SET phase=6,offer=NULL,answer=? WHERE host=?",body,row.host);
    } else if (host && op === "offer" && row.phase === 1) {
      run("UPDATE sessions SET offer=?,phase=2 WHERE host=?", body, token);
    } else if (!host && op === "answer" && row.phase === 2) {
      run("UPDATE sessions SET offer=NULL,answer=?,phase=3 WHERE guest=?", body, token);
    } else return fail(403);
    return reply({});
  }
}
