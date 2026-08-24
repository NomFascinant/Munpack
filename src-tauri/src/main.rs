#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{anyhow, bail, Context, Result};
use regex::Regex;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime},
};
use tauri::Emitter;
use tempfile::tempdir;
use zip::ZipArchive;

const VERSION_MANIFEST: &str = "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
const FABRIC_META_INTERMEDIARY: &str = "https://meta.fabricmc.net/v2/versions/intermediary";
const FABRIC_MAVEN: &str = "https://maven.fabricmc.net";
const TINY_REMAPPER_VERSION: &str = "0.14.0";
const MIB: u64 = 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 100_000;
const MAX_WALK_FILES: usize = 200_000;
const MAX_WALK_DEPTH: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    cfr_path: String,
    output_mode: String,
    fixed_output_dir: String,
    mapping_mode: String,
    custom_mapping_path: String,
    extra_classpath: Vec<String>,
    theme: String,
    language: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            cfr_path: tools_dir()
                .join("cfr-0.152.jar")
                .to_string_lossy()
                .into_owned(),
            output_mode: "alongside".into(),
            fixed_output_dir: app_dir().join("outputs").to_string_lossy().into_owned(),
            mapping_mode: "auto".into(),
            custom_mapping_path: String::new(),
            extra_classpath: vec![],
            theme: "dark".into(),
            language: "en".into(),
        }
    }
}

#[derive(Serialize)]
struct EnvironmentStatus {
    app_dir: String,
    java_ready: bool,
    java_version: Option<String>,
    cfr_ready: bool,
}

#[derive(Clone, Serialize, Default)]
struct ModAnalysis {
    file_name: String,
    suggested_output_name: String,
    mod_id: Option<String>,
    mod_name: Option<String>,
    mod_version: Option<String>,
    loader: Option<String>,
    minecraft_version: Option<String>,
    minecraft_version_estimated: bool,
    minecraft_requirement: Option<String>,
    dependencies: Vec<String>,
    metadata_source: Option<String>,
    mapping_required: Option<bool>,
    mapping_note: String,
    detected_namespace: Option<String>,
    intermediary_references: usize,
}

#[derive(Clone, Serialize)]
struct PipelineStage {
    id: String,
    status: String,
    detail: String,
}

#[derive(Deserialize)]
struct DecompileRequest {
    input_jar: String,
    output_dir: String,
    output_name: String,
    minecraft_version: Option<String>,
    mapping_mode: String,
    custom_mapping_path: Option<String>,
    extra_classpath: Vec<String>,
}

#[derive(Default)]
struct ResolvedEnvironment {
    classpath: Vec<PathBuf>,
    official_mapping: Option<PathBuf>,
    warnings: Vec<String>,
}

fn app_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Munpack")
}
fn tools_dir() -> PathBuf {
    app_dir().join("tools")
}
fn cache_dir() -> PathBuf {
    app_dir().join("cache")
}
fn settings_file() -> PathBuf {
    app_dir().join("settings.json")
}

fn ensure_app_dirs() -> Result<()> {
    for path in [
        app_dir(),
        tools_dir(),
        cache_dir().join("minecraft"),
        cache_dir().join("mappings"),
        app_dir().join("mappings"),
        app_dir().join("outputs"),
    ] {
        fs::create_dir_all(path)?;
    }
    Ok(())
}

fn atomic_write(destination: &Path, bytes: &[u8]) -> Result<()> {
    let parent = destination
        .parent()
        .ok_or_else(|| anyhow!("Chemin de destination invalide"))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.as_file_mut().sync_all()?;
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    temporary
        .persist(destination)
        .map_err(|error| error.error)?;
    Ok(())
}

fn atomic_copy(source: &Path, destination: &Path) -> Result<()> {
    if source.canonicalize().ok().as_deref() == destination.canonicalize().ok().as_deref() {
        return Ok(());
    }
    let parent = destination
        .parent()
        .ok_or_else(|| anyhow!("Chemin de destination invalide"))?;
    fs::create_dir_all(parent)?;
    let mut input = fs::File::open(source)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    std::io::copy(&mut input, &mut temporary)?;
    temporary.as_file_mut().sync_all()?;
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    temporary
        .persist(destination)
        .map_err(|error| error.error)?;
    Ok(())
}

fn load_settings() -> Settings {
    fs::read_to_string(settings_file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn persist_settings(settings: &Settings) -> Result<()> {
    ensure_app_dirs()?;
    atomic_write(&settings_file(), &serde_json::to_vec_pretty(settings)?)
}

fn validate_settings(settings: &Settings) -> Result<()> {
    if !matches!(settings.output_mode.as_str(), "fixed" | "alongside") {
        bail!("Mode de sortie invalide.");
    }
    if !matches!(settings.mapping_mode.as_str(), "auto" | "custom" | "none") {
        bail!("Mode de mapping invalide.");
    }
    if !matches!(settings.theme.as_str(), "dark" | "light") {
        bail!("Thème invalide.");
    }
    if !matches!(settings.language.as_str(), "en" | "fr") {
        bail!("Langue invalide.");
    }
    if settings.output_mode == "fixed" && settings.fixed_output_dir.trim().is_empty() {
        bail!("Choisissez le dossier de sortie fixe.");
    }
    Ok(())
}

#[tauri::command]
fn get_settings() -> Result<Settings, String> {
    ensure_app_dirs().map_err(|e| e.to_string())?;
    Ok(load_settings())
}

#[tauri::command]
fn save_settings(settings: Settings) -> Result<Settings, String> {
    validate_settings(&settings).map_err(|e| e.to_string())?;
    persist_settings(&settings).map_err(|e| e.to_string())?;
    Ok(settings)
}

#[tauri::command]
fn get_environment_status() -> EnvironmentStatus {
    let settings = load_settings();
    let java = java_executable();
    let (java_ready, java_version) = match java
        .as_deref()
        .map(|executable| Command::new(executable).arg("-version").output())
    {
        Some(Ok(output)) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stderr);
            (true, text.lines().next().map(str::to_owned))
        }
        _ => (false, None),
    };
    EnvironmentStatus {
        app_dir: app_dir().to_string_lossy().into_owned(),
        java_ready,
        java_version,
        cfr_ready: validate_cfr(Path::new(&settings.cfr_path)).is_ok(),
    }
}

