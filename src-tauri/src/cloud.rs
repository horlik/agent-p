// Kétirányú felhőszinkron. A felhőben csak a ☁ jelű kollekciók képei vannak.
use crate::{app_dir, db, err, export_json, list_photos, progress};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{collections::{HashMap, HashSet}, fs, time::{SystemTime, UNIX_EPOCH}};

fn setting(conn: &Connection, key: &str) -> Result<String, String> {
    conn.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)).map_err(|_| "Előbb add meg a felhő címét és kulcsát a ⚙ panelen".to_string())
}
#[tauri::command]
pub fn cloud_save(url: String, token: String) -> Result<(), String> {
    let url = url.trim().trim_end_matches('/');
    if !url.starts_with("https://") { return Err("A cím https:// kezdetű legyen".into()); }
    let conn = db()?;
    let mut values = vec![("cloud_url", url.to_string())];
    // üres kulcs: a korábban mentett marad
    if !token.trim().is_empty() { values.push(("cloud_token", token.trim().to_string())); }
    for (k, v) in values { conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![k, v]).map_err(err)?; }
    Ok(())
}
#[tauri::command]
pub fn cloud_url() -> Result<String, String> { Ok(setting(&db()?, "cloud_url").unwrap_or_default()) }
#[tauri::command]
pub fn cloud_collections() -> Result<Vec<i64>, String> {
    let conn = db()?;
    let mut s = conn.prepare("SELECT id FROM collections WHERE cloud=1").map_err(err)?;
    let v = s.query_map([], |r| r.get(0)).map_err(err)?.collect::<Result<Vec<_>, _>>().map_err(err)?;
    Ok(v)
}
#[tauri::command]
pub fn cloud_toggle(collection_id: i64, on: bool) -> Result<(), String> {
    db()?.execute("UPDATE collections SET cloud=?1 WHERE id=?2", params![on, collection_id]).map_err(err)?;
    Ok(())
}
fn pairs<A: rusqlite::types::FromSql, B: rusqlite::types::FromSql>(conn: &Connection, sql: &str) -> Result<Vec<(A, B)>, String> {
    let mut s = conn.prepare(sql).map_err(err)?;
    let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<Result<Vec<_>, _>>().map_err(err)?;
    Ok(v)
}

const FIELDS: [&str; 5] = ["title", "tags", "rating", "flag_status", "color_label"];
type Set = HashSet<(String, String)>;
fn local_cols(conn: &Connection) -> Result<Vec<(String, i64, bool, String)>, String> {
    let mut s = conn.prepare("SELECT uid,id,cloud,name FROM collections").map_err(err)?;
    let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).map_err(err)?.collect::<Result<Vec<_>, _>>().map_err(err)?;
    Ok(v)
}
fn local_members(conn: &Connection) -> Result<Set, String> {
    Ok(pairs(conn, "SELECT c.uid,cp.photo_id FROM collection_photos cp JOIN collections c ON c.id=cp.collection_id WHERE c.cloud=1")?.into_iter().collect())
}
fn local_photos() -> Result<HashMap<String, Value>, String> {
    list_photos()?.into_iter().map(|p| { let v = serde_json::to_value(&p).map_err(err)?; Ok((v["id"].as_str().unwrap_or_default().to_string(), v)) }).collect()
}

