import { useEffect, useRef, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import {
  AlertTriangle, Archive, ArrowRight, Check, ChevronRight, CircleAlert,
  Database, FileCode2, Folder, FolderOpen, HardDrive, Info, Layers3,
  Loader2, Moon, Play, Plus, RotateCcw, Settings2, Sun,
  Terminal, Trash2, Upload, X,
} from "lucide-react";
import { localizeBackend, translator, type Language, type Translator } from "./i18n";

type Settings = {
  cfr_path: string;
  output_mode: "fixed" | "alongside";
  fixed_output_dir: string;
  mapping_mode: "auto" | "custom" | "none";
  custom_mapping_path: string;
  extra_classpath: string[];
  theme: "dark" | "light";
  language: Language;
};

type Status = {
  app_dir: string;
  java_ready: boolean;
  java_version?: string;
  cfr_ready: boolean;
};

type Analysis = {
  file_name: string;
  suggested_output_name: string;
  mod_id?: string;
  mod_name?: string;
  mod_version?: string;
  loader?: string;
  minecraft_version?: string;
  minecraft_version_estimated: boolean;
  minecraft_requirement?: string;
  dependencies: string[];
  metadata_source?: string;
  mapping_required?: boolean;
  mapping_note: string;
  detected_namespace?: string;
  intermediary_references: number;
};

type StageStatus = "idle" | "active" | "done" | "skipped" | "error";
type PipelineStage = { id: string; status: StageStatus; detail: string };

const stageDefinitions = [
  ["analysis", "stageAnalysis"],
  ["classpath", "stageClasspath"],
  ["mapping", "stageMapping"],
  ["remap", "stageRemap"],
  ["cfr", "stageCfr"],
  ["output", "stageOutput"],
] as const;

const defaults: Settings = {
  cfr_path: "", output_mode: "alongside", fixed_output_dir: "", mapping_mode: "auto",
  custom_mapping_path: "", extra_classpath: [], theme: "dark", language: "en",
};

const idleStages = (t: Translator): PipelineStage[] => stageDefinitions.map(([id]) => ({ id, status: "idle", detail: t("waiting") }));

function parentDirectory(path: string) {
  return path.replace(/[\\/][^\\/]+$/, "");
}

function needsMapping(version?: string) {
  if (!version) return undefined;
  const [major = 0, minor = 0] = version.split(/[.+-]/).map(Number);
  if (!Number.isFinite(major) || !Number.isFinite(minor)) return undefined;
  return !(major > 26 || (major === 26 && minor >= 1));
}

export function App() {
  const [settings, setSettings] = useState<Settings>(defaults);
  const languageRef = useRef<Language>(defaults.language);
  const t = translator(settings.language);
  const [status, setStatus] = useState<Status | null>(null);
  const [page, setPage] = useState<"workspace" | "settings">("workspace");
  const [inputJar, setInputJar] = useState("");
  const [analysis, setAnalysis] = useState<Analysis | null>(null);
  const [minecraftVersion, setMinecraftVersion] = useState("");
  const [minecraftVersionEstimated, setMinecraftVersionEstimated] = useState(false);
  const [outputDir, setOutputDir] = useState("");
  const [outputName, setOutputName] = useState("");
  const [running, setRunning] = useState(false);
  const [progress, setProgress] = useState(0);
  const [logs, setLogs] = useState<string[]>([translator("en")("ready")]);
  const [warnings, setWarnings] = useState<string[]>([]);
  const [error, setError] = useState("");
  const [confirmMapping, setConfirmMapping] = useState(false);
  const [mappingApproved, setMappingApproved] = useState(false);
  const [stages, setStages] = useState<PipelineStage[]>(idleStages(translator("en")));

  const refreshStatus = () => invoke<Status>("get_environment_status").then(setStatus).catch(() => setStatus(null));

  useEffect(() => {
    invoke<Settings>("get_settings").then(value => {
      setSettings(value);
      languageRef.current = value.language;
      setOutputDir(value.fixed_output_dir);
      document.documentElement.dataset.theme = value.theme;
      document.documentElement.lang = value.language;
      setLogs([translator(value.language)("ready")]);
      setStages(idleStages(translator(value.language)));
    }).catch(e => setError(localizeBackend(String(e), languageRef.current)));
    refreshStatus();
    const unlistenLog = listen<string>("decompile-log", event => {
      setLogs(current => [...current, localizeBackend(event.payload, languageRef.current)]);
    });
    const unlistenStage = listen<PipelineStage>("decompile-stage", event => {
      const localized = { ...event.payload, detail: localizeBackend(event.payload.detail, languageRef.current) };
      setStages(current => current.map(item => item.id === localized.id ? localized : item));
      const index = stageDefinitions.findIndex(([id]) => id === event.payload.id);
      if (index >= 0) {
        const completed = event.payload.status === "done" || event.payload.status === "skipped" ? index + 1 : index;
        setProgress(Math.round((completed / stageDefinitions.length) * 100));
      }
    });
    const unlistenWarning = listen<string>("decompile-warning", event => setWarnings(current => [...current, localizeBackend(event.payload, languageRef.current)]));
    const unlistenDone = listen<string>("decompile-done", event => {
      setRunning(false); setProgress(100); setLogs(current => [...current, localizeBackend(event.payload, languageRef.current)]);
    });
    const unlistenError = listen<string>("decompile-error", event => {
      const message = localizeBackend(event.payload, languageRef.current);
      setRunning(false); setError(message);
      setStages(current => current.map(item => item.status === "active" ? { ...item, status: "error", detail: message } : item));
    });
    return () => { unlistenLog.then(fn => fn()); unlistenStage.then(fn => fn()); unlistenWarning.then(fn => fn()); unlistenDone.then(fn => fn()); unlistenError.then(fn => fn()); };
  }, []);

  const save = async (next: Settings) => {
    setError("");
    try {
      const saved = await invoke<Settings>("save_settings", { settings: next });
      const languageChanged = saved.language !== languageRef.current;
      setSettings(saved);
      languageRef.current = saved.language;
      document.documentElement.dataset.theme = saved.theme;
      document.documentElement.lang = saved.language;
      if (languageChanged) {
        const nextTranslator = translator(saved.language);
        setLogs([nextTranslator("ready")]);
        setStages(idleStages(nextTranslator));
        setWarnings([]);
        setError("");
      }
      if (saved.output_mode === "fixed") setOutputDir(saved.fixed_output_dir);
      else if (inputJar) setOutputDir(parentDirectory(inputJar));
    } catch (e) { setError(localizeBackend(String(e), languageRef.current)); }
  };

  const pickJar = async () => {
    const selected = await open({ multiple: false, directory: false, title: t("selectJarDialog"), filters: [{ name: t("modFilter"), extensions: ["jar"] }] });
    if (!selected || Array.isArray(selected)) return;
    setError(""); setWarnings([]); setMappingApproved(false); setAnalysis(null); setInputJar(selected); setProgress(0); setStages(idleStages(t));
    try {
      const info = await invoke<Analysis>("analyze_jar", { path: selected });
      setAnalysis(info); setOutputName(info.suggested_output_name); setMinecraftVersion(info.minecraft_version ?? ""); setMinecraftVersionEstimated(info.minecraft_version_estimated);
      setOutputDir(settings.output_mode === "fixed" ? settings.fixed_output_dir : parentDirectory(selected));
      setLogs(current => [...current, t("analysisComplete", { name: info.file_name })]);
    } catch (e) { setInputJar(""); setError(localizeBackend(String(e), settings.language)); }
  };

  const pickOutput = async (fixed = false) => {
    const selected = await open({ multiple: false, directory: true, title: fixed ? t("fixedOutputDialog") : t("outputParentDialog") });
    if (!selected || Array.isArray(selected)) return;
    if (fixed) await save({ ...settings, fixed_output_dir: selected }); else setOutputDir(selected);
  };

  const importCfr = async () => {
    const selected = await open({ multiple: false, directory: false, title: t("importCfrDialog"), filters: [{ name: "CFR", extensions: ["jar"] }] });
    if (!selected || Array.isArray(selected)) return;
    try { setSettings(await invoke<Settings>("import_cfr", { source: selected })); setLogs(v => [...v, t("cfrImported")]); await refreshStatus(); setError(""); }
    catch (e) { setError(localizeBackend(String(e), settings.language)); }
  };

  const importMapping = async () => {
    const selected = await open({ multiple: false, directory: false, title: t("importTinyDialog"), filters: [{ name: t("tinyMapping"), extensions: ["tiny"] }] });
    if (!selected || Array.isArray(selected)) return;
    try { const saved = await invoke<Settings>("import_custom_mapping", { source: selected }); setSettings(saved); setLogs(v => [...v, t("tinyImported")]); setError(""); }
    catch (e) { setError(localizeBackend(String(e), settings.language)); }
  };

  const addClasspath = async () => {
    const selected = await open({ multiple: true, directory: false, title: t("addClasspathDialog"), filters: [{ name: t("javaLibraries"), extensions: ["jar"] }] });
    if (!selected) return;
    const paths = Array.isArray(selected) ? selected : [selected];
    await save({ ...settings, extra_classpath: [...new Set([...settings.extra_classpath, ...paths])] });
  };

  const removeClasspath = (path: string) => save({ ...settings, extra_classpath: settings.extra_classpath.filter(item => item !== path) });

  const execute = async (approved = false) => {
    setError(""); setWarnings([]);
    if (!inputJar) return setError(t("errSelectJar"));
    if (!outputDir.trim()) return setError(t("errOutputDir"));
    if (!outputName.trim()) return setError(t("errOutputName"));
    if (!status?.java_ready) return setError(t("errJava"));
    if (!status?.cfr_ready) return setError(t("errCfr"));
    if (settings.mapping_mode === "custom" && !settings.custom_mapping_path) return setError(t("errCustom"));
    const oldVersion = needsMapping(minecraftVersion);
    if (settings.mapping_mode === "auto" && oldVersion === undefined) return setError(t("errVersion"));
    if (settings.mapping_mode === "auto" && oldVersion && !mappingApproved && !approved) { setConfirmMapping(true); return; }
    setConfirmMapping(false); if (approved) setMappingApproved(true);
    setRunning(true); setProgress(0); setStages(idleStages(t)); setLogs(current => [...current, t("pipelineStart")]);
    try {
      await invoke("decompile", { request: {
        input_jar: inputJar, output_dir: outputDir, output_name: outputName,
        minecraft_version: minecraftVersion || null, mapping_mode: settings.mapping_mode,
        custom_mapping_path: settings.custom_mapping_path || null, extra_classpath: [],
      }});
    } catch (e) { setRunning(false); setError(localizeBackend(String(e), settings.language)); }
  };

  const mappingState = needsMapping(minecraftVersion);
  const pathSeparator = outputDir.includes("/") && !outputDir.includes("\\") ? "/" : "\\";
  const outputPreview = outputDir && outputName ? `${outputDir.replace(/[\\/]$/, "")}${pathSeparator}${outputName}` : t("undefinedOutput");
  const environmentLabel = status ? `${status.java_ready ? t("javaDetected") : t("javaMissing")} · ${status.cfr_ready ? t("cfrReady") : t("cfrMissing")}` : t("checking");

  return <div className="app-shell">
    <aside className="sidebar">
      <div className="brand"><div className="brand-mark"><img src="/munpack-icon.png" alt="" /></div><div><strong>Munpack</strong><span>Mod decompiler</span></div></div>
      <nav>
        <NavButton active={page === "workspace"} icon={<Archive size={16} />} label={t("decompile")} onClick={() => setPage("workspace")} />
        <NavButton active={page === "settings"} icon={<Settings2 size={16} />} label={t("settings")} onClick={() => setPage("settings")} />
      </nav>
      <div className="sidebar-bottom">
        <button className="theme-switch" onClick={() => save({ ...settings, theme: settings.theme === "dark" ? "light" : "dark" })}>
          {settings.theme === "dark" ? <Sun size={15} /> : <Moon size={15} />}<span>{settings.theme === "dark" ? t("lightTheme") : t("darkTheme")}</span>
        </button>
        <div className="local-note"><Database size={14} /><span>{t("localData")}<br/><small>{status?.app_dir ?? "Munpack AppData"}</small></span></div>
      </div>
    </aside>

    <main className="content">
      <header className="topbar">
        <div><span className="eyebrow">MUNPACK / {page === "workspace" ? t("decompilation") : t("settingsUpper")}</span><h1>{page === "workspace" ? t("decompileTitle") : t("configureTitle")}</h1></div>
        <div className={`status-pill ${status?.java_ready && status?.cfr_ready ? "ok" : "warn"}`}><span />{environmentLabel}</div>
      </header>

      {page === "workspace" ? <section className="page-grid">
        <div className="primary-column">
          <section className="card input-card">
            <CardTitle icon={<Archive size={17} />} title={t("modTitle")} subtitle={t("modSubtitle")} step="01" />
            <button className={`jar-picker ${inputJar ? "has-file" : ""}`} onClick={pickJar} disabled={running}>
              <div className="jar-icon">{inputJar ? <Check size={22} /> : <Upload size={22} />}</div>
              <div><strong>{analysis?.file_name ?? t("chooseJar")}</strong><span>{inputJar || t("noExtraction")}</span></div>
              <div className="browse-label">{t("browse")} <ChevronRight size={14} /></div>
            </button>
            {analysis && <div className="analysis-block">
              <div className="analysis-head"><div><span className="micro-label">{t("jarAnalysis")}</span><strong>{analysis.mod_name || analysis.mod_id || analysis.file_name}</strong></div><span className="source-tag">{analysis.metadata_source || t("unknownMetadata")}</span></div>
              <div className="facts">
                <Fact label="Loader" value={analysis.loader || t("notDetected")} />
                <Fact label={t("modVersion")} value={analysis.mod_version || t("notDeclared")} />
                <Fact label="Minecraft" value={analysis.minecraft_version || analysis.minecraft_requirement || t("fillIn")} />
                <Fact label={t("dependencies")} value={analysis.dependencies.length ? `${analysis.dependencies.length} ${t("declared")}` : t("noneDetected")} />
              </div>
            </div>}
          </section>

          <section className="card">
            <CardTitle icon={<Folder size={17} />} title={t("destination")} subtitle={settings.output_mode === "fixed" ? t("fixedDestination") : t("dynamicDestination")} step="02" />
            <div className="destination-grid">
              <Field label={t("parentFolder")} hint={settings.output_mode === "fixed" ? t("fixedMode") : t("dynamicMode")}>
                <div className="field-row"><input value={outputDir} readOnly placeholder={t("chooseFolder")}/><button onClick={() => settings.output_mode === "fixed" ? setPage("settings") : pickOutput()} title={settings.output_mode === "fixed" ? t("editSettings") : t("chooseFolder")}><FolderOpen size={16}/></button></div>
              </Field>
              <Field label={t("folderName")} hint={t("editable")}><input value={outputName} onChange={e => setOutputName(e.target.value)} placeholder="mod_name_decompiled"/></Field>
            </div>
            <div className="output-preview"><HardDrive size={14}/><span>{t("finalOutput")}</span><code>{outputPreview}</code></div>
          </section>

          <section className="card compact-card">
            <CardTitle icon={<Layers3 size={17} />} title={t("versionMapping")} subtitle={t("versionSubtitle")} step="03" />
            <div className="mapping-row">
              <Field label={t("minecraftVersion")} hint={minecraftVersionEstimated ? t("estimatedEditable") : t("editable")}><input value={minecraftVersion} onChange={e => { setMinecraftVersion(e.target.value); setMinecraftVersionEstimated(false); setMappingApproved(false); }} placeholder="e.g. 1.21.5 or 26.1"/></Field>
              <div className="mapping-summary"><span className={`mapping-dot ${settings.mapping_mode}`}/><div><small>{t("mode")} {settings.mapping_mode.toUpperCase()}</small><strong>{settings.mapping_mode === "none" ? t("noRemapping") : settings.mapping_mode === "custom" ? t("customTiny") : analysis?.detected_namespace === "intermediary" ? t("intermediaryMojang") : mappingState === false ? t("readableNoMapping") : mappingState === true ? t("autoBytecode") : t("versionRequired")}</strong></div><button className="text-button" onClick={() => setPage("settings")}>{t("edit")}</button></div>
            </div>
            {analysis?.mapping_note && <div className="info-line"><Info size={14}/>{localizeBackend(analysis.mapping_note, settings.language)}</div>}
          </section>

          {(error || warnings.length > 0) && <div className="messages">
            {error && <div className="message error"><CircleAlert size={17}/><span>{error}</span><button onClick={() => setError("")}><X size={15}/></button></div>}
            {warnings.map((message, index) => <div className="message warning" key={`${message}-${index}`}><AlertTriangle size={17}/><span>{message}</span></div>)}
          </div>}

          <button className="run-button" onClick={() => execute()} disabled={running}>
            {running ? <Loader2 className="spin" size={18}/> : <Play size={18} fill="currentColor"/>}<span>{running ? t("running") : t("run")}</span><ArrowRight size={17}/>
          </button>
        </div>

        <aside className="activity card">
          <div className="activity-head"><div><Terminal size={16}/><strong>{t("activity")}</strong></div><button onClick={() => setLogs([])} title={t("clearLog")}><RotateCcw size={14}/></button></div>
          <div className="progress"><div style={{ width: `${progress}%` }}/></div>
          <div className="log-list">{logs.length ? logs.map((line, index) => <div key={index}><span>{String(index + 1).padStart(2, "0")}</span><p>{line}</p></div>) : <div className="empty-log">{t("noActivity")}</div>}</div>
          <div className="pipeline-panel"><span className="micro-label">{t("stages")}</span><div className="pipeline-steps">{stages.map((item, index) => <div className={`pipeline-step ${item.status}`} key={item.id}><div className="stage-marker">{item.status === "done" ? <Check size={11}/> : item.status === "active" ? <Loader2 className="spin" size={11}/> : item.status === "error" ? <X size={11}/> : <span>{index + 1}</span>}</div><div><strong>{t(stageDefinitions[index][1])}</strong><small>{item.detail}</small></div></div>)}</div></div>
          <div className="activity-foot"><span>{running ? t("processing") : progress === 100 ? t("completed") : t("waiting")}</span><strong>{progress}%</strong></div>
        </aside>
      </section> : <SettingsPage settings={settings} status={status} save={save} pickFixed={() => pickOutput(true)} importCfr={importCfr} importMapping={importMapping} addClasspath={addClasspath} removeClasspath={removeClasspath} t={t} />}
    </main>

    {confirmMapping && <div className="modal-backdrop"><div className="modal">
      <div className="modal-icon"><Layers3 size={22}/></div><span className="micro-label">{t("automaticMapping")}</span><h2>{t("downloadData")}</h2>
      <p>{t("mappingModal", { version: minecraftVersion })}</p>
      <div className="modal-actions"><button className="secondary-button" onClick={() => setConfirmMapping(false)}>{t("cancel")}</button><button className="primary-button" onClick={() => execute(true)}>{t("downloadContinue")}</button></div>
    </div></div>}
  </div>;
}

function NavButton({ active, icon, label, onClick }: { active: boolean; icon: ReactNode; label: string; onClick: () => void }) {
  return <button className={`nav-button ${active ? "active" : ""}`} onClick={onClick}>{icon}<span>{label}</span>{active && <ChevronRight size={14}/>}</button>;
}

function CardTitle({ icon, title, subtitle, step }: { icon: ReactNode; title: string; subtitle: string; step: string }) {
  return <div className="card-title"><div className="title-icon">{icon}</div><div><h2>{title}</h2><p>{subtitle}</p></div><span className="step">{step}</span></div>;
}

function Field({ label, hint, children }: { label: string; hint?: string; children: ReactNode }) {
  return <label className="field"><span>{label}{hint && <small>{hint}</small>}</span>{children}</label>;
}

function Fact({ label, value }: { label: string; value: string }) {
  return <div><span>{label}</span><strong>{value}</strong></div>;
}

function SettingsPage({ settings, status, save, pickFixed, importCfr, importMapping, addClasspath, removeClasspath, t }: {
  settings: Settings; status: Status | null; save: (settings: Settings) => Promise<void>; pickFixed: () => void;
  importCfr: () => void; importMapping: () => void; addClasspath: () => void; removeClasspath: (path: string) => void;
  t: Translator;
}) {
  return <div className="settings-layout">
    <section className="settings-section card">
      <CardTitle icon={<Sun size={17}/>} title={t("appearance")} subtitle={t("appearanceSubtitle")} step="A" />
      <Segmented value={settings.theme} options={[{ value: "dark", label: t("dark"), detail: t("blackGray") }, { value: "light", label: t("light"), detail: t("softWhite") }]} onChange={value => save({ ...settings, theme: value as Settings["theme"] })}/>
      <div className="setting-control"><Field label={t("language")} hint={t("languageSubtitle")}><Segmented value={settings.language} options={[{ value: "en", label: t("english"), detail: "English" }, { value: "fr", label: t("french"), detail: "Français" }]} onChange={value => save({ ...settings, language: value as Language })}/></Field></div>
    </section>

    <section className="settings-section card">
      <CardTitle icon={<Folder size={17}/>} title={t("outputBehavior")} subtitle={t("outputBehaviorSubtitle")} step="B" />
      <Segmented value={settings.output_mode} options={[{ value: "fixed", label: t("fixedFolder"), detail: t("fixedDetail") }, { value: "alongside", label: t("dynamic"), detail: t("dynamicDetail") }]} onChange={value => save({ ...settings, output_mode: value as Settings["output_mode"] })}/>
      {settings.output_mode === "fixed" && <div className="setting-control"><Field label={t("fixedParent")}><div className="field-row"><input value={settings.fixed_output_dir} readOnly/><button onClick={pickFixed}><FolderOpen size={16}/></button></div></Field></div>}
    </section>

    <section className="settings-section card">
      <CardTitle icon={<Layers3 size={17}/>} title={t("mappings")} subtitle={t("mappingsSubtitle")} step="C" />
      <Segmented value={settings.mapping_mode} options={[{ value: "auto", label: "Auto", detail: t("namespaceAuto") }, { value: "custom", label: "Custom", detail: t("customDetail") }, { value: "none", label: "None", detail: t("noneDetail") }]} onChange={value => save({ ...settings, mapping_mode: value as Settings["mapping_mode"] })}/>
      {settings.mapping_mode === "custom" && <div className="tool-setting"><div><FileCode2 size={17}/><span><strong>{t("tinyMapping")}</strong><small>{settings.custom_mapping_path || t("noImportedFile")}</small></span></div><button className="secondary-button" onClick={importMapping}><Upload size={14}/> {t("import")}</button></div>}
    </section>

    <section className="settings-section card">
      <CardTitle icon={<FileCode2 size={17}/>} title={t("engine")} subtitle={t("engineSubtitle")} step="D" />
      <div className="tool-setting"><div><FileCode2 size={17}/><span><strong>CFR 0.152</strong><small>{status?.cfr_ready ? settings.cfr_path : t("notConfigured")}</small></span><em className={status?.cfr_ready ? "ready" : "missing"}>{status?.cfr_ready ? t("readyUpper") : t("requiredUpper")}</em></div><button className="secondary-button" onClick={importCfr}><Upload size={14}/> {t("import")}</button></div>
      <div className="tool-setting"><div><Terminal size={17}/><span><strong>Java</strong><small>{status?.java_version || t("javaPathMissing")}</small></span><em className={status?.java_ready ? "ready" : "missing"}>{status?.java_ready ? t("detectedUpper") : t("missingUpper")}</em></div></div>
    </section>

    <section className="settings-section card">
      <CardTitle icon={<Database size={17}/>} title={t("extraClasspath")} subtitle={t("classpathSubtitle")} step="E" />
      <div className="classpath-list">{settings.extra_classpath.map(path => <div key={path}><Archive size={15}/><span>{path}</span><button onClick={() => removeClasspath(path)}><Trash2 size={14}/></button></div>)}{!settings.extra_classpath.length && <p>{t("noManualJar")}</p>}</div>
      <button className="secondary-button add-button" onClick={addClasspath}><Plus size={14}/> {t("addJars")}</button>
    </section>

    <section className="data-card"><Database size={18}/><div><strong>{t("dataFolder")}</strong><span>{status?.app_dir || "Munpack"}</span></div><button className="text-button" onClick={() => invoke("open_app_folder")}>{t("open")}</button></section>
  </div>;
}

function Segmented({ value, options, onChange }: { value: string; options: { value: string; label: string; detail: string }[]; onChange: (value: string) => void }) {
  return <div className={`segmented columns-${options.length}`}>{options.map(option => <button className={value === option.value ? "selected" : ""} key={option.value} onClick={() => onChange(option.value)}><span>{value === option.value && <Check size={13}/>}<strong>{option.label}</strong></span><small>{option.detail}</small></button>)}</div>;
}
