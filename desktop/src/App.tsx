import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { LANGUAGE_CATALOG, MODEL_CATALOG } from "./lib/catalog";
import type {
  AppSettings,
  DictationStatus,
  ModelDownloadProgress,
  PermissionsStatus,
} from "./types";

const DEFAULT_SETTINGS: AppSettings = {
  engineMode: "tinyasr",
  selectedModelId: "tinyasr-fa",
  languageCode: "fa",
  hotkey: "CommandOrControl+Shift+Space",
  numThreads: 4,
  autoPaste: true,
  autoCopy: true,
  themeMode: "dark",
  geminiApiKey: "",
  groqApiKey: "",
};

const EMPTY_STATUS: DictationStatus = {
  state: "idle",
  committedText: "",
  previewText: "",
  fullText: "",
  lastError: null,
};

const HOTKEY_PRESETS = [
  { label: "Cmd/Ctrl + Shift + Space", value: "CommandOrControl+Shift+Space" },
  { label: "Option/Alt + Space", value: "Alt+Space" },
  { label: "Cmd/Ctrl + Option + Space", value: "CommandOrControl+Alt+Space" },
];

function keyEventToAccelerator(e: KeyboardEvent): string | null {
  const mods: string[] = [];
  if (e.metaKey || e.ctrlKey) mods.push("CommandOrControl");
  if (e.altKey) mods.push("Alt");
  if (e.shiftKey) mods.push("Shift");

  const k = e.key;
  if (["Meta", "Control", "Alt", "Shift"].includes(k)) return null;
  if (mods.length === 0) return null;

  let keyPart = k.toUpperCase();
  if (k === " ") keyPart = "Space";
  else if (k.startsWith("Arrow")) keyPart = k.replace("Arrow", "");
  else if (k.length === 1) keyPart = k.toUpperCase();

  return [...mods, keyPart].join("+");
}

