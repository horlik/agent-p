# Agent P - fejlesztési prototípus

Ez egy **első, nem tesztelt Tauri 2 forráskód-prototípus**, nem Windows telepítő és nem a teljes korábbi repó átdolgozott másolata.

## Jelenleg megírt funkciók
- Helyi SQLite adatbázis a felhasználó alkalmazásadat-mappájában.
- Kézi, rekurzív mappavizsgálat JPG/PNG/WebP fájlokra.
- SHA-256 alapú módosításfelismerés azonos fájlútvonalon.
- 400/1600/2560 pixeles JPEG nézőképek a külön alkalmazásadat-mappában.
- Csillagozás, szöveges kulcsszavak, egyszerű kollekciótagság.
- Forrásfájlok csak olvasása.

## Ismert hiányok
- A nézőképek megjelenítése még nincs bekötve a felületbe.
- A forrásmappa választása jelenleg útvonal beírásával történik; natív mappaválasztó szükséges.
- Nincs EXIF-import, színprofil/EXIF-orientáció validálás, hiányzó fájl állapot, print export, felhőszinkron vagy konfliktuskezelés.
- A felület a korábbi Astro UI helyett minimális ideiglenes HTML. Integrációja következő lépés.
- Nem futott Rust/Windows fordítás és működési teszt. A forrás ezért további javítást igényelhet.

## Fejlesztői build (Windows)
Telepített Node.js, Rust MSVC toolchain és Tauri 2 Windows build prerequisites mellett: `npm install`, majd `npm run build`. A cél egy NSIS telepítő. Ezt a buildet még nem végeztük el.

## Következő feladat
A prototípust a meglévő PicPocket Astro felületébe és adatmodelljébe integrálni, natív mappaválasztóval, nézőkép megjelenítéssel és Windows build teszttel. A Cloudflare-es éles rendszert nem módosítja.

## Windows telepítő automatikus előállítása GitHubon
A `.github/workflows/windows-installer.yml` Windows GitHub Actions futtatón fordítja a Tauri alkalmazást, és az NSIS EXE-t letölthető build artifactként csatolja. A projektet a GitHub-repó gyökerébe kell tenni (vagy a workflow útvonalait igazítani), majd az Actions / Windows installer / Run workflow menüpontban indítani. Ez **nem** igazolja, hogy a build sikerül; a Windows-fordítás még nem történt meg.