fn java_executable() -> Option<PathBuf> {
    let executable_name = if cfg!(windows) { "java.exe" } else { "java" };
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        let candidate = PathBuf::from(home).join("bin").join(executable_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(output) = Command::new("/usr/libexec/java_home").output() {
        if output.status.success() {
            let candidate = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim())
                .join("bin")
                .join(executable_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    #[cfg(target_os = "linux")]
    for candidate in ["/usr/bin/java", "/usr/local/bin/java"] {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    match Command::new(executable_name).arg("-version").output() {
        Ok(output) if output.status.success() => Some(PathBuf::from(executable_name)),
        _ => None,
    }
}

#[tauri::command]
fn import_cfr(source: String) -> Result<Settings, String> {
    let source = PathBuf::from(source);
    validate_cfr(&source).map_err(|e| e.to_string())?;
    ensure_app_dirs().map_err(|e| e.to_string())?;
    let target = tools_dir().join("cfr-0.152.jar");
    atomic_copy(&source, &target).map_err(|e| format!("Impossible d’importer CFR : {e}"))?;
    let mut settings = load_settings();
    settings.cfr_path = target.to_string_lossy().into_owned();
    persist_settings(&settings).map_err(|e| e.to_string())?;
    Ok(settings)
}

#[tauri::command]
fn import_custom_mapping(source: String) -> Result<Settings, String> {
    let source = PathBuf::from(source);
    TinyMapping::parse(&source).map_err(|e| e.to_string())?;
    ensure_app_dirs().map_err(|e| e.to_string())?;
    let target = app_dir().join("mappings").join("custom.tiny");
    atomic_copy(&source, &target).map_err(|e| format!("Impossible d’importer le mapping : {e}"))?;
    let mut settings = load_settings();
    settings.custom_mapping_path = target.to_string_lossy().into_owned();
    settings.mapping_mode = "custom".into();
    persist_settings(&settings).map_err(|e| e.to_string())?;
    Ok(settings)
}

#[tauri::command]
fn analyze_jar(path: String) -> Result<ModAnalysis, String> {
    analyze_mod_jar(Path::new(&path)).map_err(|e| e.to_string())
}

#[tauri::command]
fn open_app_folder() -> Result<(), String> {
    ensure_app_dirs().map_err(|e| e.to_string())?;
    #[cfg(target_os = "windows")]
    let result = Command::new("explorer").arg(app_dir()).spawn();
    #[cfg(target_os = "macos")]
    let result = Command::new("open").arg(app_dir()).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = Command::new("xdg-open").arg(app_dir()).spawn();
    result.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
async fn decompile(app: tauri::AppHandle, request: DecompileRequest) -> Result<(), String> {
    let error_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || core_run(&app, request))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| {
            let message = e.to_string();
            let _ = error_app.emit("decompile-error", &message);
            message
        })
}

fn validate_cfr(path: &Path) -> Result<()> {
    if !path.is_file() {
        bail!("CFR n’est pas configuré.");
    }
    if path
        .extension()
        .and_then(|v| v.to_str())
        .is_none_or(|v| !v.eq_ignore_ascii_case("jar"))
    {
        bail!("Le fichier CFR doit être un .jar.");
    }
    let mut archive = ZipArchive::new(fs::File::open(path)?)
        .context("Le fichier sélectionné n’est pas un JAR valide")?;
    if archive.by_name("org/benf/cfr/reader/Main.class").is_err() {
        bail!("Ce JAR ne semble pas être CFR.");
    }
    Ok(())
}

fn validate_input_jar(path: &Path) -> Result<()> {
    if !path.is_file() {
        bail!("Le JAR du mod est introuvable.");
    }
    if path
        .extension()
        .and_then(|v| v.to_str())
        .is_none_or(|v| !v.eq_ignore_ascii_case("jar"))
    {
        bail!("Sélectionnez un fichier .jar.");
    }
    let archive = ZipArchive::new(fs::File::open(path)?)
        .context("Le fichier sélectionné n’est pas un JAR valide")?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        bail!("Le JAR contient trop d’entrées pour être traité en sécurité.");
    }
    Ok(())
}

#[derive(Default)]
struct NamespaceInspection {
    name: Option<String>,
    intermediary_references: usize,
}

fn inspect_jar_namespace(path: &Path) -> Result<NamespaceInspection> {
    let mut archive = ZipArchive::new(fs::File::open(path)?)?;
    let mut intermediary = 0;
    let mut readable = 0;
    let mut inspected = 0_u64;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() || !entry.name().ends_with(".class") {
            continue;
        }
        if entry.size() > 32 * MIB {
            bail!("Classe anormalement volumineuse dans le JAR.");
        }
        inspected += entry.size();
        if inspected > 512 * MIB {
            bail!("Bytecode trop volumineux pour l’analyse de namespace.");
        }
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes)?;
        intermediary += count_bytes(&bytes, b"net/minecraft/class_");
        intermediary += count_bytes(&bytes, b"method_");
        intermediary += count_bytes(&bytes, b"field_");
        readable += count_bytes(&bytes, b"net/minecraft/world/");
        readable += count_bytes(&bytes, b"net/minecraft/server/");
        readable += count_bytes(&bytes, b"net/minecraft/client/");
    }
    let name = if intermediary > 0 {
        Some("intermediary".into())
    } else if readable > 0 {
        Some("named".into())
    } else {
        None
    };
    Ok(NamespaceInspection {
        name,
        intermediary_references: intermediary,
    })
}

fn count_bytes(haystack: &[u8], needle: &[u8]) -> usize {
    if needle.is_empty() || haystack.len() < needle.len() {
        return 0;
    }
    haystack
        .windows(needle.len())
        .filter(|window| *window == needle)
        .count()
}

fn analyze_mod_jar(path: &Path) -> Result<ModAnalysis> {
    validate_input_jar(path)?;
    let file_name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("mod.jar");
    let stem = path.file_stem().and_then(|v| v.to_str()).unwrap_or("mod");
    let mut result = ModAnalysis {
        file_name: file_name.into(),
        suggested_output_name: format!("{}_decompile", sanitize_name(stem)),
        ..Default::default()
    };
    let mut archive = ZipArchive::new(fs::File::open(path)?)?;
    if let Some(text) = read_zip_text(&mut archive, "fabric.mod.json")? {
        parse_fabric(&text, &mut result)?;
        result.loader = Some("Fabric".into());
        result.metadata_source = Some("fabric.mod.json".into());
    } else if let Some(text) = read_zip_text(&mut archive, "quilt.mod.json")? {
        parse_quilt(&text, &mut result)?;
        result.loader = Some("Quilt".into());
        result.metadata_source = Some("quilt.mod.json".into());
    } else if let Some(text) = read_zip_text(&mut archive, "META-INF/neoforge.mods.toml")? {
        parse_forge(&text, &mut result);
        result.loader = Some("NeoForge".into());
        result.metadata_source = Some("META-INF/neoforge.mods.toml".into());
    } else if let Some(text) = read_zip_text(&mut archive, "META-INF/mods.toml")? {
        parse_forge(&text, &mut result);
        result.loader = Some("Forge".into());
        result.metadata_source = Some("META-INF/mods.toml".into());
    } else if let Some(text) = read_zip_text(&mut archive, "mcmod.info")? {
        parse_mcmod(&text, &mut result);
        result.loader = Some("Forge (legacy)".into());
        result.metadata_source = Some("mcmod.info".into());
    }
    let namespace = inspect_jar_namespace(path)?;
    result.detected_namespace = namespace.name;
    result.intermediary_references = namespace.intermediary_references;
    if let Some(version) = result.minecraft_version.as_deref() {
        let intermediary = result.detected_namespace.as_deref() == Some("intermediary");
        result.mapping_required = Some(intermediary || !uses_readable_official_names(version));
        result.mapping_note = if intermediary {
            "Namespace Fabric Intermediary détecté dans le bytecode : remapping Intermediary → Mojang avant CFR.".into()
        } else if result.detected_namespace.as_deref() == Some("named") {
            "Références Minecraft lisibles détectées : aucun remapping Minecraft inutile ne sera appliqué.".into()
        } else if result.mapping_required == Some(false) {
            "Version 26.1 ou supérieure et aucun nom Intermediary détecté : aucun mapping Minecraft requis.".into()
        } else {
            "Version antérieure à 26.1 : les mappings Mojang seront préparés si le bytecode en a besoin.".into()
        };
    } else {
        result.mapping_note =
            "Version inconnue : indiquez-la manuellement ou choisissez Custom/None.".into();
    }
    Ok(result)
}

fn read_zip_text(archive: &mut ZipArchive<fs::File>, name: &str) -> Result<Option<String>> {
    let Ok(mut entry) = archive.by_name(name) else {
        return Ok(None);
    };
    if entry.size() > 2 * MIB {
        bail!("La métadonnée {name} est anormalement volumineuse.");
    }
    let mut text = String::new();
    entry
        .read_to_string(&mut text)
        .with_context(|| format!("{name} n’est pas un texte UTF-8 valide"))?;
    Ok(Some(text))
}

fn parse_fabric(text: &str, result: &mut ModAnalysis) -> Result<()> {
    let value: Value = serde_json::from_str(text).context("fabric.mod.json invalide")?;
    result.mod_id = json_string(&value, &["id"]);
    result.mod_name = json_string(&value, &["name"]);
    result.mod_version = json_string(&value, &["version"]);
    if let Some(depends) = value.get("depends").and_then(Value::as_object) {
        if let Some(requirement) = depends.get("minecraft").and_then(version_requirement) {
            assign_minecraft_requirement(result, requirement);
        }
        result.dependencies = depends
            .keys()
            .filter(|key| key.as_str() != "minecraft")
            .cloned()
            .collect();
    }
    Ok(())
}

fn parse_quilt(text: &str, result: &mut ModAnalysis) -> Result<()> {
    let value: Value = serde_json::from_str(text).context("quilt.mod.json invalide")?;
    let quilt = value.get("quilt_loader").unwrap_or(&value);
    result.mod_id = json_string(quilt, &["id"]);
    result.mod_version = json_string(quilt, &["version"]);
    result.mod_name = json_string(quilt, &["metadata", "name"]);
    if let Some(depends) = quilt.get("depends").and_then(Value::as_array) {
        for dependency in depends {
            let id = dependency
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if id == "minecraft" {
                if let Some(req) = dependency.get("versions").and_then(version_requirement) {
                    assign_minecraft_requirement(result, req);
                }
            } else if !id.is_empty() {
                result.dependencies.push(id.into());
            }
        }
    }
    Ok(())
}

