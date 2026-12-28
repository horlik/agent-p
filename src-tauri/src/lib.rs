use rusqlite::{params, Connection};
use base64::Engine;
use serde::Serialize;
use sha2::{Digest, Sha256};
use image::ImageDecoder;
use std::{fs, path::{Path, PathBuf}};
use walkdir::WalkDir;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ScanResult { added: usize, updated: usize, unchanged: usize, errors: Vec<String> }
#[derive(Serialize)]
struct Photo { id: String, path: String, flag_status: String, color_label: String, rating: i64, tags: String, collection_count: i64, collection_ids: Vec<i64> }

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
    Ok(conn)
}
fn hash(bytes: &[u8]) -> String { hex::encode(Sha256::digest(bytes)) }
fn is_image(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).map(|e| matches!(e.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp")).unwrap_or(false)
}
#[tauri::command(async)]
fn scan_folder(folder: String) -> Result<ScanResult, String> {
    let root = PathBuf::from(folder);
    if !root.is_dir() { return Err("Nem létező forrásmappa".into()); }
    let conn = db()?;
    let previews = app_dir()?.join("previews");
    fs::create_dir_all(&previews).map_err(|e| e.to_string())?;
    let mut result = ScanResult { added:0, updated:0, unchanged:0, errors:vec![] };
    for entry in WalkDir::new(&root).follow_links(false).into_iter().filter_map(Result::ok).filter(|e| e.file_type().is_file() && is_image(e.path()) && !e.path().starts_with(&previews)) {
        let path = entry.path();
        let process = (|| -> Result<(), String> {
            let bytes = fs::read(path).map_err(|e| e.to_string())?;
            let digest = hash(&bytes);
            let name = path.to_string_lossy().to_string();
            let previous: Option<(String,String)> = conn.query_row("SELECT id,hash FROM photos WHERE path=?1", [&name], |r| Ok((r.get(0)?,r.get(1)?))).optional().map_err(|e| e.to_string())?;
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
        if let Err(e) = process {result.errors.push(format!("{}: {}",path.display(),e));}
    }
    export_json()?;
    Ok(result)
}
use rusqlite::OptionalExtension;
#[tauri::command]
fn list_photos() -> Result<Vec<Photo>, String> {
    let conn=db()?;
    let mut stmt=conn.prepare("SELECT p.id,p.path,p.rating,p.tags,COUNT(cp.collection_id), COALESCE(GROUP_CONCAT(cp.collection_id),''),p.flag_status,p.color_label FROM photos p LEFT JOIN collection_photos cp ON cp.photo_id=p.id GROUP BY p.id ORDER BY p.path").map_err(|e|e.to_string())?;
    let rows=stmt.query_map([],|r| Ok(Photo{flag_status:r.get(6)?,color_label:r.get(7)?,id:r.get(0)?,path:r.get(1)?,rating:r.get(2)?,tags:r.get(3)?,collection_count:r.get(4)?,collection_ids:{ let ids:String=r.get(5)?; ids.split(',').filter_map(|v|v.parse::<i64>().ok()).collect() }})).map_err(|e|e.to_string())?;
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
pub fn run(){ tauri::Builder::default().invoke_handler(tauri::generate_handler![scan_folder,list_photos,update_photo,add_collection,list_collections,assign_collection,photo_thumbnail,get_setting,set_setting]).run(tauri::generate_context!()).expect("Agent P startup failed"); }
