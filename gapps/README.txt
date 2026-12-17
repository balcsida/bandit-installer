Google apps (optional). The ROM is LineageOS alone: Play Store and Google Play services come
from a separate package, which the installer writes right after the ROM, before Android starts
for the first time.

The Full and Clean modes ask. They offer to download

  MindTheGapps-11.0.0-arm-20230922_081034.zip
  https://github.com/MindTheGapps/11.0.0-arm/releases/tag/MindTheGapps-11.0.0-arm-20230922_081034

into this folder (its SHA-256 is in checksums.sha256 next to the installer), and they offer every
zip already here. Another package must be for Android 11 (SDK 30) and 32-bit ARM ("arm", not
"arm64"): both phones are 32-bit. Put its SHA256SUMS next to it when the download page has one.
Or pass --gapps <zip>; --no-gapps installs without and does not ask.

The Update mode does not ask: the Google apps on the phone stay. With a zip here it writes them
again after the ROM.

Le app Google sono facoltative. Le modalità Completa e Pulita chiedono se installarle: scaricano
MindTheGapps in questa cartella, oppure usano lo zip che ci metti tu (Android 11, ARM a 32 bit:
"arm", non "arm64"). L'Aggiornamento non chiede niente: le app Google già sul telefono restano.