fn parse_forge(text: &str, result: &mut ModAnalysis) {
    let capture = |key: &str| {
        Regex::new(&format!(
            r#"(?m)^\s*{}\s*=\s*[\"']([^\"']+)[\"']"#,
            regex::escape(key)
        ))
        .ok()?
        .captures(text)?
        .get(1)
        .map(|v| v.as_str().to_string())
    };
    result.mod_id = capture("modId");
    result.mod_name = capture("displayName");
    result.mod_version = capture("version");
    let block = Regex::new(r#"(?s)modId\s*=\s*[\"']minecraft[\"'](.*?)(?:\[\[dependencies\.|\z)"#)
        .ok()
        .and_then(|r| r.captures(text))
        .and_then(|c| c.get(1).map(|v| v.as_str().to_string()));
    if let Some(block) = block {
        if let Some(req) = Regex::new(r#"versionRange\s*=\s*[\"']([^\"']+)[\"']"#)
            .ok()
            .and_then(|r| r.captures(&block))
            .and_then(|c| c.get(1).map(|v| v.as_str().to_string()))
        {
            assign_minecraft_requirement(result, req);
        }
    }
    if let Ok(regex) = Regex::new(r#"modId\s*=\s*[\"']([^\"']+)[\"']"#) {
        result.dependencies = regex
            .captures_iter(text)
            .filter_map(|c| c.get(1).map(|v| v.as_str().to_string()))
            .filter(|id| id != "minecraft" && result.mod_id.as_deref() != Some(id))
            .collect();
        result.dependencies.sort();
        result.dependencies.dedup();
    }
}

fn parse_mcmod(text: &str, result: &mut ModAnalysis) {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return;
    };
    let item = value
        .as_array()
        .and_then(|items| items.first())
        .unwrap_or(&value);
    result.mod_id = json_string(item, &["modid"]);
    result.mod_name = json_string(item, &["name"]);
    result.mod_version = json_string(item, &["version"]);
    if let Some(req) = json_string(item, &["mcversion"]) {
        assign_minecraft_requirement(result, req);
    }
}

fn json_string(value: &Value, path: &[&str]) -> Option<String> {
    path.iter()
        .try_fold(value, |current, key| current.get(*key))?
        .as_str()
        .map(str::to_owned)
}
fn version_requirement(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned).or_else(|| {
        value
            .as_array()?
            .iter()
            .find_map(Value::as_str)
            .map(str::to_owned)
    })
}
fn exact_version(req: &str) -> Option<String> {
    let value = req.trim().trim_start_matches('=').trim();
    Regex::new(r"^[0-9]+(?:\.[0-9]+){1,3}(?:-[0-9A-Za-z._-]+)?$")
        .ok()?
        .is_match(value)
        .then(|| value.to_string())
}
fn estimated_version(req: &str) -> Option<String> {
    Regex::new(r"(?i)([0-9]+(?:\.[0-9]+){1,3}(?:-[0-9A-Za-z._-]+)?)")
        .ok()?
        .captures(req)?
        .get(1)
        .map(|value| value.as_str().to_string())
}
fn assign_minecraft_requirement(result: &mut ModAnalysis, requirement: String) {
    let exact = exact_version(&requirement);
    result.minecraft_version_estimated = exact.is_none();
    result.minecraft_version = exact.or_else(|| estimated_version(&requirement));
    result.minecraft_requirement = Some(requirement);
}
fn uses_readable_official_names(version: &str) -> bool {
    let mut parts = version
        .split(['-', '+'])
        .next()
        .unwrap_or(version)
        .split('.')
        .filter_map(|p| p.parse::<u32>().ok());
    matches!((parts.next(), parts.next()), (Some(major), Some(minor)) if major > 26 || (major == 26 && minor >= 1))
}

fn validate_minecraft_version(version: &str) -> Result<()> {
    let version = version.trim();
    if version.is_empty()
        || version.len() > 64
        || !version.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '+')
        })
    {
        bail!("La version Minecraft contient des caractères invalides.");
    }
    Ok(())
}
fn sanitize_name(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches(['.', ' ', '_'])
        .chars()
        .take(100)
        .collect()
}

fn validate_output_name(value: &str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value == "." || value == ".." || value.len() > 100 {
        bail!("Le nom de sortie doit contenir entre 1 et 100 caractères.");
    }
    if value
        .chars()
        .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        bail!("Le nom de sortie contient un caractère interdit.");
    }
    let base = value.trim_end_matches(['.', ' ']).to_ascii_uppercase();
    let reserved = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    if reserved
        .iter()
        .any(|name| base == *name || base.starts_with(&format!("{name}.")))
    {
        bail!("Ce nom est réservé par Windows.");
    }
    Ok(value.into())
}

fn log(app: &tauri::AppHandle, message: impl Into<String>) {
    let _ = app.emit("decompile-log", message.into());
}
fn warn(app: &tauri::AppHandle, message: impl Into<String>) {
    let message = message.into();
    let _ = app.emit("decompile-warning", &message);
    log(app, format!("Avertissement · {message}"));
}
fn stage(app: &tauri::AppHandle, id: &str, status: &str, detail: impl Into<String>) {
    let _ = app.emit(
        "decompile-stage",
        PipelineStage {
            id: id.into(),
            status: status.into(),
            detail: detail.into(),
        },
    );
}

