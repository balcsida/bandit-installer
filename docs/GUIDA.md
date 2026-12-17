# Installer Android per Lumia 1520: guida

[English](GUIDE.md) · [README](../README.md)

Questa guida porta un Lumia 1520 con Windows 10 Mobile (o Windows Phone 8.1) al port non ufficiale
di **LineageOS 18.1** (Android 11), e spiega come reinstallarlo o aggiornarlo in seguito.

> **Lumia 930 (martini, RM-1045), build di prova.** Ogni passo qui sotto è stato eseguito su un RM-1045 vero
> con Windows Phone 8.1, uno alla volta; la modalità Completa resta bloccata finché non gira per intero su un
> 930. Scarica la [ROM](https://github.com/lumia-msm8974/android_device_nokia_martini/releases) con il suo
> `SHA256SUMS` in `rom/`; la [TWRP](https://github.com/lumia-msm8974/android_device_nokia_martini/releases/tag/twrp-martini-20261212)
> la scarica l'installer da solo. Scegli **Lumia 930** nella pagina di installazione (o `--device martini`), poi:
>
> 1. Sblocca il telefono con WPinternals e mettilo in mass storage (*Prima di cominciare*, qui sotto).
> 2. **Strumenti avanzati**: **Backup**, poi **Firmware**, poi **Catena di avvio** (il telefono resta in mass storage).
> 3. Riavvia il telefono: si ferma nel menu fastboot di lk1st. **Strumenti avanzati** → **Verifica lk1st**.
> 4. **Strumenti avanzati** → **Partizioni Android** (fase 2: cancella Windows).
> 5. Modalità **Pulita**: TWRP in RAM, dati formattati, ROM installata. Il primo avvio richiede qualche minuto.
>
> Gli aggiornamenti successivi usano la modalità **Aggiornamento**. L'installer controlla il modello sul
> telefono prima di scrivere qualsiasi cosa. Il resto della guida descrive il Lumia 1520; le schermate sono
> le stesse.

> **Non ufficiale e sperimentale.** L'installazione **Completa** **cancella Windows 10 Mobile e tutto
> quello che c'è sul telefono** (app, foto, file). Per tornare a Windows serve un'immagine FFU di
> Windows scritta con WPinternals o Windows Device Recovery Tool. Fai i backup che l'installer propone
> e conservali.

## Prima di cominciare: sbloccare il bootloader (solo Windows)

**WPinternals è uno strumento separato**, di René Lergner
([github.com/ReneLergner/WPinternals](https://github.com/ReneLergner/WPinternals)). **Non fa parte di
questo installer** e **funziona solo su Windows** (Windows 10 o 11). Serve solo per l'installazione
**Completa**, e prima che l'installer tocchi il telefono:

1. **Sblocca il bootloader** con WPinternals su un PC Windows. È sempre il primo passo, fatto su
   Windows, anche se poi userai l'installer su Linux o macOS. Senza sblocco BootShim non parte e l'installer si
   ferma («manca IS_UNLOCKED»).
2. **Passa in mass storage** con WPinternals (*Switch to Mass Storage Mode*). La modalità mass storage
   si attiva solo da WPinternals, quindi solo da Windows. Il telefono mostra un simbolo USB e le sue
   partizioni compaiono sul PC.

| Usi l'installer su | Procedura |
|---|---|
| Windows | WPinternals: sblocco, poi mass storage; poi avvia l'installer sullo stesso PC. |
| Linux | Sul PC Windows, WPinternals: sblocco, poi mass storage. Sposta il cavo USB sul PC Linux (il telefono resta in mass storage fino al riavvio) e avvia lì l'installer. |
| macOS | Come su Linux: sblocco e mass storage con WPinternals sul PC Windows, poi sposta il cavo USB sul Mac e avvia lì l'installer. |

Se il telefono si riavvia prima che la catena di avvio sia installata (per esempio hai interrotto il
backup e lo hai riavviato), esce dal mass storage: rimettilo in mass storage da WPinternals su Windows e
sposta di nuovo il cavo. Dalla verifica di lk1st in poi l'installer usa solo fastboot e adb, su Windows,
Linux o macOS. **Pulita** e **Aggiornamento** non hanno mai bisogno di WPinternals. WPinternals serve di nuovo
solo per tornare a Windows (scrittura di un FFU dalla modalità flash,
[sezione 13](#13-tornare-a-windows)).

## Indice

1. [Quale modalità?](#1-quale-modalità)
2. [Cosa serve](#2-cosa-serve)
3. [Download](#3-download)
4. [Preparare il PC](#4-preparare-il-pc)
5. [Avviare l'installer](#5-avviare-linstaller)
6. [Installazione completa, passo per passo](#6-installazione-completa-passo-per-passo)
7. [Installazione pulita](#7-installazione-pulita)
8. [Aggiornamento](#8-aggiornamento)
9. [Portare il telefono in lk1st (fastboot)](#9-portare-il-telefono-in-lk1st-fastboot)
10. [Dopo l'installazione](#10-dopo-linstallazione)
11. [Limiti noti](#11-limiti-noti)
12. [Problemi comuni e riavvii continui](#12-problemi-comuni-e-riavvii-continui)
13. [Tornare a Windows](#13-tornare-a-windows)
14. [Strumenti avanzati](#14-strumenti-avanzati)
15. [File e opzioni](#15-file-e-opzioni)

## 1. Quale modalità?

| Il telefono adesso | Modalità | I tuoi dati |
|---|---|---|
| Windows 10 Mobile o 8.1, mai avuto Android | **Completa** | Windows e tutto il contenuto del telefono cancellati |
| Ha già questo Android, vuoi ripartire da zero (o non si avvia più) | **Pulita** | tutti i dati Android cancellati, memoria interna compresa |
| Ha già questo Android, vuoi una build più recente | **Aggiornamento** | conservati |

## 2. Cosa serve

- Un **Nokia Lumia 1520** (RM-937, RM-938, RM-939 o RM-940).
- Per la **Completa**: un **PC Windows 10/11** per lo sblocco con
  [WPinternals](https://github.com/ReneLergner/WPinternals). L'installer funziona su quel PC, su un PC
  **Linux** o su un **Mac** (macOS 12 o successivo, Apple silicon o Intel).
- Un buon cavo USB, collegato direttamente al PC (niente hub). Uno difettoso si nota come «due letture
  diverse» o come telefono che sparisce da adb.
- La batteria **sopra il 50%**: in TWRP la porta USB del PC la carica poco.
- Spazio libero sul PC: circa 1 GB per il backup di base, più la copia compressa dell'intero telefono
  se tieni l'immagine completa (fortemente consigliata prima della Completa: da qualche GB a decine di
  GB), più 600 MB per la ROM.
- Tempo: Completa 45-120 minuti (quasi tutti per il backup completo), Pulita e Aggiornamento 10-15
  minuti.

## 3. Download

| Cosa | Da dove | Dove metterlo |
|---|---|---|
| L'installer: `bandit-installer-<versione>-windows.zip`, `bandit-installer-<versione>-linux.tar.gz` oppure `bandit-installer-<versione>-macos.tar.gz` | [release dell'installer](https://github.com/lumia-msm8974/bandit-installer/releases) | una cartella con abbastanza spazio libero |
| La ROM: `lineage-18.1-AAAAMMGG-UNOFFICIAL-bandit.zip` **e** `SHA256SUMS` | [release di android_device_nokia_bandit](https://github.com/lumia-msm8974/android_device_nokia_bandit/releases) | la cartella `rom` dell'installer |
| La TWRP: `twrp-3.7.0_9-2-bandit.img` (facoltativa: se manca la scarica l'installer) | [release `twrp-bandit-20261212`](https://github.com/lumia-msm8974/android_device_nokia_bandit/releases/tag/twrp-bandit-20261212) | la cartella `twrp` dell'installer |
| Le app Google, se le vuoi: `MindTheGapps-11.0.0-arm-20230922_081034.zip` (facoltativo: lo scarica l'installer quando glielo chiedi) | [MindTheGapps 11.0.0 arm](https://github.com/MindTheGapps/11.0.0-arm/releases/tag/MindTheGapps-11.0.0-arm-20230922_081034) | la cartella `gapps` dell'installer |

Su Windows estrai prima tutto lo zip dell'installer (tasto destro → *Estrai tutto*); non avviarlo
dall'interno dello zip. Tieni **un solo** zip della ROM in `rom` (se ce ne sono di più l'installer
chiede quale).

L'installer controlla lo zip della ROM con `SHA256SUMS` e l'immagine della TWRP con il proprio
`checksums.sha256` **prima di toccare il telefono**: un download danneggiato lo ferma con un messaggio
chiaro.

### App Google (facoltative)

La ROM è solo LineageOS, senza Play Store e Google Play Services. Arrivano da un pacchetto a parte
(«GApps»), che va scritto **subito dopo la ROM, prima che Android parta per la prima volta**. Ci pensa
l'installer:

- **Completa** e **Pulita** chiedono *Installare le app Google?* prima di toccare il telefono. Scegli
  **Scarica e installa MindTheGapps 11.0.0** (circa 185 MB, resta in `gapps` per la volta dopo), uno zip
  che hai messo tu in `gapps`, oppure **Senza app Google**.
- L'**Aggiornamento** non chiede niente: le app Google già sul telefono restano
  ([sezione 8](#8-aggiornamento)).
- Per aggiungere le app Google a un telefono configurato senza, usa la **Pulita**: sopra i dati che ci
  sono già di solito non funzionano.

Un pacchetto diverso da MindTheGapps deve essere per **Android 11** e **ARM a 32 bit** (`arm`, non
`arm64`: il telefono ha un processore a 32 bit); l'installer rifiuta un pacchetto che dichiara altro.
MindTheGapps viene controllato con `checksums.sha256`, un altro pacchetto con il `SHA256SUMS` che ha
accanto, se c'è; se non c'è l'installer mostra il suo SHA-256 e prosegue.

## 4. Preparare il PC

### Windows

1. A Windows serve un driver per il telefono in fastboot e in adb. In Gestione dispositivi il telefono
   deve comparire come *Android Bootloader Interface* in fastboot e *Android ADB Interface* in TWRP. Se
   compare come *Android* con un triangolo giallo, installa **Google, Inc. - Android Bootloader
   Interface** da Windows Update (*Impostazioni → Windows Update → Opzioni avanzate → Aggiornamenti
   facoltativi → Aggiornamenti driver*): quel driver conosce il fastboot di lk1st (USB `18d1:d00d`). Il
   [driver USB di Google](https://developer.android.com/studio/run/win-usb) da scaricare non elenca
   quell'id, quindi *Aggiorna driver → Cerca nel computer* non trova niente nella sua cartella: con quello
   scegli il driver a mano (*Scegli da un elenco → Disco driver → Android Bootloader Interface*).
   L'installer aspetta e prosegue da solo appena fastboot risponde.
2. Per l'installer non serve altro: è un solo programma, con la sua finestra.
3. `fastboot` e `adb` non servono in anticipo: l'installer propone di scaricare i Platform Tools di
   Google nella sua cartella `tools\`.

### Linux

Installa util-linux, il supporto NTFS (per il passo del firmware) e GTK 4 (per la finestra; quasi
tutti i desktop lo hanno già). Il BCD lo modifica l'installer da solo, non serve un pacchetto in più:

```bash
sudo pacman -S util-linux ntfs-3g android-tools gtk4              # Arch
sudo apt install util-linux ntfs-3g adb fastboot libgtk-4-1   # Debian, Ubuntu
sudo dnf install util-linux ntfs-3g android-tools gtk4        # Fedora
```

Senza GTK 4, o senza un desktop (via SSH), l'installer funziona nel terminale, come con `--text`. Se
mancano `adb`/`fastboot` l'installer può scaricare la copia di Google.

### macOS

Non c'è niente da installare: l'installer usa quello che macOS ha già (`diskutil`, il lettore NTFS per
il passo del firmware) e fastboot e adb non hanno bisogno di driver. Se mancano `adb`/`fastboot`
l'installer può scaricare la copia di Google. Anche la finestra fa parte del programma. Serve macOS 12 o
successivo, su Apple silicon o Intel.

- **Scompatta il pacchetto nel Terminale**, non con un doppio clic:

  ```bash
  cd ~/Downloads
  tar -xzf bandit-installer-<versione>-macos.tar.gz
  cd bandit-installer-<versione>
  ```

  Il programma non è firmato da uno sviluppatore registrato presso Apple. macOS marca quello che un
  browser scarica, e quello che il Finder ne estrae, e non avvia un programma non firmato che porta
  quel marchio. `tar` non lascia marchi. Se la cartella è stata scompattata dal Finder o da Safari, il
  launcher si ferma e stampa il comando che toglie il marchio (`xattr -dr com.apple.quarantine
  <cartella>`): eseguilo solo se ti fidi del pacchetto (controllalo con `SHA256SUMS` della release).
- **Senza un desktop** (via SSH) l'installer funziona nel terminale, come con `--text`, e fa le stesse
  cose.
- **Quando il telefono è in mass storage** macOS mostra nel Finder i suoi volumi Windows (MainOS, Data,
  EFIESP…) e può dire che un disco *non è leggibile*: scegli **Ignora**, mai *Inizializza*. Non aprire,
  modificare o espellere quei volumi mentre l'installer lavora.
- La prima volta macOS può chiedere se il Terminale può accedere ai file su un volume rimovibile:
  consenti, altrimenti il passo del firmware non riesce a leggere il telefono.

La versione per macOS è nuova: viene compilata e provata in automatico su un Mac, con un'immagine disco
al posto del telefono e uno script al posto della persona davanti alla finestra, ma **nessuno l'ha
ancora usata con un telefono vero**. Tieni il backup completo.

## 5. Avviare l'installer

| Sistema | Come |
|---|---|
| Windows | doppio clic su `bandit-installer.exe` (o `installer.bat`) e accetta la richiesta di amministratore |
| Linux | `./installer.sh` in un terminale; chiede la password con `sudo` |
| macOS | `./installer.sh` nel Terminale, dalla cartella scompattata; chiede la password con `sudo` |

I permessi di amministratore (root) servono per leggere e scrivere il disco del telefono in mass
storage (Completa). Pulita e Aggiornamento usano solo adb e fastboot: per loro basta `--no-elevate`.

La finestra mostra:

- a sinistra, lo **stato del telefono** (non collegato, mass storage, fastboot, recovery…); un clic
  avvia la diagnostica;
- **Installa**, con le tre modalità, l'avanzamento dell'installazione completa e i requisiti (adb,
  fastboot, TWRP, ROM);
- **Strumenti avanzati**, con ogni passo da solo;
- **Impostazioni**, per lingua (inglese o italiano) e cartella dati.

Chiudere la finestra, o **Impostazioni → Esci**, chiude l'installer; a un'operazione in corso viene
prima chiesto di fermarsi, come con il pulsante **Interrompi**. Nell'interfaccia da terminale
(`--text`) l'installer fa le stesse domande come testo.

Quando l'installer chiede di **scrivere una parola** (`INSTALLA`, `CANCELLA WINDOWS`, `CANCELLA`,
`AGGIORNA`; in inglese `INSTALL`, `ERASE WINDOWS`, `ERASE`, `UPDATE`), sta per scrivere sul telefono.
Qualunque altra risposta lo ferma senza scrivere niente.

## 6. Installazione completa, passo per passo

**Prima di cominciare:** Windows e tutto il contenuto del telefono verranno cancellati. Copia prima
foto e file dal telefono.

### 6.1 Preparazione: sbloccare il telefono e metterlo in mass storage

Questa è la **preparazione**, fatta con **WPinternals su Windows**, fuori da questo installer: ogni
modalità parte da un telefono già sbloccato (vedi
[Prima di cominciare](#prima-di-cominciare-sbloccare-il-bootloader-solo-windows)).

1. Segui le istruzioni di WPinternals per **sbloccare il bootloader**.
2. In WPinternals scegli **Switch to Mass Storage Mode**. Il telefono mostra un simbolo USB e le sue
   partizioni compaiono sul PC.
3. Installer su Linux o macOS: ora sposta il cavo USB su quel computer. Il telefono resta in mass
   storage fino al riavvio.

L'installer non usa mai WPinternals. La modalità Completa controlla lo sblocco (la partizione
`IS_UNLOCKED` che WPinternals aggiunge) prima di ogni altra cosa e si ferma subito, senza scrivere
nulla, se manca.

### 6.2 Avvio

Metti lo zip della ROM e `SHA256SUMS` in `rom`, avvia l'installer e premi **Inizia** su **Installazione
completa** (oppure `--mode full`). L'installer:

1. propone i Platform Tools se mancano `adb` o `fastboot`, o se sono più vecchi di adb 1.0.39 (la TWRP chiude la shell dei vecchi adb con "uid error: closed");
2. controlla l'immagine della TWRP (se manca propone di scaricarla) e lo zip della ROM;
3. chiede se installare le app Google ([sezione 3](#app-google-facoltative)) e controlla il pacchetto.

### 6.3 Backup

Trova il disco del telefono dalla tabella delle partizioni e chiede se fare anche l'**immagine completa
compressa**. **Rispondi sì**: è l'unica copia esatta di Windows. Poi salva la tabella delle partizioni,
ogni partizione sotto i 512 MiB (letta **due volte** e confrontata), l'immagine completa e un elenco
`SHA256SUMS`. Con l'immagine completa servono 20-60 minuti.

Il backup contiene dati personali e del modem (DPP, MODEM_FS*): conservalo e non pubblicarlo mai.

### 6.4 Firmware da Windows

Copia dalle partizioni di Windows il firmware, le calibrazioni audio e Wi-Fi, le tabelle ACPI e il
registro, come riferimento e per lo sviluppo. Sono file Nokia/Microsoft: restano sul tuo PC. (La ROM
porta il proprio firmware.)

### 6.5 Catena di avvio

1. Mostra la configurazione di avvio attuale (BCD) e le **opzioni di avvio**: nella Completa Android è
   il sistema predefinito e l'unico, perché Windows sta per essere cancellato. Puoi impostare
   un'**attesa del menu** (0 = nessun menu).
2. Fa il backup di EFIESP (file e immagine grezza), scrive il nuovo BCD accanto al backup, lo rilegge e
   lo verifica.
3. Scrivi **INSTALLA**; scrive BootShim, lk1st e il BCD su EFIESP e confronta ogni file.

**Il volume su all'accensione apre sempre la modalità flash**: è la via del ritorno con WPinternals, e
l'installer rifiuta qualunque configurazione che la cambierebbe.

### 6.6 Riavvio e verifica di lk1st

Riavvia il telefono: esci dalla modalità mass storage in WPinternals, oppure tieni premuti
**accensione + volume giù** per circa 10 secondi finché vibra. Compare il testo di BootShim, poi sullo
schermo il menu fastboot di lk1st (avvio normale, recovery, bootloader, spegnimento: tasti volume per
spostarsi, accensione per scegliere). Con il vecchio lk1st del 1520 (`base-0ff`, la scelta di ripiego)
lo schermo resta invece fermo, ed è normale. L'installer aspetta fastboot e salva `fastboot getvar all` e
il log di lk1st.

### 6.7 Partizioni Android (fase 2)

1. La TWRP viene avviata **in RAM** con `fastboot boot` (non viene scritta sul telefono). Aspetta la
   schermata della TWRP; l'installer aspetta adb.
2. Controlla che adb sia root, che ci siano gli strumenti necessari e che niente della memoria del
   telefono sia montato.
3. Calcola la nuova tabella delle partizioni e la mostra: MMOS, MainOS e Data spariscono; al loro posto,
   subito dopo EFIESP, aboot, boot, recovery, misc, modem, cache, persist, persistent, fsc, fsg,
   metadata, ssd, modemst1, modemst2, vendor, system e userdata. Tutte le altre partizioni restano come
   sono.
4. Controlla che lk1st sia su EFIESP e sia la voce di avvio predefinita.
5. Copia le **11 partizioni di provisioning** (DPP, MODEM_FS1, MODEM_FS2, MODEM_FSC, MODEM_FSG, SSD, DDR,
   DBI, UEFI_BS_NV, UEFI_RT_NV, BACKUP_BS_NV) in `work/backups/phase2-<data>/provisioned/` e le
   confronta con il telefono.
6. Mostra un riepilogo e chiede di scrivere **CANCELLA WINDOWS**. Da qui non si torna indietro.
7. Scrive la nuova tabella (prima la copia di riserva in fondo al disco, poi la primaria), la rilegge e
   la verifica con un lettore indipendente.
8. Formatta le nuove partizioni, copia lk1st in `aboot` (resta anche su EFIESP), copia i dati del modem
   in modemst1/modemst2/fsc/fsg/ssd e scrive in `persist` gli indirizzi MAC Wi-Fi e Bluetooth e la
   calibrazione Wi-Fi presi dal DPP.

Se il kernel non vede subito le nuove partizioni, l'installer riavvia da solo il telefono in lk1st e
nella TWRP.

### 6.8 ROM

1. La TWRP viene riavviata (così vede le nuove partizioni).
2. `format data`, `wipe cache`, `wipe dalvik`.
3. **adb sideload** della ROM. Il trasferimento si ferma intorno al **47%** con `Total xfer: 1.00x`: è
   normale. La TWRP installa mentre riceve, qualche minuto.
4. L'installer legge il log della TWRP (deve dire `script succeeded: result was [1.000000]`), controlla
   che la partizione boot corrisponda a `boot.img` dello zip e salva il log in `work/logs/rom-<data>/`.
5. Con le app Google: un secondo **adb sideload**, del pacchetto. Prima l'installer controlla che il
   pacchetto stia nella partizione system, e se non ci sta estende il file system della ROM a tutta la
   partizione. Il log della TWRP deve dire che l'installer del pacchetto è finito bene
   (`recovery-gapps.log`, nella stessa cartella).
6. Il telefono si riavvia.

Se il passo delle app Google non riesce, la ROM è già installata e il telefono resta nella TWRP. **Non
avviare Android**: ripeti la stessa modalità, con un altro pacchetto o senza app Google.

Il **primo avvio richiede diversi minuti**: l'animazione di LineageOS resta a lungo sullo schermo.
Lascia stare il telefono finché non compare la configurazione iniziale.

### 6.9 Se si ferma

Risolvi la causa mostrata in rosso e avvia di nuovo la **Completa**: riprende da dove si era fermata. I
passi già fatti vengono proposti come *Salta*. Se la nuova tabella era già scritta quando si è fermata,
la volta dopo formatta e rifà il provisioning senza chiedere una seconda volta di cancellare Windows.

## 7. Installazione pulita

Per un telefono che ha già lk1st e le partizioni Android (per esempio dopo una Completa). **Tutti i
dati Android vengono cancellati**, memoria interna compresa.

1. Metti lo zip della ROM e `SHA256SUMS` in `rom`.
2. Collega il telefono: in Android con il **debug USB** attivo (Impostazioni → Sistema → Opzioni
   sviluppatore; autorizza il PC quando il telefono lo chiede), oppure già in lk1st fastboot
   ([sezione 9](#9-portare-il-telefono-in-lk1st-fastboot)).
3. Avvia **Installazione pulita** (oppure `--mode clean`). L'installer controlla TWRP e ROM, chiede se
   installare le app Google ([sezione 3](#app-google-facoltative)), riavvia il telefono in lk1st, avvia
   la TWRP in RAM e controlla che ci siano le partizioni Android.
4. Scrivi **CANCELLA**. La TWRP formatta i dati e pulisce cache e Dalvik.
5. La ROM viene installata con sideload e verificata, poi le app Google se le hai scelte, e il telefono
   si riavvia. Il primo avvio richiede diversi minuti.

## 8. Aggiornamento

Per un telefono che ha già questo port di LineageOS 18.1. **I dati restano.**

1. Metti il nuovo zip della ROM e il suo `SHA256SUMS` in `rom` (togli lo zip vecchio).
2. In Android attiva il **debug USB** (Impostazioni → Sistema → Opzioni sviluppatore), collega il
   telefono e autorizza il PC quando lo chiede.
3. Avvia **Aggiornamento** (oppure `--mode update`). L'installer controlla TWRP e ROM, riavvia il
   telefono in lk1st, avvia la TWRP in RAM e legge il sistema installato. Se non è LineageOS 18.1 per
   bandit ti avvisa: aggiornare un altro sistema senza formattare di solito finisce in un riavvio
   continuo, quindi scrivi **AGGIORNA** solo se sai perché; altrimenti usa la Pulita.
4. La ROM viene installata con sideload e verificata, il telefono si riavvia.

**Le app Google in un aggiornamento.** La ROM conserva da sola le app Google del telefono, e l'installer
controlla che ci siano ancora prima di riavviarlo. Se in `gapps` c'è un pacchetto (quello scaricato dalla
Pulita o dalla Completa è ancora lì) le scrive invece di nuovo dopo la ROM, ed è anche il modo di passare
a un pacchetto più recente. Se sul telefono non ci sono app Google, un pacchetto in `gapps` viene
installato solo se rispondi sì a *Aggiungere comunque le app Google in questo aggiornamento?*: sopra i
dati che ci sono già di solito non funzionano, e la strada è la Pulita.

## 9. Portare il telefono in lk1st (fastboot)

L'installer ha bisogno di lk1st in fastboot per avviare la TWRP. Quasi sempre ci arriva da solo:

| Il telefono è… | Cosa fare |
|---|---|
| in Android, debug USB attivo | niente: l'installer esegue `adb reboot bootloader` (circa 12 s) |
| nella TWRP | niente: l'installer lo riavvia in lk1st; a mano: *Riavvia → Bootloader* |
| acceso senza Android installato (dopo la catena di avvio) | accendilo: dopo il testo di BootShim lk1st resta in fastboot e mostra il suo menu |
| nel menu di avvio di Windows (se hai impostato un'attesa) | scegli **Android (lk1st)** |
| in un riavvio continuo | vedi la [sezione 12](#12-problemi-comuni-e-riavvii-continui) |

**Lumia 1520 installato con l'installer 0.3.0 o precedente**: il suo lk1st non ha il menu sullo schermo.
Per averlo, metti il telefono in mass storage (modalità flash, poi WPinternals su Windows) e rifai
**Strumenti avanzati → Catena di avvio** con il lk1st predefinito; Android e i suoi dati non vengono toccati.

**Il volume su tenuto all'accensione non è fastboot**: apre la **modalità flash** di Windows Phone (un
grande fulmine), usata da WPinternals e da Windows Device Recovery Tool. È la via del ritorno quando
nient'altro funziona; l'installer non la cambia mai.

## 10. Dopo l'installazione

| Fai | Il telefono avvia |
|---|---|
| accensione | Android, attraverso UEFI → bootmgr → BootShim → lk1st |
| accensione con volume su | modalità flash, per WPinternals |
| `adb reboot bootloader` | lk1st in fastboot |

Per **aggiornare in seguito** vedi la [sezione 8](#8-aggiornamento). Conserva `work/` (backup, copia
del provisioning, log) in un posto sicuro.

## 11. Limiti noti

- `adb sideload` si ferma intorno al **47%** con `Total xfer: 1.00x`: è normale per questa ROM a blocchi.
- Lo strumento a riga di comando `twrp` scrive **`Segmentation fault`** dopo ogni comando: il comando è
  stato eseguito; l'installer legge il risultato dal log della TWRP.
- **Non aprire il telefono in un file manager o in un programma MTP** sul PC mentre l'installer lavora:
  un client MTP fa perdere il telefono ad adb nella TWRP. Copia i file con `adb push`/`adb pull`, o
  quando Android è avviato.
- La TWRP viene solo avviata in RAM; non viene installata sul telefono.
- Il passo delle app Google è nuovo e **non è ancora stato eseguito su un telefono vero**: la parte
  dell'installer è stata provata solo sul telefono simulato dei test. Se il pacchetto ci sta lo decide
  l'installer di MindTheGapps; l'installer ne legge il risultato dal log della TWRP.
- Il primo avvio richiede diversi minuti, di più dopo Pulita o Completa.
- La fase 2 con la TWRP è stata eseguita su un Lumia 930 vero (13/11/2026); sul 1520 la stessa sequenza
  è stata eseguita con la recovery della ROM (01/11/2026). Se alla TWRP manca uno strumento l'installer si
  ferma prima di scrivere; l'opzione avanzata `--phase2-recovery <recovery.img>` usa allora un'altra
  recovery (serve adb come root).
- Le parti dell'installer specifiche di Windows (rilevamento di dischi e USB) sono state eseguite su
  Windows solo dai tester. Dalla versione 0.3.2 anche su Windows il BCD lo scrive l'installer stesso.

## 12. Problemi comuni e riavvii continui

| Problema | Cosa fare |
|---|---|
| «Lo zip della ROM non corrisponde al suo checksum» | Scarica di nuovo lo zip e `SHA256SUMS`, dalla stessa release. |
| «non è il file atteso» (TWRP) | Cancella l'immagine in `twrp` e lascia che l'installer la riscarichi. |
| «Nessun SHA-256» | Metti accanto allo zip il `SHA256SUMS` della pagina della release della ROM. |
| «Più di un dispositivo» | Scollega gli altri telefoni (anche adb via Wi-Fi), oppure usa `--serial <seriale>`. |
| fastboot o adb non compaiono (Windows) | Manca il driver: in Gestione dispositivi il telefono compare come *Android* con un triangolo giallo. Installa *Google, Inc. - Android Bootloader Interface* dagli aggiornamenti driver facoltativi di Windows Update (vedi «Preparare il PC»). |
| «TWRP è in modalità ADB Sideload» | ADB Sideload è stato avviato dallo schermo del telefono. Premi *Cancel* sul telefono: il sideload lo avvia l'installer. Non toccare lo schermo della TWRP mentre l'installer lavora. |
| macOS: «Il disco inserito non è leggibile da questo computer» | È una delle partizioni del telefono. Scegli *Ignora*, mai *Inizializza*. |
| macOS: impossibile aprire «bandit-installer», lo sviluppatore non può essere verificato | La cartella ha ancora il marchio di download di macOS: vedi [Preparare il PC](#4-preparare-il-pc), macOS. |
| La TWRP è sul telefono ma l'installer continua ad aspettare | Chiudi programmi MTP o finestre del file manager sul PC; scollega e ricollega il cavo. |
| «La TWRP segnala che l'installazione della ROM non è riuscita» | Guarda `work/logs/rom-<data>/recovery.log`; riavvia l'installer. |
| «La TWRP segnala che l'installazione delle app Google non è riuscita» | L'installer mostra le ultime righe dell'installer del pacchetto; il resto è in `work/logs/rom-<data>/recovery-gapps.log`. La ROM è installata: non avviare Android, ripeti la stessa modalità con un altro pacchetto o senza app Google. |
| «è per arm64», «è per Android SDK …» (app Google) | Il pacchetto è per un altro tipo di telefono o un altro Android: prendine uno per Android 11 e `arm`, o lascia che l'installer scarichi MindTheGapps. |
| «le app Google che erano sul telefono non ci sono più» (Aggiornamento) | Questa build della ROM non le ha conservate. Non avviare Android: metti il pacchetto in `gapps`, ripeti l'Aggiornamento e rispondi sì quando chiede se aggiungerle. |
| Dopo un riavvio col cavo collegato il telefono resta sulla **schermata della batteria** e Android non parte | Scollega il cavo e premi solo il tasto di accensione: parte normalmente. Succedeva a batteria quasi piena, con la TWRP degli installer precedenti alla 0.3.5 e con le ROM precedenti al 4/12/2026: aggiorna entrambi. |
| Il telefono finisce in **Qualcomm 9008** | Tieni premuti accensione + volume giù per 10 s, poi volume su all'accensione (modalità flash) e chiedi aiuto con i log. |
| **Due letture diverse** durante il backup | Cavo o porta instabili: cambiali e rifai il backup. |
| **Partizioni ancora montate** (mass storage) | Chiudi le finestre di Esplora risorse/file manager che mostrano le unità del telefono. |

### Riavvio continuo

1. Se `adb devices` mostra il telefono mentre si riavvia (debug USB attivo e questo PC autorizzato),
   avvia **Aggiornamento** (conserva i dati) o **Pulita**: l'installer interrompe il ciclo con
   `adb reboot bootloader`.
2. Se adb non compare mai: metti il telefono in modalità flash (volume su all'accensione), passalo in
   mass storage con WPinternals e, su Linux, rovina l'intestazione dell'immagine di boot così che lk1st
   resti in fastboot (non ancora provato sul telefono):
   ```bash
   lsblk -o NAME,PARTLABEL          # trova la partizione con etichetta "boot", per esempio sdb27
   sudo dd if=/dev/zero of=/dev/sdb27 bs=4096 count=1 conv=fsync   # controlla il nome due volte!
   ```
   Riavvia il telefono (accensione + volume giù per 10 s): lk1st non trova un'immagine di boot valida e
   resta in fastboot. Avvia **Aggiornamento** o **Pulita**.
3. Ultima risorsa: [torna a Windows](#13-tornare-a-windows) e ricomincia con la Completa.

I log di ogni sessione sono in `work/logs/`: allegali a ogni segnalazione, dopo aver controllato che non
contengano dati che vuoi tenere privati.

## 13. Tornare a Windows

Dopo una Completa Windows non c'è più: serve un **FFU di Windows 10 Mobile o 8.1** per il tuo modello.

1. Accendi il telefono tenendo premuto **volume su**: modalità flash.
2. Scrivi l'FFU con **WPinternals** (la sua funzione di flash dell'FFU) o con **Windows Device Recovery
   Tool**.

Prima della Completa (solo catena di avvio installata) basta **Ripristino EFIESP** negli strumenti
avanzati: rimette il BCD e i file originali.

## 14. Strumenti avanzati

| Strumento | Stato del telefono | Scrive sul telefono |
|---|---|---|
| Backup, Firmware | mass storage | no |
| Catena di avvio | mass storage | solo EFIESP, dopo un backup |
| Verifica lk1st | riavvio → fastboot | no |
| Partizioni Android | fastboot → TWRP | sì: solo la fase 2 (cancella Windows), niente ROM |
| Avvio in RAM | fastboot | no: `fastboot boot` di K1 o di un `boot.img` |
| Log del boot precedente | fastboot | no: ram console e log di lk1st dopo un blocco |
| Scrivi partizione | fastboot | sì, solo partizioni Android (`boot`, `recovery`, `system`…) |
| Ripristino EFIESP | mass storage | sì, da un backup |
| Diagnostica | qualunque | no |
| Platform Tools | — | no |

## 15. File e opzioni

| Cartella | Contenuto |
|---|---|
| `rom/` | lo zip della ROM e il suo `SHA256SUMS` |
| `twrp/` | l'immagine della TWRP |
| `gapps/` | il pacchetto di app Google, se ne vuoi uno (l'installer scarica qui il suo) |
| `work/backups/` | backup del telefono, di EFIESP e della fase 2 (partizioni di provisioning, GPT prima e dopo) |
| `work/private/` | firmware estratto da Windows |
| `work/logs/` | log delle sessioni, log di lk1st, `recovery.log` (e `recovery-gapps.log`) della TWRP di ogni installazione della ROM |
| `work/state.json` | avanzamento, lingua e colore |

Backup e firmware contengono dati personali e file Nokia/Microsoft: **non pubblicarli**.

| Opzione | Significato |
|---|---|
| `--mode full\|clean\|update` | avvia quella modalità senza il menu |
| `--rom <zip>`, `--rom-sha256 <hash>` | zip della ROM e il suo SHA-256 atteso (predefiniti: `rom/` e `SHA256SUMS`) |
| `--gapps <zip>` | pacchetto di app Google da installare dopo la ROM (predefinito: Completa e Pulita chiedono; l'Aggiornamento prende lo zip in `gapps/`) |
| `--no-gapps` | senza app Google, e senza domande |
| `--twrp <img>` | immagine della TWRP; deve essere in `checksums.sha256` |
| `--phase2-recovery <img>` | avanzata: un'altra recovery per la fase 2 |
| `--serial <seriale>` | solo questo telefono (anche `ANDROID_SERIAL`) |
| `--adb <percorso>`, `--fastboot <percorso>` | usa questi eseguibili |
| `--lang en\|it` | lingua dell'interfaccia (predefinita inglese, o l'ultima scelta) |
| `--text` | interfaccia nel terminale, per SSH o macchine senza desktop |
| `--text --action <passo>` | esegue un passo ed esce (`backup`, `chain`, `verify`, `phase2`, `boot`, `diag`…) |
| `--work <cartella>` | cartella dei dati (predefinita `work/` accanto all'installer) |
| `--no-elevate` | non chiede i permessi di amministratore (bastano per Pulita e Aggiornamento) |
| `--allow-untested` | per chi prova: offre anche le modalità ancora bloccate per il telefono (la Completa del Lumia 930, che non è ancora stata eseguita per intero su un 930) |

Esempi: `installer.bat --mode update --lang it`, `./installer.sh --text --mode clean --lang it`.
