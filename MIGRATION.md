# Agent P: M1/M2 fejlesztési állapot

- A korábbi Agent P `photos`, `collections`, `collection_photos` táblái megmaradnak.
- `PRAGMA user_version` alapján a 2. sémaverzió `settings`, `photo_variants`, `schema_migrations` táblákat hoz létre.
- Első migráció előtt `catalog-before-v2.sqlite` biztonsági másolat készül az alkalmazásadat-mappába. A jelenlegi SQLite kapcsolaton végzett fájlmásolat éles környezetben további konzisztenciatesztet igényel.
- A forrásmappa beállítása megmarad újraindítás után.
- Új, PicPocket-hangulatú sötét galéria, kollekcióoldalsáv, keresés, fotórészletező.
- A bélyegképek helyi Tauri parancson át jelennek meg.

## Korlátok
A felület nem az eredeti PicPocket Astro fájljainak teljes portja, hanem annak kezelési mintáit követő első integráció. A nagy nézet jelenleg még a 400 px-es bélyegképet használja. A kulcsszavak továbbra is egyetlen szövegmezőben vannak. A natív mappaválasztó, teljes EXIF, kétirányú felhőszinkron és nyomtatási export nincs kész. Windows build/teszt ebben a környezetben nem futott. A meglévő helyi katalógusról készíts külön mentést az első frissítés előtt.
