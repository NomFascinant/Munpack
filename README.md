# Munpack

Munpack est une application de bureau multiplateforme qui transforme directement le fichier `.jar` d’un mod Minecraft en sources Java lisibles. Le JAR n’a pas besoin d’être extrait manuellement.

L’interface démarre en anglais. La langue peut être changée vers **Français** dans **Settings → Appearance and language** ; ce choix est enregistré localement.

L’application analyse les métadonnées du mod, estime la version Minecraft, prépare les mappings nécessaires, résout le classpath puis lance CFR. Elle ne remplace jamais un dossier de sortie existant.

## Prérequis pour utiliser Munpack

Munpack a besoin de deux éléments :

1. **Java**, de préférence Java 21 ou une version plus récente.
2. **CFR 0.152**, à télécharger depuis le site officiel :
   <https://www.benf.org/other/cfr/cfr-0.152.jar>

Au premier lancement :

1. Ouvre **Réglages**.
2. Dans **Moteur de décompilation**, clique sur **Importer**.
3. Sélectionne `cfr-0.152.jar`.

Munpack vérifie le fichier puis le copie dans son dossier de données privé. Le fichier téléchargé d’origine peut ensuite être supprimé.

Si Java n’est pas détecté sous Linux ou macOS, définis `JAVA_HOME` avant de lancer Munpack. L’application recherche également Java dans les emplacements système habituels.

## Décompiler un mod

1. Clique sur **Choisir un fichier .jar**.
2. Sélectionne le JAR du mod Minecraft.
3. Vérifie les informations détectées : loader, version du mod et version Minecraft.
4. Corrige la version Minecraft si elle est affichée comme **estimée**.
5. Vérifie le dossier parent et le nom de sortie.
6. Clique sur **Lancer la décompilation**.

Le mode de sortie par défaut est **Dynamique** : le résultat est créé à côté du JAR sous le nom `<nom-original>_decompile`. Le dossier parent et le nom restent modifiables avant chaque traitement.

Si le dossier final existe déjà, Munpack s’arrête sans rien écraser et demande de choisir un autre nom.

## Mappings Minecraft

Trois modes sont disponibles dans les réglages.

### Auto

Munpack inspecte réellement le bytecode du mod.

- Si les références Minecraft sont déjà lisibles, aucun remapping inutile n’est appliqué.
- Si un mod Fabric contient des noms comme `class_1792`, `method_XXXXX` ou `field_XXXXX`, Munpack récupère Fabric Intermediary et les mappings Mojang officiels.
- Les deux mappings sont composés avec `official` comme namespace intermédiaire.
- Le JAR est remappé **avant** CFR avec Tiny Remapper.

Le pipeline devient alors :

```text
mod.jar
→ analyse des métadonnées et du bytecode
→ Fabric Intermediary → official → Mojang named
→ remapping du JAR
→ résolution du classpath
→ CFR
→ sources Java
```

Pour Minecraft 26.1 et les versions plus récentes, Munpack ne force aucun mapping si le JAR utilise déjà des noms lisibles. La décision se base d’abord sur le contenu réel du JAR.

### Custom

Le mode **Custom** accepte un mapping Tiny v1 ou v2. Munpack valide le fichier, détecte ses namespaces et l’applique au bytecode avant CFR.

### None

Le mode **None** désactive entièrement le remapping. Le JAR d’origine est envoyé directement à CFR.

## Classpath

Le mapping et le classpath sont deux systèmes différents.

- Le mapping rend les noms de classes, méthodes et champs lisibles.
- Le classpath fournit à CFR les définitions des classes utilisées.

Munpack récupère depuis les données Mojang :

- le `client.jar` ou le `server.jar` adapté ;
- les bibliothèques Minecraft compatibles avec le système ;
- les mappings Mojang lorsqu’ils existent ;
- la version Java recommandée.

Le client Minecraft est remappé dans le même namespace que le mod afin que CFR puisse réellement résoudre les références. Les dépendances locales présentes à côté du mod sont également recherchées.

Si une dépendance de loader, Fabric API ou un autre mod manque encore, ajoute son JAR dans **Réglages → Classpath supplémentaire**. Munpack continue la décompilation lorsque CFR le permet et affiche clairement les classes non résolues.

## Données et cache

Les réglages, outils et téléchargements sont conservés localement :

- Windows : `%LOCALAPPDATA%\Munpack`
- Linux : `$XDG_DATA_HOME/Munpack` ou `~/.local/share/Munpack`
- macOS : `~/Library/Application Support/Munpack`

Le cache contient notamment les JSON Mojang, les mappings, Tiny Remapper, les JAR Minecraft et leurs bibliothèques. Un fichier déjà présent n’est pas retéléchargé lorsque son hash annoncé est valide.

## Développement

Le projet utilise Tauri 2, Rust, React, TypeScript et Vite.

Commandes communes :

```bash
npm ci
npm run tauri dev
```

Tests et vérifications :

```bash
npm run build
cd src-tauri
cargo test
cargo clippy --all-targets -- -D warnings
```

Documentation officielle des prérequis Tauri :
<https://v2.tauri.app/start/prerequisites/>

## Règles de compilation Windows, Linux et macOS

Les bundles natifs doivent être compilés sur leur système cible : Windows sur Windows, Linux sur Linux et macOS sur macOS. Installe d’abord Node.js LTS, npm et Rust stable sur chaque machine, puis exécute `npm ci` à la racine du projet.

### Windows

Prérequis :

- Microsoft C++ Build Tools avec **Desktop development with C++** ;
- Microsoft Edge WebView2 ;
- Rust avec la toolchain MSVC ;
- la fonctionnalité Windows **VBSCRIPT** si le MSI doit être généré.

Compilation :

```powershell
rustup default stable-msvc
npm ci
npm run tauri build -- --bundles nsis,msi
```

Résultats :

```text
src-tauri/target/release/munpack.exe
src-tauri/target/release/bundle/nsis/
src-tauri/target/release/bundle/msi/
```

### Linux

Sur Debian ou Ubuntu, installe les dépendances Tauri :

```bash
sudo apt update
sudo apt install libwebkit2gtk-4.1-dev \
  build-essential \
  curl \
  wget \
  file \
  libxdo-dev \
  libssl-dev \
  libayatana-appindicator3-dev \
  librsvg2-dev
```

Pour Fedora, Arch, openSUSE ou Alpine, utilise la liste correspondant à la distribution dans la documentation officielle Tauri.

Compilation recommandée :

```bash
npm ci
npm run tauri build -- --bundles deb,appimage
```

Résultats :

```text
src-tauri/target/release/munpack
src-tauri/target/release/bundle/deb/
src-tauri/target/release/bundle/appimage/
```

Un paquet RPM peut être généré séparément sur une distribution compatible :

```bash
npm run tauri build -- --bundles rpm
```

### macOS

La compilation macOS nécessite un Mac avec macOS 10.15 ou plus récent. Pour une application desktop, installe au minimum les outils de ligne de commande Xcode :

```bash
xcode-select --install
```

Compilation :

```bash
npm ci
npm run tauri build -- --bundles app,dmg
```

Résultats :

```text
src-tauri/target/release/bundle/macos/Munpack.app
src-tauri/target/release/bundle/dmg/
```

Une distribution publique sur macOS nécessite normalement une signature Apple et une notarisation. Les paquets Windows destinés au public devraient également être signés afin d’éviter les avertissements de sécurité.