fn core_run(app: &tauri::AppHandle, request: DecompileRequest) -> Result<()> {
    ensure_app_dirs()?;
    stage(app, "analysis", "active", "Validation et analyse du mod");
    let settings = load_settings();
    validate_cfr(Path::new(&settings.cfr_path))?;
    let input = PathBuf::from(&request.input_jar);
    validate_input_jar(&input)?;
    if !matches!(request.mapping_mode.as_str(), "auto" | "custom" | "none") {
        bail!("Mode de mapping invalide.");
    }
    let output_name = validate_output_name(&request.output_name)?;
    let output_base = PathBuf::from(&request.output_dir);
    if output_base.as_os_str().is_empty() {
        bail!("Choisissez un dossier parent pour la sortie.");
    }
    fs::create_dir_all(&output_base).context("Impossible de créer le dossier parent de sortie")?;
    let output_base = output_base
        .canonicalize()
        .context("Le dossier parent de sortie est inaccessible")?;
    let output = output_base.join(output_name);
    if output.exists() {
        bail!(
            "Un dossier portant ce nom existe déjà : {}. Choisissez un autre nom.",
            output.display()
        );
    }

    let analysis = analyze_mod_jar(&input)?;
    let version = request
        .minecraft_version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .or(analysis.minecraft_version.clone());
    if let Some(version) = version.as_deref() {
        validate_minecraft_version(version)?;
    }
    log(
        app,
        format!(
            "JAR validé · {}",
            input
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("mod.jar")
        ),
    );
    if let Some(loader) = analysis.loader.as_deref() {
        log(app, format!("Loader détecté · {loader}"));
    }
    if let Some(version) = version.as_deref() {
        let qualifier = if analysis.minecraft_version_estimated {
            " (estimation issue des métadonnées)"
        } else {
            ""
        };
        log(app, format!("Minecraft · {version}{qualifier}"));
    } else {
        warn(
            app,
            "Version Minecraft inconnue : classpath automatique indisponible.",
        );
    }
    if request.mapping_mode == "auto" && version.is_none() {
        bail!("La version Minecraft est inconnue. Indiquez-la ou choisissez Custom/None.");
    }
    let intermediary = analysis.detected_namespace.as_deref() == Some("intermediary")
        && matches!(analysis.loader.as_deref(), Some("Fabric") | Some("Quilt"));
    let already_named = analysis.detected_namespace.as_deref() == Some("named");
    if intermediary {
        log(
            app,
            format!(
                "Namespace Intermediary détecté · {} référence(s)",
                analysis.intermediary_references
            ),
        );
    }
    stage(
        app,
        "analysis",
        "done",
        "Métadonnées et namespace inspectés",
    );
    stage(
        app,
        "classpath",
        "active",
        "Résolution de Minecraft et des dépendances",
    );
    let need_official = request.mapping_mode == "auto"
        && (intermediary
            || (!already_named
                && version
                    .as_deref()
                    .is_some_and(|v| !uses_readable_official_names(v))));
    let mut environment = match version.as_deref() {
        Some(version) => match resolve_mojang_environment(app, version, need_official) {
            Ok(environment) => environment,
            Err(error) if need_official => return Err(error),
            Err(error) => {
                warn(app, format!("Environnement Mojang incomplet : {error}. CFR continuera avec le classpath disponible."));
                ResolvedEnvironment::default()
            }
        },
        None => ResolvedEnvironment::default(),
    };
    for warning in environment.warnings.drain(..) {
        warn(app, warning);
    }
    let local_dependencies = local_dependency_jars(&input, &analysis.dependencies);
    if !local_dependencies.is_empty() {
        log(
            app,
            format!(
                "Dépendances locales détectées · {} JAR(s)",
                local_dependencies.len()
            ),
        );
        environment.classpath.extend(local_dependencies);
    }
    stage(
        app,
        "classpath",
        "done",
        format!("{} JAR(s) disponibles", environment.classpath.len()),
    );

    let temp = tempdir()?;
    let sources_stage = temp.path().join("sources");
    fs::create_dir_all(&sources_stage)?;
    stage(
        app,
        "mapping",
        "active",
        "Décision et préparation du mapping",
    );
    let remap_plan = build_remap_plan(
        app,
        &request,
        &settings,
        &analysis,
        version.as_deref(),
        environment.official_mapping.as_deref(),
        temp.path(),
    )?;
    stage(
        app,
        "mapping",
        "done",
        remap_plan
            .as_ref()
            .map(|plan| plan.description.clone())
            .unwrap_or_else(|| "Aucun remapping nécessaire".into()),
    );

    for path in request
        .extra_classpath
        .into_iter()
        .chain(settings.extra_classpath)
        .map(PathBuf::from)
    {
        if path.is_file()
            && path
                .extension()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case("jar"))
        {
            if !environment.classpath.contains(&path) {
                environment.classpath.push(path);
            }
        } else {
            warn(app, format!("Classpath manuel ignoré : {}", path.display()));
        }
    }
    log(
        app,
        format!("Classpath · {} JAR(s)", environment.classpath.len()),
    );
    let cfr_input = if let Some(plan) = remap_plan.as_ref() {
        stage(app, "remap", "active", plan.description.clone());
        let remapped = temp.path().join("remapped-mod.jar");
        run_tiny_remapper(app, &input, &remapped, plan, &environment.classpath)?;
        stage(app, "remap", "done", "Bytecode remappé avant CFR");
        remapped
    } else {
        stage(
            app,
            "remap",
            "skipped",
            "JAR déjà lisible ou mapping désactivé",
        );
        input.clone()
    };
    if let Some(plan) = remap_plan
        .as_ref()
        .filter(|plan| plan.to.eq_ignore_ascii_case("named"))
    {
        environment.classpath = classpath_in_namespace(
            app,
            &environment.classpath,
            &plan.mapping,
            "named",
            plan.version.as_deref(),
        )?;
    }
    stage(app, "cfr", "active", "Décompilation des classes Java");
    log(app, "CFR décompile le mod…");
    let java = java_executable().ok_or_else(|| {
        anyhow!(
            "Java est introuvable. Installez Java ou définissez JAVA_HOME, puis relancez Munpack"
        )
    })?;
    let mut command = Command::new(java);
    command
        .arg("-jar")
        .arg(&settings.cfr_path)
        .arg(&cfr_input)
        .arg("--outputdir")
        .arg(&sources_stage);
    if !environment.classpath.is_empty() {
        command
            .arg("--extraclasspath")
            .arg(std::env::join_paths(&environment.classpath).context("Classpath invalide")?);
    }
    let process = command
        .output()
        .context("Java est introuvable. Installez Java puis relancez Munpack")?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&process.stdout),
        String::from_utf8_lossy(&process.stderr)
    );
    if !process.status.success() {
        bail!("CFR a échoué :\n{}", last_lines(&combined, 12));
    }
    stage(app, "cfr", "done", "Sources Java générées");
    let unresolved = unresolved_classes(&combined);
    if !unresolved.is_empty() {
        warn(
            app,
            format!(
                "Classpath incomplet · {} classe(s) non résolue(s) : {}",
                unresolved.len(),
                unresolved
                    .iter()
                    .take(8)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    stage(
        app,
        "output",
        "active",
        "Copie sécurisée vers la destination",
    );
    log(app, "Copie sécurisée des ressources…");
    copy_resources_from_jar(&input, &sources_stage)?;
    if output.exists() {
        bail!("Le dossier de sortie a été créé pendant l’opération. Rien n’a été écrasé.");
    }
    fs::create_dir(&output)?;
    if let Err(error) = copy_tree(&sources_stage, &output) {
        let _ = fs::remove_dir_all(&output);
        return Err(error.context("Copie finale échouée; sortie incomplète supprimée"));
    }
    let count = walk_files(&output)?
        .into_iter()
        .filter(|p| p.extension().and_then(|v| v.to_str()) == Some("java"))
        .count();
    let message = format!("Terminé · {count} fichier(s) Java · {}", output.display());
    stage(
        app,
        "output",
        "done",
        format!("{count} fichier(s) Java écrits"),
    );
    let _ = app.emit("decompile-done", message);
    Ok(())
}

fn last_lines(text: &str, count: usize) -> String {
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines
        .into_iter()
        .rev()
        .take(count)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n")
}
fn unresolved_classes(text: &str) -> Vec<String> {
    let regex = Regex::new(r"(?m)^\s*((?:[a-zA-Z_$][\w$]*\.)+[A-Za-z_$][\w$]*)\s*$").unwrap();
    let mut values: Vec<_> = regex
        .captures_iter(text)
        .filter_map(|c| c.get(1).map(|v| v.as_str().to_string()))
        .collect();
    values.sort();
    values.dedup();
    values
}

struct RemapPlan {
    mapping: PathBuf,
    from: String,
    to: String,
    description: String,
    version: Option<String>,
}

fn build_remap_plan(
    app: &tauri::AppHandle,
    request: &DecompileRequest,
    settings: &Settings,
    analysis: &ModAnalysis,
    version: Option<&str>,
    official_mapping: Option<&Path>,
    temporary: &Path,
) -> Result<Option<RemapPlan>> {
    match request.mapping_mode.as_str() {
        "none" => {
            log(
                app,
                "Mapping désactivé : le JAR sera envoyé directement à CFR.",
            );
            Ok(None)
        }
        "custom" => {
            let custom = request
                .custom_mapping_path
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .or_else(|| {
                    (!settings.custom_mapping_path.is_empty())
                        .then_some(settings.custom_mapping_path.as_str())
                })
                .ok_or_else(|| anyhow!("Importez un fichier .tiny pour le mode Custom."))?;
            let tiny = TinyMapping::parse(Path::new(custom))?;
            let (source, target) = tiny.select_namespaces(analysis.loader.as_deref())?;
            log(app, format!("Mapping custom · {source} → {target}"));
            Ok(Some(RemapPlan {
                mapping: PathBuf::from(custom),
                from: source.clone(),
                to: target.clone(),
                description: format!("Mapping custom {source} → {target}"),
                version: version.map(str::to_owned),
            }))
        }
        "auto" => {
            let version =
                version.ok_or_else(|| anyhow!("Version Minecraft requise en mode Auto."))?;
            let intermediary = analysis.detected_namespace.as_deref() == Some("intermediary")
                && matches!(analysis.loader.as_deref(), Some("Fabric") | Some("Quilt"));
            if intermediary {
                let mojang = official_mapping.ok_or_else(|| {
                    anyhow!("Mojang ne fournit pas de mapping compatible pour {version}. Importez un .tiny en mode Custom ou choisissez None.")
                })?;
                let fabric = resolve_fabric_intermediary(app, version).with_context(|| {
                    format!("Mapping Fabric Intermediary indisponible pour {version}. Utilisez un .tiny Custom")
                })?;
                let directory = cache_dir().join("mappings").join(sanitize_name(version));
                let composed = directory.join("intermediary-to-mojang.tiny");
                compose_intermediary_mojang(&fabric, mojang, &composed)?;
                log(
                    app,
                    "Mapping composé · intermediary → official → Mojang named",
                );
                return Ok(Some(RemapPlan {
                    mapping: composed,
                    from: "intermediary".into(),
                    to: "named".into(),
                    description: "Fabric Intermediary → Mojang named".into(),
                    version: Some(version.into()),
                }));
            }
            if analysis.detected_namespace.as_deref() == Some("named")
                || uses_readable_official_names(version)
            {
                log(app, "Bytecode déjà lisible : remapping Minecraft ignoré.");
                return Ok(None);
            }
            let mojang = official_mapping.ok_or_else(|| {
                anyhow!("Aucun mapping Mojang compatible. Importez un .tiny en mode Custom ou choisissez None.")
            })?;
            let mapping = temporary.join("mojang-official-to-named.tiny");
            write_mojang_tiny(mojang, &mapping)?;
            log(
                app,
                "Namespace non lisible : mapping Mojang official → named préparé.",
            );
            Ok(Some(RemapPlan {
                mapping,
                from: "official".into(),
                to: "named".into(),
                description: "Mojang official → named".into(),
                version: Some(version.into()),
            }))
        }
        _ => bail!("Mode de mapping invalide."),
    }
}

fn resolve_fabric_intermediary(app: &tauri::AppHandle, version: &str) -> Result<PathBuf> {
    validate_minecraft_version(version)?;
    let directory = cache_dir().join("mappings").join(sanitize_name(version));
    fs::create_dir_all(&directory)?;
    let client = http_client()?;
    let endpoint = format!("{FABRIC_META_INTERMEDIARY}/{version}");
    log(app, "Lecture de Fabric Meta pour Intermediary…");
    let metadata = fetch_json_cached(
        &client,
        &endpoint,
        &directory.join("fabric-meta.json"),
        Duration::from_secs(24 * 3600),
    )?;
    let coordinate = metadata
        .as_array()
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("version").and_then(Value::as_str) == Some(version))
                .or_else(|| items.first())
        })
        .and_then(|item| item.get("maven"))
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Fabric Meta ne fournit aucun Intermediary pour {version}."))?;
    let parts: Vec<_> = coordinate.split(':').collect();
    if parts.len() != 3 || parts.iter().any(|part| !safe_maven_component(part)) {
        bail!("Coordonnée Maven Intermediary invalide.");
    }
    let (group, artifact, artifact_version) = (parts[0], parts[1], parts[2]);
    let url = format!(
        "{FABRIC_MAVEN}/{}/{artifact}/{artifact_version}/{artifact}-{artifact_version}-v2.jar",
        group.replace('.', "/")
    );
    let jar = directory.join("intermediary.jar");
    download_url_cached(&client, &url, &jar, 64 * MIB)?;
    let tiny = directory.join("intermediary.tiny");
    let mut archive = ZipArchive::new(fs::File::open(&jar)?)?;
    let mut entry = archive
        .by_name("mappings/mappings.tiny")
        .context("Le JAR Intermediary ne contient pas mappings/mappings.tiny")?;
    if entry.size() > 128 * MIB {
        bail!("Mapping Intermediary anormalement volumineux.");
    }
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut bytes)?;
    atomic_write(&tiny, &bytes)?;
    TinyMapping::parse(&tiny)?;
    Ok(tiny)
}

