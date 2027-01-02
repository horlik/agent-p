// Feltöltés a felhőbe. Ebben a lépésben a felhő az asztali program tükre: ami itt nincs ☁ alatt, onnan lekerül.
use crate::{app_dir, db, err, list_photos};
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

#[tauri::command(async)]
pub fn cloud_sync() -> Result<String, String> {
    let conn = db()?;
    let base = setting(&conn, "cloud_url")?;
    let auth = format!("Bearer {}", setting(&conn, "cloud_token")?);
    let sync = |body: Value| -> Result<Value, String> {
        ureq::post(&format!("{}/api/sync", base)).set("Authorization", &auth).send_json(body).map_err(err)?.into_json().map_err(err)
    };
    let remote = sync(json!({}))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(err)?.as_millis() as u64;
    let list = |key: &str| remote[key].as_array().cloned().unwrap_or_default();
    let text = |v: &Value, key: &str| v[key].as_str().unwrap_or_default().to_string();

    conn.execute("UPDATE collections SET uid=lower(hex(randomblob(16))) WHERE uid IS NULL", []).map_err(err)?;
    let cols: Vec<(String, String)> = pairs(&conn, "SELECT uid,name FROM collections WHERE cloud=1")?;
    let members: Vec<(String, String)> = pairs(&conn, "SELECT c.uid,cp.photo_id FROM collection_photos cp JOIN collections c ON c.id=cp.collection_id WHERE c.cloud=1")?;
    let wanted: HashSet<&str> = members.iter().map(|m| m.1.as_str()).collect();
    let hashes: HashMap<String, String> = pairs::<String, String>(&conn, "SELECT id,hash FROM photos")?.into_iter().collect();
    let uploaded: HashMap<String, String> = pairs::<String, String>(&conn, "SELECT id,hash FROM uploaded")?.into_iter().collect();
    let online: HashSet<String> = list("photos").iter().map(|p| text(p, "id")).collect();

    let (mut sent, mut removed, mut errors) = (0, 0, vec![]);
    let mut rows = vec![];
    for p in list_photos()?.into_iter().filter(|p| wanted.contains(p.id.as_str())) {
        let hash = hashes.get(&p.id).cloned().unwrap_or_default();
        if !online.contains(&p.id) || uploaded.get(&p.id) != Some(&hash) {
            let upload = || -> Result<(), String> {
                for kind in ["thumb", "preview"] {
                    let bytes = fs::read(app_dir()?.join("previews").join(format!("{}-{}.jpg", p.id, kind))).map_err(err)?;
                    ureq::put(&format!("{}/api/photos/{}/{}", base, p.id, kind)).set("Authorization", &auth).send_bytes(&bytes).map_err(err)?;
                }
                Ok(())
            };
            if let Err(e) = upload() { errors.push(format!("{}: {}", p.path, e)); continue; }
            conn.execute("INSERT OR REPLACE INTO uploaded(id,hash) VALUES(?1,?2)", params![p.id, hash]).map_err(err)?;
            sent += 1;
        }
        let name = p.path.rsplit(['\\', '/']).next().unwrap_or_default().to_string();
        rows.push(json!({ "id": p.id, "name": name, "taken": p.taken, "title": p.title, "title_t": now, "tags": p.tags, "tags_t": now,
            "rating": p.rating, "rating_t": now, "flag_status": p.flag_status, "flag_status_t": now, "color_label": p.color_label, "color_label_t": now }));
    }
    for id in online.iter().filter(|id| !wanted.contains(id.as_str())) {
        ureq::delete(&format!("{}/api/photos/{}", base, id)).set("Authorization", &auth).call().map_err(err)?;
        conn.execute("DELETE FROM uploaded WHERE id=?1", [id]).map_err(err)?;
        removed += 1;
    }

    let mut col_rows: Vec<Value> = cols.iter().map(|(uid, name)| json!({ "uid": uid, "name": name, "name_t": now, "deleted": 0, "deleted_t": now })).collect();
    for c in list("collections") {
        let uid = text(&c, "uid");
        if !cols.iter().any(|x| x.0 == uid) { col_rows.push(json!({ "uid": uid, "deleted": 1, "deleted_t": now })); }
    }
    let local: HashSet<(String, String)> = members.iter().cloned().collect();
    let mut member_rows: Vec<Value> = members.iter().map(|(c, p)| json!({ "collection_uid": c, "photo_id": p, "present": 1, "present_t": now })).collect();
    for m in list("members") {
        let key = (text(&m, "collection_uid"), text(&m, "photo_id"));
        if !local.contains(&key) && wanted.contains(key.1.as_str()) { member_rows.push(json!({ "collection_uid": key.0, "photo_id": key.1, "present": 0, "present_t": now })); }
    }
    for chunk in rows.chunks(500) { sync(json!({ "photos": chunk }))?; }
    sync(json!({ "collections": col_rows }))?;
    for chunk in member_rows.chunks(1000) { sync(json!({ "members": chunk }))?; }

    let tail = if errors.is_empty() { String::new() } else { format!(", {} hiba, első: {}", errors.len(), errors[0]) };
    Ok(format!("Felhő kész: {} feltöltve, {} levéve, {} kép fent{}", sent, removed, rows.len(), tail))
}
