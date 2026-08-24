# Munpack

Munpack is a cross-platform desktop application that directly transforms a Minecraft mod `.jar` file into readable Java source code. The JAR does not need to be manually extracted.

The interface starts in English. The language can be changed to **French** under **Settings → Appearance and language**; this preference is saved locally.

The application analyzes the mod metadata, estimates the Minecraft version, prepares the required mappings, resolves the classpath, and then runs CFR. It never overwrites an existing output folder.

## Requirements for using Munpack

Munpack requires two components:

1. **Java**, preferably Java 21 or newer.
2. **CFR 0.152**, available from the official website:
   [https://www.benf.org/other/cfr/cfr-0.152.jar](https://www.benf.org/other/cfr/cfr-0.152.jar)

On first launch:

1. Open **Settings**.
2. Under **Decompilation engine**, click **Import**.
3. Select `cfr-0.152.jar`.

Munpack verifies the file and then copies it into its private application data directory. The originally downloaded file can then be deleted.

If Java is not detected on Linux or macOS, define `JAVA_HOME` before launching Munpack. The application also searches the usual system Java locations.

## Decompiling a mod

1. Click **Choose a .jar file**.
2. Select the Minecraft mod JAR.
3. Check the detected information: loader, mod version, and Minecraft version.
4. Correct the Minecraft version if it is shown as **estimated**.
5. Check the parent folder and output name.
6. Click **Start decompilation**.

The default output mode is **Dynamic**: the result is created next to the JAR under the name `<original-name>_decompile`. The parent folder and output name can still be changed before each operation.

If the final output folder already exists, Munpack stops without overwriting anything and asks you to choose another name.

## Minecraft Mappings

Three modes are available in the settings.

### Auto

Munpack inspects the mod bytecode directly.

* If Minecraft references are already readable, no unnecessary remapping is applied.
* If a Fabric mod contains names such as `class_1792`, `method_XXXXX`, or `field_XXXXX`, Munpack downloads Fabric Intermediary and the official Mojang mappings.
* The two mappings are composed using `official` as the intermediate namespace.
* The JAR is remapped **before** CFR using Tiny Remapper.

The pipeline then becomes:

mod.jar
→ metadata and bytecode analysis
→ Fabric Intermediary → official → Mojang named
→ JAR remapping
→ classpath resolution
→ CFR
→ Java sources

For Minecraft 26.1 and newer versions, Munpack does not force mappings if the JAR already uses readable names. The decision is based primarily on the actual contents of the JAR.

### Custom

**Custom** mode accepts a Tiny v1 or v2 mapping file. Munpack validates the file, detects its namespaces, and applies it to the bytecode before CFR.

### None

**None** mode completely disables remapping. The original JAR is sent directly to CFR.

## Classpath

Mappings and the classpath are two separate systems.

* Mappings make class, method, and field names readable.
* The classpath provides CFR with definitions for the classes being referenced.

Munpack retrieves the following from Mojang data:

* the appropriate `client.jar` or `server.jar`;
* Minecraft libraries compatible with the current system;
* Mojang mappings when available;
* the recommended Java version.

The Minecraft client is remapped into the same namespace as the mod so that CFR can properly resolve references. Local dependencies located next to the mod are also searched automatically.

If a loader dependency, Fabric API, or another mod is still missing, add its JAR under **Settings → Additional classpath**. Munpack continues decompilation when CFR allows it and clearly displays unresolved classes.

## Data and Cache

Settings, tools, and downloads are stored locally:

* Windows: `%LOCALAPPDATA%\Munpack`
* Linux: `$XDG_DATA_HOME/Munpack` or `~/.local/share/Munpack`
* macOS: `~/Library/Application Support/Munpack`

The cache includes Mojang JSON files, mappings, Tiny Remapper, Minecraft JAR files, and their libraries. A file that is already present is not downloaded again when its advertised hash is valid.

## Development

The project uses Tauri 2, Rust, React, TypeScript, and Vite.

Common commands:

npm ci
npm run tauri dev

Tests and checks:

npm run build
cd src-tauri
cargo test
cargo clippy --all-targets -- -D warnings

Official Tauri prerequisites documentation:
[https://v2.tauri.app/start/prerequisites/](https://v2.tauri.app/start/prerequisites/)

## Windows, Linux, and macOS Build Rules

Native bundles must be built on their target operating system: Windows builds on Windows, Linux builds on Linux, and macOS builds on macOS.

First install Node.js LTS, npm, and stable Rust on each machine, then run `npm ci` from the project root.

### Windows

Requirements:

* Microsoft C++ Build Tools with **Desktop development with C++**;
* Microsoft Edge WebView2;
* Rust with the MSVC toolchain;
* the Windows **VBSCRIPT** feature if an MSI package must be generated.

Build:
```
rustup default stable-msvc
npm ci
npm run tauri build -- --bundles nsis,msi
```
Output:
```
src-tauri/target/release/munpack.exe
src-tauri/target/release/bundle/nsis/
src-tauri/target/release/bundle/msi/
```
### Linux

On Debian or Ubuntu, install the Tauri dependencies:
```
sudo apt update
sudo apt install libwebkit2gtk-4.1-dev 
build-essential 
curl 
wget 
file 
libxdo-dev 
libssl-dev 
libayatana-appindicator3-dev 
librsvg2-dev
```
For Fedora, Arch, openSUSE, or Alpine, use the package list corresponding to your distribution in the official Tauri documentation.

Recommended build:
```
npm ci
npm run tauri build -- --bundles deb,appimage
```
Output:
```
src-tauri/target/release/munpack
src-tauri/target/release/bundle/deb/
src-tauri/target/release/bundle/appimage/
```
An RPM package can be generated separately on a compatible distribution:

npm run tauri build -- --bundles rpm

### macOS

Building for macOS requires a Mac running macOS 10.15 or newer. For a desktop application, install at least the Xcode Command Line Tools:

`xcode-select --install`

Build:
```
npm ci
npm run tauri build -- --bundles app,dmg
```
Output:
```
src-tauri/target/release/bundle/macos/Munpack.app
src-tauri/target/release/bundle/dmg/
```
Public distribution on macOS normally requires Apple code signing and notarization. Windows packages intended for public distribution should also be signed to avoid security warnings.