fn safe_maven_component(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-_+".contains(character))
}

fn http_client() -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(90))
        .user_agent("Munpack/0.3")
        .build()?)
}

fn download_url_cached(client: &Client, url: &str, destination: &Path, limit: u64) -> Result<()> {
    ensure_https(url)?;
    let sidecar_url = format!("{url}.sha1");
    let expected = client
        .get(&sidecar_url)
        .send()
        .ok()
        .and_then(|response| response.error_for_status().ok())
        .and_then(|response| response.text().ok())
        .map(|value| value.trim().to_string())
        .filter(|value| {
            value.len() == 40 && value.chars().all(|character| character.is_ascii_hexdigit())
        });
    if destination.is_file()
        && expected
            .as_deref()
            .is_some_and(|sha| sha1_file(destination).ok().as_deref() == Some(sha))
    {
        return Ok(());
    }
    if destination.is_file() && expected.is_none() {
        return Ok(());
    }
    let metadata = serde_json::json!({ "url": url, "sha1": expected });
    download_artifact(client, &metadata, destination, limit)
}

fn tiny_remapper_path() -> Result<PathBuf> {
    let destination = tools_dir().join(format!("tiny-remapper-{TINY_REMAPPER_VERSION}-fat.jar"));
    let url = format!(
        "{FABRIC_MAVEN}/net/fabricmc/tiny-remapper/{TINY_REMAPPER_VERSION}/tiny-remapper-{TINY_REMAPPER_VERSION}-fat.jar"
    );
    download_url_cached(&http_client()?, &url, &destination, 32 * MIB)?;
    Ok(destination)
}

fn run_tiny_remapper(
    app: &tauri::AppHandle,
    input: &Path,
    output: &Path,
    plan: &RemapPlan,
    classpath: &[PathBuf],
) -> Result<()> {
    let remapper = tiny_remapper_path().context("Tiny Remapper indisponible")?;
    log(
        app,
        format!("Remapping bytecode · {} → {}", plan.from, plan.to),
    );
    let source_classpath = if plan.from.eq_ignore_ascii_case("intermediary") {
        classpath_in_namespace(
            app,
            classpath,
            &plan.mapping,
            "intermediary",
            plan.version.as_deref(),
        )?
    } else {
        classpath.to_vec()
    };
    run_tiny_remapper_process(
        &remapper,
        input,
        output,
        &plan.mapping,
        &plan.from,
        &plan.to,
        &source_classpath,
    )
}

fn run_tiny_remapper_process(
    remapper: &Path,
    input: &Path,
    output: &Path,
    mapping: &Path,
    from: &str,
    to: &str,
    classpath: &[PathBuf],
) -> Result<()> {
    let java = java_executable().ok_or_else(|| {
        anyhow!(
            "Java est introuvable. Installez Java ou définissez JAVA_HOME, puis relancez Munpack"
        )
    })?;
    let mut command = Command::new(java);
    command
        .arg("-jar")
        .arg(remapper)
        .arg(input)
        .arg(output)
        .arg(mapping)
        .arg(from)
        .arg(to);
    for path in classpath.iter().filter(|path| path.as_path() != input) {
        command.arg(path);
    }
    command
        .arg("--ignoreConflicts")
        .arg("--resolveMissing")
        .arg("--mixin")
        .arg("--rebuildSourceFilenames")
        .arg("--renameInvalidLocals");
    let process = command
        .output()
        .context("Impossible de lancer Tiny Remapper avec Java")?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&process.stdout),
        String::from_utf8_lossy(&process.stderr)
    );
    if !process.status.success() {
        bail!(
            "Le remapping du bytecode a échoué :\n{}",
            last_lines(&combined, 14)
        );
    }
    validate_input_jar(output).context("Tiny Remapper n’a pas produit un JAR valide")?;
    Ok(())
}

fn classpath_in_namespace(
    app: &tauri::AppHandle,
    classpath: &[PathBuf],
    mapping: &Path,
    target: &str,
    version: Option<&str>,
) -> Result<Vec<PathBuf>> {
    let Some(version) = version else {
        return Ok(classpath.to_vec());
    };
    let Some(minecraft) = classpath.iter().find(|path| {
        matches!(
            path.file_name().and_then(|value| value.to_str()),
            Some("client.jar") | Some("server.jar")
        )
    }) else {
        return Ok(classpath.to_vec());
    };
    let directory = cache_dir().join("mappings").join(sanitize_name(version));
    fs::create_dir_all(&directory)?;
    let destination = directory.join(format!("minecraft-{target}.jar"));
    let fresh = destination.is_file()
        && fs::metadata(&destination)
            .and_then(|value| value.modified())
            .ok()
            >= fs::metadata(minecraft)
                .and_then(|value| value.modified())
                .ok()
        && fs::metadata(&destination)
            .and_then(|value| value.modified())
            .ok()
            >= fs::metadata(mapping)
                .and_then(|value| value.modified())
                .ok();
    if !fresh {
        log(
            app,
            format!("Préparation du client Minecraft · official → {target}"),
        );
        let temporary_directory = tempfile::tempdir_in(&directory)?;
        let temporary_output = temporary_directory.path().join("minecraft-remapped.jar");
        let dependencies = classpath
            .iter()
            .filter(|path| *path != minecraft)
            .cloned()
            .collect::<Vec<_>>();
        run_tiny_remapper_process(
            &tiny_remapper_path()?,
            minecraft,
            &temporary_output,
            mapping,
            "official",
            target,
            &dependencies,
        )?;
        atomic_copy(&temporary_output, &destination)?;
    }
    Ok(classpath
        .iter()
        .map(|path| {
            if path == minecraft {
                destination.clone()
            } else {
                path.clone()
            }
        })
        .collect())
}

#[derive(Default)]
struct MojangMapping {
    classes: HashMap<String, String>,
    fields: HashMap<(String, String, String), String>,
    methods: HashMap<(String, String, String), String>,
}

fn parse_mojang_mapping(path: &Path) -> Result<MojangMapping> {
    let text = fs::read_to_string(path).context("Mapping Mojang non UTF-8")?;
    let mut mapping = MojangMapping::default();
    for line in text
        .lines()
        .filter(|line| !line.starts_with(char::is_whitespace))
    {
        let Some((named, official)) = line
            .strip_suffix(':')
            .and_then(|line| line.split_once(" -> "))
        else {
            continue;
        };
        mapping
            .classes
            .insert(official.replace('.', "/"), named.replace('.', "/"));
    }
    let named_to_official: HashMap<_, _> = mapping
        .classes
        .iter()
        .map(|(official, named)| (named.clone(), official.clone()))
        .collect();
    let line_prefix = Regex::new(r"^(?:\d+:\d+:)+")?;
    let mut owner = String::new();
    for raw in text.lines() {
        if !raw.starts_with(char::is_whitespace) {
            if let Some(class_owner) = raw
                .strip_suffix(':')
                .and_then(|line| line.split_once(" -> "))
                .map(|(_, official)| official.replace('.', "/"))
            {
                owner = class_owner;
            }
            continue;
        }
        let line = raw.trim();
        if owner.is_empty() || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((left, official_name)) = line.split_once(" -> ") else {
            continue;
        };
        let left = line_prefix.replace(left, "");
        if let (Some(open), Some(close)) = (left.find('('), left.rfind(')')) {
            let prefix = &left[..open];
            let Some((return_type, named_name)) = prefix.rsplit_once(' ') else {
                continue;
            };
            let args = &left[open + 1..close];
            let descriptor = java_method_descriptor(return_type, args, &named_to_official)?;
            mapping.methods.insert(
                (owner.clone(), official_name.into(), descriptor),
                named_name.into(),
            );
        } else if let Some((field_type, named_name)) = left.rsplit_once(' ') {
            let descriptor = java_type_to_descriptor(field_type, &named_to_official)?;
            mapping.fields.insert(
                (owner.clone(), official_name.into(), descriptor),
                named_name.into(),
            );
        }
    }
    if mapping.classes.is_empty() {
        bail!("Le mapping Mojang ne contient aucune classe.");
    }
    Ok(mapping)
}