// Háromutas egyeztetés: az utoljára szinkronizált állapothoz (alap) képest dől el, melyik oldal változott.
#[tauri::command(async)]
pub fn cloud_sync(app: tauri::AppHandle) -> Result<String, String> {
    progress(&app, "Kapcsolódás a felhőhöz", 0, 0);
    let conn = db()?;
    let base_url = setting(&conn, "cloud_url")?;
    let auth = format!("Bearer {}", setting(&conn, "cloud_token")?);
    let sync = |body: Value| -> Result<Value, String> {
        ureq::post(&format!("{}/api/sync", base_url)).set("Authorization", &auth).send_json(body).map_err(err)?.into_json().map_err(err)
    };
    let remote = sync(json!({}))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(err)?.as_millis() as i64;
    let list = |key: &str| remote[key].as_array().cloned().unwrap_or_default();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();
    let mut base: Value = setting(&conn, "cloud_base").ok().and_then(|b| serde_json::from_str(&b).ok()).unwrap_or_else(|| json!({}));
    if base["url"] != json!(base_url) { base = json!({}); }
    let strings = |v: &Value| -> HashSet<String> { v.as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect() };
    let (base_cols, base_members) = (strings(&base["cols"]), strings(&base["members"]));

    // 1. Kollekciók. Törölni csak kifejezett törlésjel alapján törlünk.
    conn.execute("UPDATE collections SET uid=lower(hex(randomblob(16))) WHERE uid IS NULL", []).map_err(err)?;
    let mine = local_cols(&conn)?;
    let mut col_rows = vec![];
    for c in list("collections") {
        let (uid, deleted) = (text(&c, "uid"), c["deleted"] == json!(1));
        match mine.iter().find(|m| m.0 == uid) {
            Some(m) if deleted && m.2 && base_cols.contains(&uid) => {
                conn.execute("DELETE FROM collection_photos WHERE collection_id=?1", [m.1]).map_err(err)?;
                conn.execute("DELETE FROM collections WHERE id=?1", [m.1]).map_err(err)?;
            }
            Some(m) if !deleted && !m.2 => col_rows.push(json!({ "uid": uid, "deleted": 1, "deleted_t": now })),
            None if !deleted && base_cols.contains(&uid) => col_rows.push(json!({ "uid": uid, "deleted": 1, "deleted_t": now })),
            None if !deleted => {
                let mut name = text(&c, "name");
                while conn.query_row("SELECT COUNT(*) FROM collections WHERE name=?1", [&name], |r| r.get::<_, i64>(0)).map_err(err)? > 0 { name.push_str(" (web)"); }
                conn.execute("INSERT INTO collections(name,uid,cloud) VALUES(?1,?2,1)", params![name, uid]).map_err(err)?;
            }
            _ => {}
        }
    }
    let cols = local_cols(&conn)?;
    let ids: HashMap<String, i64> = cols.iter().filter(|c| c.2).map(|c| (c.0.clone(), c.1)).collect();
    for c in cols.iter().filter(|c| c.2) { col_rows.push(json!({ "uid": c.0, "name": c.3, "name_t": now, "deleted": 0, "deleted_t": now })); }

    // 2. Mezők: ha mindkét oldal változott, a későbbi módosítás nyer.
    let mut local = local_photos()?;
    let edits: HashMap<(String, String), i64> = {
        let mut s = conn.prepare("SELECT id,field,t FROM edits").map_err(err)?;
        let v = s.query_map([], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?))).map_err(err)?.collect::<Result<_, _>>().map_err(err)?; v
    };
    let online: HashMap<String, Value> = list("photos").into_iter().map(|p| (text(&p, "id"), p)).collect();
    for (id, r) in &online {
        let Some(l) = local.get(id) else { continue };
        for f in FIELDS {
            let b = &base["photos"][id][f];
            if l[f] == r[f] || b.is_null() { continue; }
            let mine_t = edits.get(&(id.clone(), f.to_string())).copied().unwrap_or(0);
            if l[f] == *b || (r[f] != *b && r[format!("{f}_t").as_str()].as_i64().unwrap_or(0) > mine_t) {
                let sql = format!("UPDATE photos SET {f}=?1 WHERE id=?2");
                match r[f].as_str() {
                    Some(v) => conn.execute(&sql, params![v, id]),
                    None => conn.execute(&sql, params![r[f].as_i64().unwrap_or(0), id]),
                }.map_err(err)?;
            }
        }
    }

    // 3. Tagság: ha a két oldal eltér, az nyer, amelyik az alaphoz képest változott.
    let had = local_members(&conn)?;
    for m in list("members") {
        let key = (text(&m, "collection_uid"), text(&m, "photo_id"));
        let (Some(col), true) = (ids.get(&key.0), local.contains_key(&key.1)) else { continue };
        let (l, r) = (had.contains(&key), m["present"] == json!(1));
        if l == r { continue; }
        let keep = !base_members.contains(&format!("{}|{}", key.0, key.1));
        if keep && !l { conn.execute("INSERT OR IGNORE INTO collection_photos(collection_id,photo_id) VALUES(?1,?2)", params![col, key.1]).map_err(err)?; }
        if !keep && l { conn.execute("DELETE FROM collection_photos WHERE collection_id=?1 AND photo_id=?2", params![col, key.1]).map_err(err)?; }
    }

    // 4. Fájlok és adatok feltöltése
    local = local_photos()?;
    let members = local_members(&conn)?;
    let wanted: HashSet<&str> = members.iter().map(|m| m.1.as_str()).collect();
    let hashes: HashMap<String, String> = pairs::<String, String>(&conn, "SELECT id,hash FROM photos")?.into_iter().collect();
    let uploaded: HashMap<String, String> = pairs::<String, String>(&conn, "SELECT id,hash FROM uploaded")?.into_iter().collect();
    let (mut sent, mut removed, mut errors) = (0, 0, vec![]);
    let (mut rows, mut saved) = (vec![], serde_json::Map::new());
    for (i, id) in wanted.iter().enumerate() {
        progress(&app, "Feltöltés", i + 1, wanted.len());
        let Some(p) = local.get(*id) else { continue };
        let hash = hashes.get(*id).cloned().unwrap_or_default();
        if !online.contains_key(*id) || uploaded.get(*id) != Some(&hash) {
            let upload = || -> Result<(), String> {
                for kind in ["thumb", "preview"] {
                    let bytes = fs::read(app_dir()?.join("previews").join(format!("{}-{}.jpg", id, kind))).map_err(err)?;
                    ureq::put(&format!("{}/api/photos/{}/{}", base_url, id, kind)).set("Authorization", &auth).send_bytes(&bytes).map_err(err)?;
                }
                Ok(())
            };
            if let Err(e) = upload() { errors.push(format!("{}: {}", text(p, "path"), e)); continue; }
            conn.execute("INSERT OR REPLACE INTO uploaded(id,hash) VALUES(?1,?2)", params![id, hash]).map_err(err)?;
            sent += 1;
        }
        let path = text(p, "path");
        let mut row = json!({ "id": id, "name": path.rsplit(['\\', '/']).next().unwrap_or_default(), "taken": p["taken"] });
        let mut keep = serde_json::Map::new();
        for f in FIELDS {
            let t = match online.get(*id) {
                Some(r) if r[f] == p[f] => 0,
                other => {
                    let mine_t = edits.get(&(id.to_string(), f.to_string())).copied().unwrap_or(now);
                    mine_t.max(other.and_then(|r| r[format!("{f}_t").as_str()].as_i64()).unwrap_or(0) + 1)
                }
            };
            row[f] = p[f].clone();
            row[format!("{f}_t").as_str()] = json!(t);
            keep.insert(f.to_string(), p[f].clone());
        }
        rows.push(row);
        saved.insert(id.to_string(), Value::Object(keep));
    }
    progress(&app, "Adatok mentése a felhőbe", 0, 0);
    for id in online.keys().filter(|id| !wanted.contains(id.as_str())) {
        ureq::delete(&format!("{}/api/photos/{}", base_url, id)).set("Authorization", &auth).call().map_err(err)?;
        conn.execute("DELETE FROM uploaded WHERE id=?1", [id]).map_err(err)?;
        removed += 1;
    }
    let mut member_rows: Vec<Value> = members.iter().map(|(c, p)| json!({ "collection_uid": c, "photo_id": p, "present": 1, "present_t": now })).collect();
    for m in list("members") {
        let key = (text(&m, "collection_uid"), text(&m, "photo_id"));
        if m["present"] == json!(1) && ids.contains_key(&key.0) && wanted.contains(key.1.as_str()) && !members.contains(&key) {
            member_rows.push(json!({ "collection_uid": key.0, "photo_id": key.1, "present": 0, "present_t": now }));
        }
    }
    for chunk in rows.chunks(500) { sync(json!({ "photos": chunk }))?; }
    for chunk in col_rows.chunks(1000) { sync(json!({ "collections": chunk }))?; }
    for chunk in member_rows.chunks(1000) { sync(json!({ "members": chunk }))?; }

    let state = json!({ "url": base_url, "photos": saved, "cols": ids.keys().collect::<Vec<_>>(),
        "members": members.iter().map(|(c, p)| format!("{c}|{p}")).collect::<Vec<_>>() });
    conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('cloud_base',?1)", [state.to_string()]).map_err(err)?;
    export_json()?;
    let tail = if errors.is_empty() { String::new() } else { format!(", {} hiba, első: {}", errors.len(), errors[0]) };
    Ok(format!("Felhőszinkron kész: {} feltöltve, {} levéve, {} kép fent{}", sent, removed, rows.len(), tail))
}