export default function App() {
  const [settings, setSettings] = useState<AppSettings>(DEFAULT_SETTINGS);
  const [status, setStatus] = useState<DictationStatus>(EMPTY_STATUS);
  const [installedIds, setInstalledIds] = useState<Set<string>>(new Set());
  const [downloads, setDownloads] = useState<Record<string, ModelDownloadProgress>>({});
  const [micLevel, setMicLevel] = useState(0);
  const [permissions, setPermissions] = useState<PermissionsStatus | null>(null);
  const [capturingHotkey, setCapturingHotkey] = useState(false);
  const [hotkeyMessage, setHotkeyMessage] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  async function refreshInstalled() {
    try {
      const ids = await invoke<string[]>("get_installed_models");
      setInstalledIds(new Set(ids));
    } catch {
      // Ignore outside Tauri runtime.
    }
  }

  async function refreshPermissions() {
    try {
      const perms = await invoke<PermissionsStatus>("get_permissions_status");
      setPermissions(perms);
    } catch {
      // Ignore outside Tauri runtime.
    }
  }

  useEffect(() => {
    invoke<AppSettings>("get_settings").then(setSettings).catch(() => {});
    invoke<DictationStatus>("get_dictation_status").then(setStatus).catch(() => {});
    refreshInstalled();
    refreshPermissions();

    const unlistenDictation = listen<DictationStatus>("dictation-update", (event) => {
      setStatus(event.payload);
      if (event.payload.lastError) {
        setErrorMsg(event.payload.lastError);
      }
    });

    const unlistenDownload = listen<ModelDownloadProgress>(
      "model-download-progress",
      (event) => {
        const payload = event.payload;
        setDownloads((prev) => ({ ...prev, [payload.modelId]: payload }));
        if (payload.done) {
          refreshInstalled();
          if (payload.error) {
            setErrorMsg(payload.error);
          }
        }
      },
    );

    const unlistenMic = listen<number>("mic-level", (event) => {
      setMicLevel(event.payload);
    });

    return () => {
      unlistenDictation.then((fn) => fn()).catch(() => {});
      unlistenDownload.then((fn) => fn()).catch(() => {});
      unlistenMic.then((fn) => fn()).catch(() => {});
    };
  }, []);

  useEffect(() => {
    if (!permissions) return;
    const allGranted =
      permissions.microphone === "granted" && permissions.accessibility;
    if (allGranted) return;
    const timer = window.setInterval(refreshPermissions, 1500);
    return () => window.clearInterval(timer);
  }, [permissions]);

  useEffect(() => {
    if (!capturingHotkey) return;
    const onKeyDown = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setCapturingHotkey(false);
        return;
      }
      const accel = keyEventToAccelerator(e);
      if (accel) {
        setCapturingHotkey(false);
        applyHotkey(accel);
      }
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [capturingHotkey]);

  async function updateSettings(patch: Partial<AppSettings>) {
    const next = { ...settings, ...patch };
    setSettings(next);
    try {
      await invoke("save_settings", { settings: next });
    } catch {
      // Ignore outside Tauri runtime.
    }
  }

  async function applyHotkey(hotkey: string) {
    setErrorMsg(null);
    setHotkeyMessage(null);
    try {
      const saved = await invoke<string>("set_hotkey", { hotkey });
      setSettings((prev) => ({ ...prev, hotkey: saved }));
      setHotkeyMessage(`میانبر فعال شد: ${saved}`);
    } catch (err) {
      setErrorMsg(typeof err === "string" ? err : String(err));
    }
  }

  async function toggleDictation() {
    setErrorMsg(null);
    setBusy(true);
    try {
      const updated = await invoke<DictationStatus>("toggle_dictation");
      setStatus(updated);
      if (updated.state === "idle") {
        setMicLevel(0);
        if (settings.autoCopy && updated.fullText.trim()) {
          await navigator.clipboard.writeText(updated.fullText.trim()).catch(() => {});
        }
      }
    } catch (err) {
      setErrorMsg(typeof err === "string" ? err : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function handleDownload(modelId: string) {
    setErrorMsg(null);
    setDownloads((prev) => ({
      ...prev,
      [modelId]: {
        modelId,
        progress: 0.02,
        statusText: "Starting download...",
        done: false,
        error: null,
      },
    }));
    try {
      await invoke("download_model", { modelId });
      await refreshInstalled();
      await updateSettings({ selectedModelId: modelId, engineMode: "tinyasr" });
    } catch (err) {
      setErrorMsg(typeof err === "string" ? err : String(err));
    }
  }

  async function handleDelete(modelId: string) {
    setErrorMsg(null);
    try {
      await invoke("delete_model", { modelId });
      await refreshInstalled();
    } catch (err) {
      setErrorMsg(typeof err === "string" ? err : String(err));
    }
  }

  async function copyTranscript() {
    const text = status.fullText.trim();
    if (!text) return;
    await navigator.clipboard.writeText(text).catch(() => {});
  }

  async function handleRequestMic() {
    setErrorMsg(null);
    await invoke("request_mic_permission").catch(() => {});
    await refreshPermissions();
  }

  async function handleRequestAccessibility() {
    setErrorMsg(null);
    await invoke("request_accessibility_permission").catch(() => {});
    await refreshPermissions();
  }

  async function openMicSettings() {
    await invoke("open_mic_settings").catch(() => {});
  }

  async function openAccessibilitySettings() {
    await invoke("open_accessibility_settings").catch(() => {});
  }

  async function testOverlay() {
    setErrorMsg(null);
    await invoke("trigger_overlay").catch(() => {});
  }

  const isRecording = status.state === "recording";
  const selectedInstalled = installedIds.has(settings.selectedModelId);
  const tinyAsrModels = MODEL_CATALOG.filter((m) => m.arch === "tinyasr");
  const micGranted = !permissions || permissions.microphone === "granted";
  const accessibilityGranted = !permissions || permissions.accessibility;
  const needsPermissions = Boolean(
    permissions && (!micGranted || !accessibilityGranted),
  );

  return (
    <main className="app" dir="rtl">
      <header className="header" dir="ltr">
        <div className="brand">
          <span className={`brand-dot${isRecording ? " recording" : ""}`} />
          <h1>Yaz Desktop</h1>
        </div>
        <span className="badge">Offline · Menu Bar</span>
      </header>

      {errorMsg && <p className="error-text">{errorMsg}</p>}

      {needsPermissions && permissions && (
        <section className="card">
          <div className="card-head">
            <span className="card-title">۰. راه‌اندازی اولیه و مجوزها</span>
            <span className="step-pill warn">نیاز به تأیید</span>
          </div>
          <p className="note">
            برای اینکه Yaz بدون مشکل صدات رو بشنوه و متن رو مستقیم توی هر فیلدی Paste کنه، همین یک‌بار این دو مجوز رو فعال کن:
          </p>
          <div className="perm-list">
            <div className="perm-row">
              <div>
                <div className="perm-title">دسترسی میکروفون (Microphone)</div>
                <div className="perm-desc">برای ضبط صدا و تبدیل گفتار به متن به‌صورت آفلاین</div>
              </div>
              {micGranted ? (
                <span className="step-pill done">تأیید شده ✓</span>
              ) : (
                <button type="button" className="btn btn-primary" onClick={handleRequestMic}>
                  {permissions.microphone === "denied" ? "باز کردن تنظیمات" : "تأیید دسترسی"}
                </button>
              )}
            </div>

            <div className="perm-row">
              <div>
                <div className="perm-title">دسترسی Accessibility</div>
                <div className="perm-desc">برای Paste خودکار متن در فیلد فعال سایر برنامه‌ها</div>
              </div>
              {accessibilityGranted ? (
                <span className="step-pill done">تأیید شده ✓</span>
              ) : (
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={handleRequestAccessibility}
                >
                  فعال‌سازی
                </button>
              )}
            </div>
          </div>
        </section>
      )}

      {/* Step 1: Test Mic & Live Dictation */}
      <section className="card">
        <div className="card-head">
          <span className="card-title">۱. تست میکروفون و تبدیل گفتار</span>
          <span className={`step-pill${selectedInstalled ? " done" : ""}`}>
            {isRecording ? "در حال ضبط" : selectedInstalled ? "آماده تست" : "نیاز به مدل"}
          </span>
        </div>

        <div className="row">
          <div className="actions-row">
            <select
              className="select"
              value={settings.languageCode}
              onChange={(e) => updateSettings({ languageCode: e.target.value })}
            >
              {LANGUAGE_CATALOG.map((lang) => (
                <option key={lang.code || "auto"} value={lang.code}>
                  {lang.label}
                </option>
              ))}
            </select>
            <button type="button" className="btn" onClick={openMicSettings}>
              مجوز میکروفون
            </button>
          </div>

          <div className="actions-row">
            {status.fullText.trim() && (
              <>
                <button type="button" className="btn" onClick={copyTranscript}>
                  کپی متن
                </button>
                <button type="button" className="btn" onClick={() => setStatus(EMPTY_STATUS)}>
                  پاک کردن
                </button>
              </>
            )}
            <button
              type="button"
              className={`btn ${isRecording ? "btn-danger" : "btn-primary"}`}
              disabled={busy || (!isRecording && !selectedInstalled)}
              onClick={toggleDictation}
            >
              {busy ? "..." : isRecording ? "توقف" : "شروع تست"}
            </button>
          </div>
        </div>

        <div className="meter-track" title="Live microphone level">
          <div
            className="meter-fill"
            style={{ width: `${Math.round(micLevel * 100)}%` }}
          />
        </div>

        <div className="transcript-box" dir="auto">
          {status.committedText || status.previewText ? (
            <>
              <span>{status.committedText}</span>
              {status.committedText && status.previewText ? " " : ""}
              {status.previewText && (
                <span className="transcript-preview">{status.previewText}</span>
              )}
            </>
          ) : (
            <span className="transcript-placeholder">
              {selectedInstalled
                ? "روی «شروع تست» بزن و صحبت کن؛ نوار سبز بالا باید با صدای تو حرکت کنه."
                : "اول از بخش پایین یک مدل آفلاین دانلود کن."}
            </span>
          )}
        </div>
      </section>

      {/* Step 2: Global Shortcut */}
      <section className="card">
        <div className="card-head">
          <span className="card-title">۲. میانبر ظاهر شدن اپ (Global Shortcut)</span>
          <span className="step-pill done">فعال</span>
        </div>

        <div className="row">
          <div className={`shortcut-box${capturingHotkey ? " recording" : ""}`} dir="ltr">
            {capturingHotkey ? "کلیدها را فشار بده... (Esc انصراف)" : settings.hotkey}
          </div>
          <button
            type="button"
            className={`btn ${capturingHotkey ? "btn-danger" : "btn-primary"}`}
            onClick={() => setCapturingHotkey((v) => !v)}
          >
            {capturingHotkey ? "انصراف" : "ثبت میانبر جدید"}
          </button>
        </div>

        <div className="actions-row">
          {HOTKEY_PRESETS.map((preset) => (
            <button
              key={preset.value}
              type="button"
              className="btn"
              onClick={() => applyHotkey(preset.value)}
            >
              {preset.label}
            </button>
          ))}
        </div>

        <div className="actions-row">
          <button type="button" className="btn btn-primary" onClick={testOverlay}>
            تست پاپ‌آپ شناور
          </button>
          <button type="button" className="btn" onClick={openAccessibilitySettings}>
            مجوز Accessibility (برای Paste خودکار)
          </button>
        </div>

        {hotkeyMessage && <p className="info-text">{hotkeyMessage}</p>}
        <p className="note">
          با زدن میانبر از هر جایی، یک نوار شناور مثل Hex / Gemini پایین صفحه ظاهر میشه، شروع به گوش دادن می‌کنه و با زدن دوباره میانبر (یا ✓) متن رو توی فیلد فعال Paste می‌کنه.
        </p>
      </section>

      {/* Step 3: Offline Models */}
      <section className="card">
        <div className="card-head">
          <span className="card-title">۳. دانلود و انتخاب مدل آفلاین (TinyASR)</span>
          <span className={`step-pill${selectedInstalled ? " done" : ""}`}>
            {installedIds.size} مدل نصب‌شده
          </span>
        </div>

        <div className="model-list">
          {tinyAsrModels.map((model) => {
            const selected = settings.selectedModelId === model.id;
            const installed = installedIds.has(model.id);
            const dl = downloads[model.id];
            const downloading = dl && !dl.done;

            return (
              <div
                key={model.id}
                className={`model-item${selected ? " selected" : ""}`}
              >
                <div
                  className="model-main"
                  onClick={() => {
                    updateSettings({
                      selectedModelId: model.id,
                      engineMode: "tinyasr",
                    });
                  }}
                >
                  <div className="model-name">
                    <span>{model.displayName}</span>
                    <span className={`model-badge${installed ? "" : " muted"}`}>
                      {installed ? (selected ? "SELECTED" : "INSTALLED") : model.badge}
                    </span>
                  </div>
                  <div className="model-desc">{model.description}</div>
                  {downloading && (
                    <>
                      <div className="progress-track">
                        <div
                          className="progress-fill"
                          style={{ width: `${Math.round(dl.progress * 100)}%` }}
                        />
                      </div>
                      <div className="note">{dl.statusText}</div>
                    </>
                  )}
                </div>

                <div className="model-actions">
                  {!installed && (
                    <button
                      type="button"
                      className="btn btn-primary"
                      disabled={Boolean(downloading)}
                      onClick={() => handleDownload(model.id)}
                    >
                      {downloading ? "..." : "دانلود"}
                    </button>
                  )}
                  {installed && !selected && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() =>
                        updateSettings({
                          selectedModelId: model.id,
                          engineMode: "tinyasr",
                        })
                      }
                    >
                      انتخاب
                    </button>
                  )}
                  {installed && (
                    <button
                      type="button"
                      className="btn"
                      disabled={isRecording}
                      onClick={() => handleDelete(model.id)}
                    >
                      حذف
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      </section>
    </main>
  );
}