fn java_method_descriptor(
    return_type: &str,
    arguments: &str,
    classes: &HashMap<String, String>,
) -> Result<String> {
    let mut output = String::from("(");
    if !arguments.trim().is_empty() {
        for argument in arguments.split(',') {
            output.push_str(&java_type_to_descriptor(argument.trim(), classes)?);
        }
    }
    output.push(')');
    output.push_str(&java_type_to_descriptor(return_type.trim(), classes)?);
    Ok(output)
}

fn java_type_to_descriptor(value: &str, classes: &HashMap<String, String>) -> Result<String> {
    let mut value = value.trim();
    let mut arrays = 0;
    while let Some(stripped) = value.strip_suffix("[]") {
        arrays += 1;
        value = stripped;
    }
    let base = match value {
        "void" => "V".into(),
        "boolean" => "Z".into(),
        "byte" => "B".into(),
        "char" => "C".into(),
        "short" => "S".into(),
        "int" => "I".into(),
        "long" => "J".into(),
        "float" => "F".into(),
        "double" => "D".into(),
        _ if !value.is_empty() => {
            let named = value.replace('.', "/");
            format!("L{};", classes.get(&named).unwrap_or(&named))
        }
        _ => bail!("Type Java vide dans le mapping Mojang."),
    };
    Ok(format!("{}{}", "[".repeat(arrays), base))
}

fn compose_intermediary_mojang(
    intermediary_path: &Path,
    mojang_path: &Path,
    destination: &Path,
) -> Result<()> {
    let intermediary = TinyMapping::parse(intermediary_path)?;
    let official_index = intermediary
        .index("official")
        .ok_or_else(|| anyhow!("Namespace official absent du mapping Intermediary"))?;
    let intermediary_index = intermediary
        .index("intermediary")
        .ok_or_else(|| anyhow!("Namespace intermediary absent"))?;
    let mojang = parse_mojang_mapping(mojang_path)?;
    let mut members: HashMap<&str, Vec<&TinyMember>> = HashMap::new();
    for member in &intermediary.members {
        members.entry(&member.owner_first).or_default().push(member);
    }
    let mut classes = intermediary.classes.iter().collect::<Vec<_>>();
    classes.sort_by_key(|row| row.get(official_index));
    let mut output = String::from("tiny\t2\t0\tofficial\tintermediary\tnamed\n");
    for row in classes {
        let (Some(official), Some(intermediary_name)) =
            (row.get(official_index), row.get(intermediary_index))
        else {
            continue;
        };
        let named = mojang.classes.get(official).unwrap_or(official);
        output.push_str(&format!("c\t{official}\t{intermediary_name}\t{named}\n"));
        for member in members.get(official.as_str()).into_iter().flatten() {
            let Some(official_name) = member.names.get(official_index) else {
                continue;
            };
            let Some(intermediary_member) = member.names.get(intermediary_index) else {
                continue;
            };
            let key = (
                official.clone(),
                official_name.clone(),
                member.descriptor.clone(),
            );
            let named_member = if member.method {
                mojang.methods.get(&key)
            } else {
                mojang.fields.get(&key)
            }
            .unwrap_or(official_name);
            let kind = if member.method { "m" } else { "f" };
            output.push_str(&format!(
                "\t{kind}\t{}\t{official_name}\t{intermediary_member}\t{named_member}\n",
                member.descriptor
            ));
        }
    }
    atomic_write(destination, output.as_bytes())?;
    TinyMapping::parse(destination)?;
    Ok(())
}

fn write_mojang_tiny(source: &Path, destination: &Path) -> Result<()> {
    let mapping = parse_mojang_mapping(source)?;
    let mut classes = mapping.classes.iter().collect::<Vec<_>>();
    classes.sort_by_key(|(official, _)| *official);
    let mut output = String::from("tiny\t2\t0\tofficial\tnamed\n");
    for (official, named) in classes {
        output.push_str(&format!("c\t{official}\t{named}\n"));
        let mut fields = mapping
            .fields
            .iter()
            .filter(|((owner, _, _), _)| owner == official)
            .collect::<Vec<_>>();
        fields.sort_by_key(|((_, name, descriptor), _)| (name, descriptor));
        for ((_, official_name, descriptor), named_name) in fields {
            output.push_str(&format!(
                "\tf\t{descriptor}\t{official_name}\t{named_name}\n"
            ));
        }
        let mut methods = mapping
            .methods
            .iter()
            .filter(|((owner, _, _), _)| owner == official)
            .collect::<Vec<_>>();
        methods.sort_by_key(|((_, name, descriptor), _)| (name, descriptor));
        for ((_, official_name, descriptor), named_name) in methods {
            output.push_str(&format!(
                "\tm\t{descriptor}\t{official_name}\t{named_name}\n"
            ));
        }
    }
    atomic_write(destination, output.as_bytes())?;
    Ok(())
}

fn resolve_mojang_environment(
    app: &tauri::AppHandle,
    version: &str,
    require_mapping: bool,
) -> Result<ResolvedEnvironment> {
    let version_dir = cache_dir().join("minecraft").join(sanitize_name(version));
    fs::create_dir_all(&version_dir)?;
    let client = Client::builder()
        .timeout(Duration::from_secs(90))
        .user_agent("Munpack/0.3")
        .build()?;
    log(app, "Lecture du manifeste Mojang…");
    let manifest = fetch_json_cached(
        &client,
        VERSION_MANIFEST,
        &cache_dir().join("minecraft/version_manifest_v2.json"),
        Duration::from_secs(6 * 3600),
    )
    .context("Manifest Mojang indisponible")?;
    let entry = manifest
        .get("versions")
        .and_then(Value::as_array)
        .and_then(|items| {
            items
                .iter()
                .find(|item| item.get("id").and_then(Value::as_str) == Some(version))
        })
        .ok_or_else(|| anyhow!("Version Minecraft « {version} » absente du manifeste Mojang."))?;
    let url = entry
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("URL du JSON de version absente"))?;
    let metadata = fetch_json_cached(
        &client,
        url,
        &version_dir.join("version.json"),
        Duration::from_secs(30 * 86400),
    )
    .context("JSON de version indisponible")?;
    let mut resolved = ResolvedEnvironment::default();
    if let Some(java) = metadata
        .pointer("/javaVersion/majorVersion")
        .and_then(Value::as_u64)
    {
        log(
            app,
            format!("Java recommandé par Mojang pour cette version · {java}"),
        );
    }
    if let Some((kind, meta)) = metadata
        .pointer("/downloads/client")
        .map(|meta| ("client", meta))
        .or_else(|| {
            metadata
                .pointer("/downloads/server")
                .map(|meta| ("server", meta))
        })
    {
        let path = version_dir.join(format!("{kind}.jar"));
        match download_artifact(&client, meta, &path, 700 * MIB) {
            Ok(()) => resolved.classpath.push(path),
            Err(e) => resolved
                .warnings
                .push(format!("{kind}.jar indisponible : {e}")),
        }
    } else {
        resolved
            .warnings
            .push("Aucun JAR client/server dans le JSON Mojang.".into());
    }
    if require_mapping {
        let (kind, meta) = metadata
            .pointer("/downloads/client_mappings")
            .map(|meta| ("client", meta))
            .or_else(|| metadata.pointer("/downloads/server_mappings").map(|meta| ("server", meta)))
            .ok_or_else(|| anyhow!("Mojang ne fournit aucun mapping client/server pour {version}. Utilisez Custom ou None."))?;
        let path = version_dir.join(format!("{kind}_mappings.txt"));
        download_artifact(&client, meta, &path, 128 * MIB)?;
        resolved.official_mapping = Some(path);
    }
    log(app, "Résolution des bibliothèques Minecraft…");
    if let Some(libraries) = metadata.get("libraries").and_then(Value::as_array) {
        for library in libraries.iter().filter(|lib| library_allowed(lib)) {
            let Some(artifact) = library.pointer("/downloads/artifact") else {
                continue;
            };
            let Some(relative) = artifact
                .get("path")
                .and_then(Value::as_str)
                .and_then(safe_relative_path)
            else {
                continue;
            };
            let path = version_dir.join("libraries").join(relative);
            match download_artifact(&client, artifact, &path, 256 * MIB) {
                Ok(()) => resolved.classpath.push(path),
                Err(e) => resolved.warnings.push(format!(
                    "{} indisponible : {e}",
                    library
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("bibliothèque")
                )),
            }
        }
    }
    Ok(resolved)
}

