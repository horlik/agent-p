// Agent P felhő. Az asztali program Bearer tokennel, a böngésző sütivel lép be.
const enc = new TextEncoder();
const json = (data, status = 200, headers = {}) => Response.json(data, { status, headers: { 'Cache-Control': 'no-store', ...headers } });

async function sign(env, text) {
  const key = await crypto.subtle.importKey('raw', enc.encode(env.SYNC_TOKEN + env.PASSWORD), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return [...new Uint8Array(await crypto.subtle.sign('HMAC', key, enc.encode(text)))].map(b => b.toString(16).padStart(2, '0')).join('');
}
async function same(env, a, b) { return (await sign(env, a)) === (await sign(env, b)); }

async function authorized(req, env) {
  const bearer = req.headers.get('Authorization');
  if (bearer) return same(env, bearer, `Bearer ${env.SYNC_TOKEN}`);
  const [, exp, mac] = (req.headers.get('Cookie') || '').match(/(?:^|; )s=(\d+)\.([0-9a-f]+)/) || [];
  return Number(exp) > Date.now() && mac === await sign(env, exp);
}

// Mezőnként a frissebb időbélyeg nyer. Táblánként egyetlen lekérdezés.
function merge(db, table, keys, plain, stamped, rows) {
  const cols = [...keys, ...plain, ...stamped.flatMap(c => [c, c + '_t'])];
  const blank = c => c.endsWith('_t') || c === 'rating' || c === 'deleted' ? '0' : c === 'present' ? '1' : c === 'flag_status' || c === 'color_label' ? "'none'" : "''";
  const select = cols.map(c => `COALESCE(value->>'${c}', ${blank(c)})`).join(',');
  const update = [
    ...plain.map(c => `${c} = CASE WHEN excluded.${c} <> '' THEN excluded.${c} ELSE ${c} END`),
    ...stamped.flatMap(c => [c, c + '_t'].map(x => `${x} = CASE WHEN excluded.${c}_t > ${c}_t THEN excluded.${x} ELSE ${x} END`)),
  ].join(',');
  return db.prepare(`INSERT INTO ${table} (${cols}) SELECT ${select} FROM json_each(?1) WHERE true ON CONFLICT(${keys}) DO UPDATE SET ${update}`)
    .bind(JSON.stringify(rows || []));
}

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    if (!env.PASSWORD || !env.SYNC_TOKEN) return json({ error: 'Hiányzó titkok: PASSWORD, SYNC_TOKEN' }, 500);
    // Idegen oldalról indított módosítás tiltása
    const origin = req.headers.get('Origin');
    if (req.method !== 'GET' && origin && origin !== url.origin) return json({ error: 'Tiltott' }, 403);

    if (url.pathname === '/api/login' && req.method === 'POST') {
      const { password } = await req.json().catch(() => ({}));
      if (!await same(env, String(password), env.PASSWORD)) {
        await new Promise(r => setTimeout(r, 1000));
        return json({ error: 'Hibás jelszó' }, 401);
      }
      const exp = String(Date.now() + 30 * 86400e3);
      return json({ ok: true }, 200, { 'Set-Cookie': `s=${exp}.${await sign(env, exp)}; Path=/; Max-Age=2592000; HttpOnly; Secure; SameSite=Strict` });
    }
    if (!await authorized(req, env)) return json({ error: 'Belépés szükséges' }, 401);

    if (url.pathname === '/api/sync' && req.method === 'POST') {
      const body = await req.json();
      await env.DB.batch([
        merge(env.DB, 'photos', ['id'], ['name', 'taken'], ['title', 'tags', 'rating', 'flag_status', 'color_label'], body.photos),
        merge(env.DB, 'collections', ['uid'], [], ['name', 'deleted'], body.collections),
        merge(env.DB, 'members', ['collection_uid', 'photo_id'], [], ['present'], body.members),
      ]);
      const [photos, collections, members] = await env.DB.batch(['photos', 'collections', 'members'].map(t => env.DB.prepare(`SELECT * FROM ${t}`)));
      return json({ photos: photos.results, collections: collections.results, members: members.results });
    }

    const [, id, kind] = url.pathname.match(/^\/api\/photos\/([0-9a-f]{8,64})(?:\/(thumb|preview))?$/) || [];
    if (id && kind && req.method === 'PUT') {
      await env.PHOTOS.put(`${id}/${kind}.jpg`, req.body, { httpMetadata: { contentType: 'image/jpeg' } });
      return json({ ok: true });
    }
    if (id && kind && req.method === 'GET') {
      const file = await env.PHOTOS.get(`${id}/${kind}.jpg`);
      return file ? new Response(file.body, { headers: { 'Content-Type': 'image/jpeg', 'Cache-Control': 'private, max-age=3600' } }) : json({ error: 'Nincs ilyen kép' }, 404);
    }
    if (id && !kind && req.method === 'DELETE') {
      await env.PHOTOS.delete([`${id}/thumb.jpg`, `${id}/preview.jpg`]);
      await env.DB.batch([env.DB.prepare('DELETE FROM members WHERE photo_id = ?1').bind(id), env.DB.prepare('DELETE FROM photos WHERE id = ?1').bind(id)]);
      return json({ ok: true });
    }
    return json({ error: 'Nincs ilyen végpont' }, 404);
  },
};
