use rusqlite::{params, Connection};
use base64::Engine;
use serde::Serialize;
use sha2::{Digest, Sha256};
mod cloud;
use image::ImageDecoder;
use std::{fs, path::{Path, PathBuf}};
use walkdir::WalkDir;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanResult { added: usize, updated: usize, unchanged: usize, missing: usize, errors: Vec<String> }
#[derive(Serialize)]
struct Photo { taken: String, title: String, missing: bool, id: String, path: String, flag_status: String, color_label: String, rating: i64, tags: String, collection_count: i64, collection_ids: Vec<i64> }

fn app_dir() -> Result<PathBuf, String> {
    let dir = match std::env::var_os("SystemDrive") {
        Some(drive) => PathBuf::from(format!("{}\\AgentP", drive.to_string_lossy())),
        None => PathBuf::from(std::env::var_os("HOME").ok_or("Nem található alkalmazásadat-mappa")?).join("AgentP"),
    };
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Egyszeri átköltöztetés a régi helyről; a régi mappa megmarad
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let old = PathBuf::from(local).join("AgentP");
        if !dir.join("catalog.sqlite").exists() && old.join("catalog.sqlite").exists() {
            fs::create_dir_all(dir.join("previews")).map_err(|e| e.to_string())?;
            if let Ok(entries) = fs::read_dir(old.join("previews")) {
                for f in entries.flatten() { fs::copy(f.path(), dir.join("previews").join(f.file_name())).map_err(|e| e.to_string())?; }
            }
            // az adatbázis utoljára: megszakadás esetén a másolás újraindul
            fs::copy(old.join("catalog.sqlite"), dir.join("catalog.sqlite")).map_err(|e| e.to_string())?;
        }
    }
    Ok(dir)
}
// Olvasható másolat; a mester az SQLite, ezt a program nem olvassa vissza
fn export_json() -> Result<(), String> {
    let data = serde_json::json!({ "photos": list_photos()?, "collections": list_collections()? });
    let out = app_dir()?.join("catalog.json");
    let temp = out.with_extension("json.tmp");
    fs::write(&temp, serde_json::to_vec_pretty(&data).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    fs::rename(temp, out).map_err(|e| e.to_string())
}
fn db() -> Result<Connection, String> {
    let conn = Connection::open(app_dir()?.join("catalog.sqlite")).map_err(|e| e.to_string())?;
    conn.execute_batch("PRAGMA foreign_keys=ON;
      CREATE TABLE IF NOT EXISTS photos (id TEXT PRIMARY KEY, path TEXT NOT NULL UNIQUE, hash TEXT NOT NULL, rating INTEGER NOT NULL DEFAULT 0 CHECK(rating BETWEEN 0 AND 5), tags TEXT NOT NULL DEFAULT '');
      CREATE TABLE IF NOT EXISTS collections (id INTEGER PRIMARY KEY, name TEXT NOT NULL UNIQUE);
      CREATE TABLE IF NOT EXISTS collection_photos (collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE, photo_id TEXT NOT NULL REFERENCES photos(id) ON DELETE CASCADE, PRIMARY KEY(collection_id,photo_id));")
      .map_err(|e| e.to_string())?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e|e.to_string())?;
    if version < 2 {
        let backup = app_dir()?.join("catalog-before-v2.sqlite");
        if !backup.exists() {
            let source=app_dir()?.join("catalog.sqlite");
            fs::copy(source,backup).map_err(|e|e.to_string())?;
        }
        conn.execute_batch("BEGIN;
          CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
          CREATE TABLE IF NOT EXISTS photo_variants (photo_id TEXT NOT NULL REFERENCES photos(id) ON DELETE CASCADE, kind TEXT NOT NULL, file_path TEXT NOT NULL, PRIMARY KEY(photo_id,kind));
          CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(2);
          PRAGMA user_version=2;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 3 {
        let backup = app_dir()?.join("catalog-before-v3.sqlite");
        if !backup.exists() { fs::copy(app_dir()?.join("catalog.sqlite"), backup).map_err(|e|e.to_string())?; }
        // hash='' : a következő beolvasás újragenerálja a nézőképeket a helyes tájolással
        conn.execute_batch("BEGIN;
          ALTER TABLE photos ADD COLUMN flag_status TEXT NOT NULL DEFAULT 'none' CHECK (flag_status IN ('none','picked','rejected'));
          ALTER TABLE photos ADD COLUMN color_label TEXT NOT NULL DEFAULT 'none' CHECK (color_label IN ('none','red','yellow','green','blue','purple'));
          UPDATE photos SET hash='';
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(3);
          PRAGMA user_version=3;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 4 {
        conn.execute_batch("BEGIN;
          CREATE TABLE IF NOT EXISTS sources (path TEXT PRIMARY KEY, excluded TEXT NOT NULL DEFAULT '', min_px INTEGER NOT NULL DEFAULT 1000);
          CREATE TABLE IF NOT EXISTS ignored (path TEXT PRIMARY KEY);
          ALTER TABLE photos ADD COLUMN missing INTEGER NOT NULL DEFAULT 0;
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(4);
          PRAGMA user_version=4;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 5 {
        conn.execute_batch("BEGIN;
          ALTER TABLE photos ADD COLUMN title TEXT NOT NULL DEFAULT '';
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(5);
          PRAGMA user_version=5;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 6 {
        conn.execute_batch("BEGIN;
          ALTER TABLE photos ADD COLUMN taken TEXT;
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(6);
          PRAGMA user_version=6;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 7 {
        conn.execute_batch("BEGIN;
          ALTER TABLE collections ADD COLUMN uid TEXT;
          ALTER TABLE collections ADD COLUMN cloud INTEGER NOT NULL DEFAULT 0;
          CREATE TABLE IF NOT EXISTS uploaded (id TEXT PRIMARY KEY, hash TEXT NOT NULL);
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(7);
          PRAGMA user_version=7;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 8 {
        conn.execute_batch("BEGIN;
          CREATE TABLE edits (id TEXT NOT NULL, field TEXT NOT NULL, t INTEGER NOT NULL, PRIMARY KEY(id,field));
          CREATE TRIGGER edit_title AFTER UPDATE OF title ON photos WHEN OLD.title IS NOT NEW.title BEGIN INSERT OR REPLACE INTO edits VALUES(NEW.id,'title',CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
          CREATE TRIGGER edit_tags AFTER UPDATE OF tags ON photos WHEN OLD.tags IS NOT NEW.tags BEGIN INSERT OR REPLACE INTO edits VALUES(NEW.id,'tags',CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
          CREATE TRIGGER edit_rating AFTER UPDATE OF rating ON photos WHEN OLD.rating IS NOT NEW.rating BEGIN INSERT OR REPLACE INTO edits VALUES(NEW.id,'rating',CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
          CREATE TRIGGER edit_flag_status AFTER UPDATE OF flag_status ON photos WHEN OLD.flag_status IS NOT NEW.flag_status BEGIN INSERT OR REPLACE INTO edits VALUES(NEW.id,'flag_status',CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
          CREATE TRIGGER edit_color_label AFTER UPDATE OF color_label ON photos WHEN OLD.color_label IS NOT NEW.color_label BEGIN INSERT OR REPLACE INTO edits VALUES(NEW.id,'color_label',CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)); END;
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(8);
          PRAGMA user_version=8;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    if version < 9 {
        conn.execute_batch("BEGIN;
          ALTER TABLE collection_photos ADD COLUMN position INTEGER NOT NULL DEFAULT 0;
          INSERT OR IGNORE INTO schema_migrations(version) VALUES(9);
          PRAGMA user_version=9;
          COMMIT;").map_err(|e|e.to_string())?;
    }
    Ok(conn)
}
fn hash(bytes: &[u8]) -> String { hex::encode(Sha256::digest(bytes)) }
fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp")).unwrap_or(false)
}
fn err<E: std::fmt::Display>(e: E) -> String { e.to_string() }
fn blocked(p: &Path) -> bool {
    let low = |v: &Path| v.to_string_lossy().to_lowercase();
    p.components().any(|c| matches!(low(c.as_os_str().as_ref()).as_str(), "appdata" | "$recycle.bin"))
        || ["SystemRoot","ProgramFiles","ProgramFiles(x86)","ProgramData"].iter().filter_map(std::env::var_os)
            .any(|v| Path::new(&low(p)).starts_with(low(Path::new(&v))))
}
fn check_root(folder: &str) -> Result<PathBuf, String> {
    let root: PathBuf = Path::new(folder.trim()).components().collect();
    if !root.is_absolute() || !root.is_dir() { return Err("Nem létező mappa (teljes útvonalat adj meg)".into()); }
    if root.parent().is_none() || root.components().any(|c| c == std::path::Component::ParentDir) || blocked(&root) || root.starts_with(app_dir()?) {
        return Err("Meghajtó gyökere, rendszermappa vagy az Agent P mappája nem vehető fel".into());
    }
    Ok(root)
}
fn images(root: &Path, excluded: &[String]) -> Result<Vec<PathBuf>, String> {
    let data = app_dir()?;
    Ok(WalkDir::new(root).follow_links(false).into_iter()
        .filter_entry(|e| !blocked(e.path()) && !e.path().starts_with(&data))
        .filter_map(Result::ok).filter(|e| e.file_type().is_file() && is_image(e.path())).map(|e| e.into_path())
        .filter(|p| !p.parent().is_some_and(|d| excluded.iter().any(|x| d == Path::new(x) || (Path::new(x) != root && d.starts_with(x)))))
        .collect())
}
fn big_enough(p: &Path, min: u32) -> bool { image::image_dimensions(p).map(|(w,h)| w.max(h) >= min).unwrap_or(true) }
#[tauri::command(async)]
fn preview_folder(folder: String, min_px: u32) -> Result<Vec<(String, usize)>, String> {
    let mut dirs = std::collections::BTreeMap::new();
    for p in images(&check_root(&folder)?, &[])? {
        if big_enough(&p, min_px) { if let Some(d) = p.parent() { *dirs.entry(d.to_string_lossy().to_string()).or_insert(0) += 1; } }
    }
    Ok(dirs.into_iter().collect())
}
#[tauri::command]
fn add_source(folder: String, excluded: Vec<String>, min_px: u32) -> Result<(), String> {
    let root = check_root(&folder)?.to_string_lossy().to_string();
    db()?.execute("INSERT INTO sources(path,excluded,min_px) VALUES(?1,?2,?3) ON CONFLICT(path) DO UPDATE SET excluded=excluded.excluded,min_px=excluded.min_px", params![root, excluded.join("\n"), min_px]).map_err(err)?;
    Ok(())
}
fn sources() -> Result<Vec<(String,String,u32)>, String> {
    let conn = db()?;
    let mut s = conn.prepare("SELECT path,excluded,min_px FROM sources ORDER BY path").map_err(err)?;
    let rows = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map_err(err)?.collect::<Result<Vec<_>,_>>().map_err(err)?;
    Ok(rows)
}
#[tauri::command]
fn list_sources() -> Result<Vec<String>, String> { Ok(sources()?.into_iter().map(|s| s.0).collect()) }
fn delete_photo(conn: &Connection, id: &str) -> Result<(), String> {
    conn.execute("DELETE FROM photos WHERE id=?1", [id]).map_err(err)?;
    for k in ["thumb","preview","large"] { let _ = fs::remove_file(app_dir()?.join("previews").join(format!("{}-{}.jpg",id,k))); }
    Ok(())
}
#[tauri::command(async)]
fn remove_photos(ids: Vec<String>, ignore: bool) -> Result<(), String> {
    let conn = db()?;
    for id in ids {
        if ignore { conn.execute("INSERT OR IGNORE INTO ignored(path) SELECT path FROM photos WHERE id=?1", [&id]).map_err(err)?; }
        delete_photo(&conn, &id)?;
    }
    export_json()
}
#[tauri::command(async)]
fn remove_source(folder: String) -> Result<(), String> {
    let conn = db()?;
    conn.execute("DELETE FROM sources WHERE path=?1", [&folder]).map_err(err)?;
    let others = list_sources()?;
    let gone = |p: &str| Path::new(p).starts_with(&folder) && !others.iter().any(|o| Path::new(p).starts_with(o));
    for photo in list_photos()? { if gone(&photo.path) { delete_photo(&conn, &photo.id)?; } }
    let ignored: Vec<String> = { let mut s = conn.prepare("SELECT path FROM ignored").map_err(err)?;
        let v = s.query_map([], |r| r.get(0)).map_err(err)?.collect::<Result<Vec<_>,_>>().map_err(err)?; v };
    for p in ignored { if gone(&p) { conn.execute("DELETE FROM ignored WHERE path=?1", [p]).map_err(err)?; } }
    export_json()
}
#[tauri::command(async)]
fn sync_sources(app: tauri::AppHandle) -> Result<ScanResult, String> {
    let conn = db()?;
    let previews = app_dir()?.join("previews");
    fs::create_dir_all(&previews).map_err(err)?;
    let mut result = ScanResult { added:0, updated:0, unchanged:0, missing:0, errors:vec![] };
    let mut jobs = vec![];
    progress(&app, "Mappák átnézése", 0, 0);
    for (folder, excluded, min_px) in sources()? {
        let root = PathBuf::from(&folder);
        if !root.is_dir() { result.errors.push(format!("Nem elérhető: {}", folder)); continue; }
        let excluded: Vec<String> = excluded.lines().map(String::from).collect();
        jobs.extend(images(&root, &excluded)?.into_iter().map(|p| (p, min_px)));
    }
    let total = jobs.len();
    for (i, (path, min_px)) in jobs.iter().enumerate() {
            progress(&app, "Beolvasás", i + 1, total);
            let (path, min_px) = (path.as_path(), *min_px);
            let process = (|| -> Result<(), String> {
                let name = path.to_string_lossy().to_string();
                if conn.query_row("SELECT 1 FROM ignored WHERE path=?1", [&name], |_| Ok(())).optional().map_err(err)?.is_some() { return Ok(()); }
                let previous: Option<(String,String)> = conn.query_row("SELECT id,hash FROM photos WHERE path=?1", [&name], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(err)?;
                if previous.is_none() && !big_enough(path, min_px) { return Ok(()); }
                let bytes = fs::read(path).map_err(err)?;
                let digest = hash(&bytes);
            if previous.as_ref().is_some_and(|(id,h)| h == &digest && ["thumb","preview","large"].iter().all(|k| previews.join(format!("{}-{}.jpg",id,k)).is_file())) { result.unchanged+=1; return Ok(()); }
            let id = previous.as_ref().map(|(id,_)| id.clone()).unwrap_or_else(|| hash(name.as_bytes()));
            let mut decoder = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format().map_err(|e| e.to_string())?.into_decoder().map_err(|e| e.to_string())?;
            let orientation = decoder.orientation().map_err(|e| e.to_string())?;
            let mut img = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
            img.apply_orientation(orientation);
            for (label, size) in [("thumb",400),("preview",1600),("large",2560)] {
                let output = previews.join(format!("{}-{}.jpg",id,label));
                let temp = output.with_extension("tmp");
                img.thumbnail(size,size).to_rgb8().save_with_format(&temp,image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
                fs::rename(&temp,&output).map_err(|e| e.to_string())?;
            }
            conn.execute("INSERT INTO photos(id,path,hash) VALUES(?1,?2,?3) ON CONFLICT(path) DO UPDATE SET hash=excluded.hash",params![id,name,digest]).map_err(|e| e.to_string())?;
            if previous.is_some() {result.updated+=1;} else {result.added+=1;}
            Ok(())
            })();
            if let Err(e) = process { result.errors.push(format!("{}: {}", path.display(), e)); }
    }
    progress(&app, "Ellenőrzés", 0, 0);
    for photo in list_photos()? {
        let gone = !Path::new(&photo.path).is_file();
        if gone { result.missing += 1; }
        conn.execute("UPDATE photos SET missing=?1 WHERE id=?2", params![gone, photo.id]).map_err(err)?;
        let unread = conn.query_row("SELECT taken IS NULL FROM photos WHERE id=?1", [&photo.id], |r| r.get::<_, bool>(0)).map_err(err)?;
        if unread && !gone { conn.execute("UPDATE photos SET taken=?1 WHERE id=?2", params![taken_of(&photo.path), photo.id]).map_err(err)?; }
    }
    export_json()?;
    Ok(result)
}
#[tauri::command]
fn delete_collection(collection_id: i64) -> Result<(), String> {
    let conn = db()?;
    conn.execute("DELETE FROM collection_photos WHERE collection_id=?1", [collection_id]).map_err(err)?;
    conn.execute("DELETE FROM collections WHERE id=?1", [collection_id]).map_err(err)?;
    export_json()
}
#[tauri::command(async)]
fn unassign_collection(photo_ids: Vec<String>, collection_id: i64) -> Result<(), String> {
    let conn = db()?;
    for id in photo_ids { conn.execute("DELETE FROM collection_photos WHERE collection_id=?1 AND photo_id=?2", params![collection_id, id]).map_err(err)?; }
    export_json()
}
#[tauri::command(async)]
fn maintenance() -> Result<String, String> {
    let conn = db()?;
    let ids: std::collections::HashSet<String> = list_photos()?.into_iter().map(|p| p.id).collect();
    let mut removed = 0;
    for f in fs::read_dir(app_dir()?.join("previews")).map_err(err)?.flatten() {
        let name = f.file_name().to_string_lossy().to_string();
        if f.path().is_file() && !name.rsplit_once('-').is_some_and(|(id,_)| ids.contains(id)) { fs::remove_file(f.path()).map_err(err)?; removed += 1; }
    }
    conn.execute_batch("VACUUM").map_err(err)?;
    export_json()?;
    Ok(format!("Kész: {} gazdátlan nézőkép törölve, az adatbázis tömörítve", removed))
}
#[tauri::command]
fn set_title(id: String, title: String) -> Result<(), String> {
    db()?.execute("UPDATE photos SET title=?1 WHERE id=?2", params![title.trim(), id]).map_err(err)?;
    export_json()
}
#[tauri::command(async)]
fn photo_exif(id: String) -> Result<Vec<(String, String)>, String> {
    use exif::{In, Tag};
    let path: String = db()?.query_row("SELECT path FROM photos WHERE id=?1", [id], |r| r.get(0)).map_err(err)?;
    let mut out = vec![];
    if let Ok((w, h)) = image::image_dimensions(&path) { out.push(("Méret".to_string(), format!("{} × {}", w, h))); }
    let file = fs::File::open(&path).map_err(err)?;
    out.push(("Fájlméret".to_string(), format!("{:.1} MB", file.metadata().map_err(err)?.len() as f64 / 1_048_576.0)));
    if let Ok(data) = exif::Reader::new().read_from_container(&mut std::io::BufReader::new(file)) {
        for (label, tag) in [("Készült", Tag::DateTimeOriginal), ("Gép", Tag::Model), ("Objektív", Tag::LensModel), ("Záridő", Tag::ExposureTime), ("Rekesz", Tag::FNumber), ("ISO", Tag::PhotographicSensitivity), ("Gyújtótáv", Tag::FocalLength), ("Expozíció-korr.", Tag::ExposureBiasValue)] {
            if let Some(f) = data.get_field(tag, In::PRIMARY) {
                out.push((label.to_string(), f.display_value().with_unit(&data).to_string().trim_matches('"').to_string()));
            }
        }
    }
    Ok(out)
}
fn taken_of(path: &str) -> String {
    fs::File::open(path).ok()
        .and_then(|f| exif::Reader::new().read_from_container(&mut std::io::BufReader::new(f)).ok())
        .and_then(|d| d.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY).map(|f| f.display_value().to_string()))
        .unwrap_or_default()
}
#[tauri::command]
fn reveal_photo(id: String) -> Result<(), String> {
    let path: String = db()?.query_row("SELECT path FROM photos WHERE id=?1", [id], |r| r.get(0)).map_err(err)?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path)).spawn().map_err(err)?;
    }
    #[cfg(not(windows))]
    let _ = path;
    Ok(())
}
// A felület folyamatjelzőjének; total == 0: ismeretlen hosszúságú lépés
fn progress(app: &tauri::AppHandle, label: &str, done: usize, total: usize) {
    use tauri::Emitter;
    let _ = app.emit("progress", (label, done, total));
}
#[tauri::command]
fn collection_orders() -> Result<Vec<(i64, String)>, String> {
    let conn = db()?;
    let mut s = conn.prepare("SELECT collection_id,photo_id FROM collection_photos WHERE position>0 ORDER BY collection_id,position").map_err(err)?;
    let v = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(err)?.collect::<Result<Vec<_>, _>>().map_err(err)?;
    Ok(v)
}
#[tauri::command(async)]
fn set_order(collection_id: i64, photo_ids: Vec<String>) -> Result<(), String> {
    let mut conn = db()?;
    let tx = conn.transaction().map_err(err)?;
    for (i, id) in photo_ids.iter().enumerate() {
        tx.execute("UPDATE collection_photos SET position=?1 WHERE collection_id=?2 AND photo_id=?3", params![i as i64 + 1, collection_id, id]).map_err(err)?;
    }
    tx.commit().map_err(err)
}
use rusqlite::OptionalExtension;
#[tauri::command]
fn list_photos() -> Result<Vec<Photo>, String> {
    let conn=db()?;
    let mut stmt=conn.prepare("SELECT p.id,p.path,p.rating,p.tags,COUNT(cp.collection_id), COALESCE(GROUP_CONCAT(cp.collection_id),''),p.flag_status,p.color_label,p.missing,p.title,COALESCE(p.taken,'') FROM photos p LEFT JOIN collection_photos cp ON cp.photo_id=p.id GROUP BY p.id ORDER BY p.path").map_err(|e|e.to_string())?;
    let rows=stmt.query_map([],|r| Ok(Photo{taken:r.get(10)?,title:r.get(9)?,missing:r.get(8)?,flag_status:r.get(6)?,color_label:r.get(7)?,id:r.get(0)?,path:r.get(1)?,rating:r.get(2)?,tags:r.get(3)?,collection_count:r.get(4)?,collection_ids:{ let ids:String=r.get(5)?; ids.split(',').filter_map(|v|v.parse::<i64>().ok()).collect() }})).map_err(|e|e.to_string())?;
    let result=rows.collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?;
    Ok(result)
}
#[tauri::command]
fn update_photo(id:String,rating:i64,tags:String,flag_status:String,color_label:String)->Result<(),String>{
    if !(0..=5).contains(&rating) {return Err("Az értékelés 0–5 lehet".into());}
    db()?.execute("UPDATE photos SET rating=?1,tags=?2,flag_status=?3,color_label=?4 WHERE id=?5",params![rating,tags,flag_status,color_label,id]).map_err(|e|e.to_string())?;
    export_json()?;
    Ok(())
}
#[tauri::command]
fn add_collection(name:String)->Result<(),String>{
    if name.trim().is_empty() {return Err("Hiányzó kollekciónév".into());}
    db()?.execute("INSERT INTO collections(name) VALUES(?1)",[name.trim()]).map_err(|e|e.to_string())?; export_json()
}
#[tauri::command]
fn list_collections()->Result<Vec<(i64,String)>,String>{
    let conn=db()?; let mut s=conn.prepare("SELECT id,name FROM collections ORDER BY name").map_err(|e|e.to_string())?;
    let rows=s.query_map([],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|e|e.to_string())?;
    let result=rows.collect::<Result<Vec<_>,_>>().map_err(|e|e.to_string())?;
    Ok(result)
}
#[tauri::command]
fn assign_collection(photo_id:String,collection_id:i64)->Result<(),String>{
    db()?.execute("INSERT OR IGNORE INTO collection_photos(collection_id,photo_id) VALUES(?1,?2)",params![collection_id,photo_id]).map_err(|e|e.to_string())?; export_json()
}
#[tauri::command]
fn photo_thumbnail(id: String, large: bool) -> Result<String, String> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) { return Err("Érvénytelen fotóazonosító".into()); }
    let bytes = fs::read(app_dir()?.join("previews").join(format!("{}-{}.jpg",id,if large {"large"} else {"thumb"}))).map_err(|e|e.to_string())?;
    Ok(format!("data:image/jpeg;base64,{}",base64::engine::general_purpose::STANDARD.encode(bytes)))
}
#[tauri::command]
fn get_setting(key: String) -> Result<Option<String>, String> {
    db()?.query_row("SELECT value FROM settings WHERE key=?1",[key],|r|r.get(0)).optional().map_err(|e|e.to_string())
}
#[tauri::command]
fn set_setting(key: String, value: String) -> Result<(), String> {
    if key != "source_folder" { return Err("Ismeretlen beállítás".into()); }
    db()?.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value]).map_err(|e|e.to_string())?;
    Ok(())
}
pub fn run(){ tauri::Builder::default().invoke_handler(tauri::generate_handler![collection_orders,set_order,cloud::cloud_save,cloud::cloud_url,cloud::cloud_collections,cloud::cloud_toggle,cloud::cloud_sync,reveal_photo,set_title,photo_exif,maintenance,delete_collection,unassign_collection,preview_folder,add_source,list_sources,remove_source,remove_photos,sync_sources,list_photos,update_photo,add_collection,list_collections,assign_collection,photo_thumbnail,get_setting,set_setting]).run(tauri::generate_context!()).expect("Agent P startup failed"); }