fn fetch_json_cached(
    client: &Client,
    url: &str,
    destination: &Path,
    max_age: Duration,
) -> Result<Value> {
    let fresh = fs::metadata(destination)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| SystemTime::now().duration_since(m).ok())
        .is_some_and(|age| age <= max_age);
    if fresh {
        return serde_json::from_slice(&fs::read(destination)?).context("JSON en cache invalide");
    }
    let fetched = (|| -> Result<Vec<u8>> {
        ensure_https(url)?;
        let response = client.get(url).send()?.error_for_status()?;
        if response.content_length().is_some_and(|s| s > 16 * MIB) {
            bail!("JSON trop volumineux");
        }
        let bytes = response.bytes()?;
        if bytes.len() as u64 > 16 * MIB {
            bail!("JSON trop volumineux");
        }
        serde_json::from_slice::<Value>(&bytes)?;
        Ok(bytes.to_vec())
    })();
    match fetched {
        Ok(bytes) => {
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(destination, &bytes)?;
            Ok(serde_json::from_slice(&bytes)?)
        }
        Err(e) if destination.is_file() => serde_json::from_slice(&fs::read(destination)?)
            .with_context(|| format!("Téléchargement échoué ({e}) et cache invalide")),
        Err(e) => Err(e),
    }
}
fn ensure_https(url: &str) -> Result<()> {
    if !url.starts_with("https://") {
        bail!("URL non sécurisée refusée");
    }
    Ok(())
}

fn download_artifact(
    client: &Client,
    metadata: &Value,
    destination: &Path,
    limit: u64,
) -> Result<()> {
    let url = metadata
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("URL absente"))?;
    ensure_https(url)?;
    let expected = metadata.get("sha1").and_then(Value::as_str);
    if destination.is_file()
        && expected.is_some_and(|sha| sha1_file(destination).ok().as_deref() == Some(sha))
    {
        return Ok(());
    }
    if destination.is_file() && expected.is_none() {
        return Ok(());
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut response = client.get(url).send()?.error_for_status()?;
    if response.content_length().is_some_and(|s| s > limit) {
        bail!("Fichier trop volumineux");
    }
    let parent = destination
        .parent()
        .ok_or_else(|| anyhow!("Chemin de cache invalide"))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut hasher = Sha1::new();
    let mut total = 0;
    loop {
        let mut buffer = [0_u8; 64 * 1024];
        let read = response.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        total += read as u64;
        if total > limit {
            bail!("Fichier trop volumineux");
        }
        temporary.write_all(&buffer[..read])?;
        hasher.update(&buffer[..read]);
    }
    temporary.as_file_mut().sync_all()?;
    let actual = format!("{:x}", hasher.finalize());
    if expected.is_some_and(|sha| !actual.eq_ignore_ascii_case(sha)) {
        bail!("Somme SHA-1 incorrecte");
    }
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    temporary
        .persist(destination)
        .map_err(|error| error.error)?;
    Ok(())
}
fn sha1_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha1::new();
    loop {
        let mut buffer = [0_u8; 64 * 1024];
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}
fn safe_relative_path(value: &str) -> Option<PathBuf> {
    let path = Path::new(value);
    (!path.is_absolute() && path.components().all(|c| matches!(c, Component::Normal(_))))
        .then(|| path.to_path_buf())
}
fn library_allowed(library: &Value) -> bool {
    let Some(rules) = library.get("rules").and_then(Value::as_array) else {
        return true;
    };
    let mut allowed = false;
    for rule in rules {
        let applies = match rule.pointer("/os/name").and_then(Value::as_str) {
            None => true,
            Some("windows") => cfg!(windows),
            Some("osx") => cfg!(target_os = "macos"),
            Some("linux") => cfg!(target_os = "linux"),
            _ => false,
        };
        if applies {
            allowed = rule.get("action").and_then(Value::as_str) == Some("allow");
        }
    }
    allowed
}

fn local_dependency_jars(input: &Path, declared: &[String]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Some(parent) = input.parent() else {
        return found;
    };
    for folder in [parent.join("libs"), parent.join("libraries")] {
        if folder.is_dir() {
            if let Ok(files) = walk_files(&folder) {
                found.extend(files.into_iter().filter(|path| {
                    path.extension()
                        .and_then(|value| value.to_str())
                        .is_some_and(|value| value.eq_ignore_ascii_case("jar"))
                }));
            }
        }
    }
    if !declared.is_empty() {
        if let Ok(entries) = fs::read_dir(parent) {
            for path in entries.filter_map(|entry| entry.ok().map(|entry| entry.path())) {
                if path == input
                    || !path.is_file()
                    || path
                        .extension()
                        .and_then(|value| value.to_str())
                        .is_none_or(|value| !value.eq_ignore_ascii_case("jar"))
                {
                    continue;
                }
                if let Ok(info) = analyze_mod_jar(&path) {
                    if info
                        .mod_id
                        .as_deref()
                        .is_some_and(|id| declared.iter().any(|dependency| dependency == id))
                    {
                        found.push(path);
                    }
                }
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

fn copy_resources_from_jar(input: &Path, destination: &Path) -> Result<()> {
    let mut archive = ZipArchive::new(fs::File::open(input)?)?;
    let mut total = 0;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if entry.is_dir() || entry.name().ends_with(".class") {
            continue;
        }
        let Some(relative) = entry.enclosed_name() else {
            continue;
        };
        if entry.size() > 256 * MIB {
            bail!("Ressource trop volumineuse : {}", entry.name());
        }
        total += entry.size();
        if total > 1024 * MIB {
            bail!("Ressources du JAR trop volumineuses.");
        }
        let target = destination.join(relative);
        if target.exists() {
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        std::io::copy(&mut entry, &mut fs::File::create(target)?)?;
    }
    Ok(())
}
fn walk_files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = vec![];
    walk_files_inner(directory, 0, &mut files)?;
    Ok(files)
}

fn walk_files_inner(directory: &Path, depth: usize, files: &mut Vec<PathBuf>) -> Result<()> {
    if depth > MAX_WALK_DEPTH {
        bail!("Arborescence trop profonde.");
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            walk_files_inner(&path, depth + 1, files)?;
        } else if kind.is_file() {
            files.push(path);
            if files.len() > MAX_WALK_FILES {
                bail!("Trop de fichiers à traiter.");
            }
        }
    }
    Ok(())
}
fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    for path in walk_files(source)? {
        let target = destination.join(path.strip_prefix(source)?);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(path, target)?;
    }
    Ok(())
}

#[derive(Default)]
struct TinyMapping {
    namespaces: Vec<String>,
    classes: Vec<Vec<String>>,
    members: Vec<TinyMember>,
}
struct TinyMember {
    owner_first: String,
    descriptor: String,
    names: Vec<String>,
    method: bool,
}

impl TinyMapping {
    fn parse(path: &Path) -> Result<Self> {
        if !path.is_file()
            || path
                .extension()
                .and_then(|v| v.to_str())
                .is_none_or(|v| !v.eq_ignore_ascii_case("tiny"))
        {
            bail!("Sélectionnez un fichier .tiny.");
        }
        let text = fs::read_to_string(path).context("Mapping Tiny non UTF-8")?;
        let mut lines = text.lines().filter(|line| !line.trim().is_empty());
        let header: Vec<_> = lines
            .next()
            .ok_or_else(|| anyhow!("Mapping Tiny vide"))?
            .split('\t')
            .collect();
        let v2 = header.first() == Some(&"tiny") && header.get(1) == Some(&"2");
        let v1 = header.first() == Some(&"v1");
        let namespaces = if v2 {
            header.get(3..).unwrap_or_default()
        } else if v1 {
            header.get(1..).unwrap_or_default()
        } else {
            bail!("Tiny v1 ou v2 attendu.");
        };
        if namespaces.len() < 2 {
            bail!("Au moins deux namespaces sont requis.");
        }
        let mut mapping = Self {
            namespaces: namespaces.iter().map(|v| v.to_string()).collect(),
            ..Default::default()
        };
        let mut current: Option<Vec<String>> = None;
        for line in lines {
            let indent = line.chars().take_while(|c| *c == '\t').count();
            let parts: Vec<_> = line.trim_start_matches('\t').split('\t').collect();
            if v2 && indent == 0 && parts.first() == Some(&"c") {
                let names = parts
                    .iter()
                    .skip(1)
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>();
                if names.len() == mapping.namespaces.len() {
                    current = Some(names.clone());
                    mapping.classes.push(names);
                }
            } else if v2 && indent == 1 && matches!(parts.first(), Some(&"f") | Some(&"m")) {
                let owner = current
                    .as_ref()
                    .and_then(|v| v.first())
                    .cloned()
                    .ok_or_else(|| anyhow!("Membre Tiny sans classe"))?;
                let names = parts
                    .iter()
                    .skip(2)
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>();
                if names.len() == mapping.namespaces.len() {
                    mapping.members.push(TinyMember {
                        owner_first: owner,
                        descriptor: parts[1].into(),
                        names,
                        method: parts[0] == "m",
                    });
                }
            } else if v1 && parts.first() == Some(&"CLASS") {
                let names = parts
                    .iter()
                    .skip(1)
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>();
                if names.len() == mapping.namespaces.len() {
                    mapping.classes.push(names);
                }
            } else if v1 && matches!(parts.first(), Some(&"FIELD") | Some(&"METHOD")) {
                let names = parts
                    .iter()
                    .skip(3)
                    .map(|v| v.to_string())
                    .collect::<Vec<_>>();
                if names.len() == mapping.namespaces.len() {
                    mapping.members.push(TinyMember {
                        owner_first: parts[1].into(),
                        descriptor: parts[2].into(),
                        names,
                        method: parts[0] == "METHOD",
                    });
                }
            }
        }
        if mapping.classes.is_empty() {
            bail!("Aucune classe dans le mapping Tiny.");
        }
        Ok(mapping)
    }

    fn select_namespaces(&self, loader: Option<&str>) -> Result<(String, String)> {
        let source = if matches!(loader, Some("Fabric") | Some("Quilt")) {
            self.index("intermediary").unwrap_or(0)
        } else {
            self.index("official").unwrap_or(0)
        };
        let target = self
            .index("named")
            .or_else(|| self.index("mojang"))
            .or_else(|| self.index("official").filter(|index| *index != source))
            .or_else(|| {
                (0..self.namespaces.len())
                    .rev()
                    .find(|index| *index != source)
            })
            .ok_or_else(|| anyhow!("Namespaces incompatibles"))?;
        Ok((
            self.namespaces[source].clone(),
            self.namespaces[target].clone(),
        ))
    }
    fn index(&self, name: &str) -> Option<usize> {
        self.namespaces
            .iter()
            .position(|v| v.eq_ignore_ascii_case(name))
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            get_environment_status,
            import_cfr,
            import_custom_mapping,
            analyze_jar,
            open_app_folder,
            decompile
        ])
        .run(tauri::generate_context!())
        .expect("error while running Munpack");
}
fn main() {
    run();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_default_to_english_and_dynamic_output() {
        let settings: Settings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(settings.language, "en");
        assert_eq!(settings.output_mode, "alongside");
        assert_eq!(settings.theme, "light");
        assert!(validate_settings(&settings).is_ok());

        let mut invalid = settings;
        invalid.language = "es".into();
        assert!(validate_settings(&invalid).is_err());
    }

    #[test]
    fn version_threshold_is_explicit() {
        assert!(!uses_readable_official_names("1.21.5"));
        assert!(!uses_readable_official_names("26.0"));
        assert!(uses_readable_official_names("26.1"));
        assert!(uses_readable_official_names("27.0-snapshot"));
    }

    #[test]
    fn output_names_cannot_escape_or_use_windows_devices() {
        assert!(validate_output_name("example_decompile").is_ok());
        assert!(validate_output_name("../escape").is_err());
        assert!(validate_output_name("CON").is_err());
        assert!(validate_output_name("bad:name").is_err());
    }

    #[test]
    fn only_exact_versions_are_claimed() {
        assert_eq!(exact_version("1.21.5").as_deref(), Some("1.21.5"));
        assert_eq!(exact_version("=1.21.5").as_deref(), Some("1.21.5"));
        assert!(exact_version(">=1.21.5").is_none());
        assert!(exact_version("[1.21,1.22)").is_none());
        assert_eq!(estimated_version("~26.1").as_deref(), Some("26.1"));
        assert_eq!(
            estimated_version("[1.20.1,1.21)").as_deref(),
            Some("1.20.1")
        );
    }

    #[test]
    fn manual_versions_and_cache_paths_are_restricted() {
        assert!(validate_minecraft_version("1.21.5").is_ok());
        assert!(validate_minecraft_version("26.1-snapshot+4").is_ok());
        assert!(validate_minecraft_version("../1.21.5").is_err());
        assert!(validate_minecraft_version("https://example.com").is_err());
        assert_eq!(
            safe_relative_path("com/example/library.jar"),
            Some(PathBuf::from("com/example/library.jar"))
        );
        assert!(safe_relative_path("../outside.jar").is_none());
        assert!(safe_relative_path("C:\\outside.jar").is_none());
    }

    #[test]
    fn fabric_metadata_is_read_directly_from_a_jar() {
        let temp = tempdir().unwrap();
        let jar = temp.path().join("example-mod.jar");
        let mut archive = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        archive
            .start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(br#"{"id":"example","name":"Example","version":"2.0","depends":{"minecraft":"1.21.5","fabricloader":">=0.16"}}"#).unwrap();
        archive.finish().unwrap();
        let analysis = analyze_mod_jar(&jar).unwrap();
        assert_eq!(analysis.loader.as_deref(), Some("Fabric"));
        assert_eq!(analysis.minecraft_version.as_deref(), Some("1.21.5"));
        assert_eq!(analysis.suggested_output_name, "example-mod_decompile");
        assert_eq!(analysis.dependencies, vec!["fabricloader"]);
    }

    #[test]
    fn forge_metadata_keeps_ranges_as_ranges() {
        let text = r#"
            [[mods]]
            modId="example"
            version="1.0"
            displayName="Example Forge Mod"
            [[dependencies.example]]
            modId="minecraft"
            versionRange="[1.20.1,1.21)"
            [[dependencies.example]]
            modId="forge"
            versionRange="[47,)"
        "#;
        let mut analysis = ModAnalysis::default();
        parse_forge(text, &mut analysis);
        assert_eq!(analysis.mod_id.as_deref(), Some("example"));
        assert_eq!(analysis.mod_name.as_deref(), Some("Example Forge Mod"));
        assert_eq!(
            analysis.minecraft_requirement.as_deref(),
            Some("[1.20.1,1.21)")
        );
        assert_eq!(analysis.minecraft_version.as_deref(), Some("1.20.1"));
        assert!(analysis.minecraft_version_estimated);
        assert_eq!(analysis.dependencies, vec!["forge"]);
    }

    #[test]
    fn os_rules_are_applied_before_downloading_libraries() {
        let windows_only =
            serde_json::json!({"rules":[{"action":"allow","os":{"name":"windows"}}]});
        let denied_on_windows = serde_json::json!({"rules":[{"action":"allow"},{"action":"disallow","os":{"name":"windows"}}]});
        assert_eq!(library_allowed(&windows_only), cfg!(windows));
        assert_eq!(library_allowed(&denied_on_windows), !cfg!(windows));
    }

    #[test]
    fn tiny_v2_is_validated_and_namespaces_are_selected() {
        let temp = tempdir().unwrap();
        let tiny_path = temp.path().join("mapping.tiny");
        fs::write(&tiny_path, "tiny\t2\t0\tofficial\tintermediary\tnamed\nc\ta\tnet/minecraft/class_1\tnet/minecraft/Example\n\tm\t()V\tb\tmethod_1\trun\n").unwrap();
        let mapping = TinyMapping::parse(&tiny_path).unwrap();
        let (source, target) = mapping.select_namespaces(Some("Fabric")).unwrap();
        assert_eq!(
            (source.as_str(), target.as_str()),
            ("intermediary", "named")
        );
    }

    #[test]
    fn fabric_requirement_is_prefilled_as_an_estimate_and_namespace_is_inspected() {
        let temp = tempdir().unwrap();
        let jar = temp.path().join("intermediary-mod.jar");
        let mut archive = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
        archive
            .start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive
            .write_all(br#"{"id":"example","version":"1","depends":{"minecraft":"~26.1"}}"#)
            .unwrap();
        archive
            .start_file(
                "example/Mod.class",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        archive
            .write_all(b"net/minecraft/class_1792 method_123 field_456")
            .unwrap();
        archive.finish().unwrap();
        let analysis = analyze_mod_jar(&jar).unwrap();
        assert_eq!(analysis.minecraft_version.as_deref(), Some("26.1"));
        assert!(analysis.minecraft_version_estimated);
        assert_eq!(analysis.detected_namespace.as_deref(), Some("intermediary"));
        assert!(analysis.mapping_required == Some(true));
    }

    #[test]
    fn intermediary_and_mojang_mappings_are_composed_through_official() {
        let temp = tempdir().unwrap();
        let intermediary = temp.path().join("intermediary.tiny");
        let mojang = temp.path().join("mojang.txt");
        let composed = temp.path().join("composed.tiny");
        fs::write(
            &intermediary,
            "tiny\t2\t0\tofficial\tintermediary\nc\ta\tnet/minecraft/class_1792\n\tm\t()V\tb\tmethod_123\n",
        )
        .unwrap();
        fs::write(
            &mojang,
            "net.minecraft.world.item.Item -> a:\n# {\"fileName\":\"Item.java\"}\n    1:1:void use() -> b\n",
        )
        .unwrap();
        compose_intermediary_mojang(&intermediary, &mojang, &composed).unwrap();
        let text = fs::read_to_string(composed).unwrap();
        assert!(text.contains("c\ta\tnet/minecraft/class_1792\tnet/minecraft/world/item/Item"));
        assert!(text.contains("\tm\t()V\tb\tmethod_123\tuse"));
    }
}
