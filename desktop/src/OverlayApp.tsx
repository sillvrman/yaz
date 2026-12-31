import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { DictationStatus } from "./types";

const EMPTY: DictationStatus = {
  state: "idle",
  committedText: "",
  previewText: "",
  fullText: "",
  lastError: null,
};

const BAR_WEIGHTS = [0.45, 0.85, 1.0, 0.72, 0.5];

export default function OverlayApp() {
  const [status, setStatus] = useState<DictationStatus>(EMPTY);
  const [micLevel, setMicLevel] = useState(0);
  const actionPendingRef = useRef(false);

  useEffect(() => {
    document.documentElement.classList.add("overlay-mode");
    document.body.classList.add("overlay-mode");

    const unlistenDictation = listen<DictationStatus>("dictation-update", (event) => {
      if (event.payload.state === "recording") {
        actionPendingRef.current = false;
      }
      setStatus(event.payload);
    });
    const unlistenMic = listen<number>("mic-level", (event) => {
      setMicLevel(event.payload);
    });

    return () => {
      document.documentElement.classList.remove("overlay-mode");
      document.body.classList.remove("overlay-mode");
      unlistenDictation.then((fn) => fn()).catch(() => {});
      unlistenMic.then((fn) => fn()).catch(() => {});
    };
  }, []);

  async function handleCancel() {
    if (actionPendingRef.current) return;
    actionPendingRef.current = true;
    setMicLevel(0);
    setStatus(EMPTY);
    await invoke("cancel_dictation").catch(() => {});
  }

  async function handleFinish() {
    if (actionPendingRef.current) return;
    actionPendingRef.current = true;
    setMicLevel(0);
    setStatus(EMPTY);
    await invoke("finish_and_paste").catch(() => {});
  }

  const hasText = Boolean(status.committedText || status.previewText);

  return (
    <div className="overlay-shell">
      <div className="overlay-pill">
        <div className="overlay-top">
          <div className="overlay-status">
            <span className="overlay-dot" />
            <div className="overlay-bars" aria-hidden="true">
              {BAR_WEIGHTS.map((w, idx) => {
                const h = Math.max(4, Math.min(20, 4 + micLevel * 18 * w));
                return <span key={idx} className="overlay-bar" style={{ height: `${h}px` }} />;
              })}
            </div>
          </div>

          <div className="overlay-actions">
            <button
              type="button"
              className="overlay-btn overlay-cancel"
              onMouseDown={(e) => {
                e.preventDefault();
                handleCancel();
              }}
              title="Cancel (discard)"
            >
              ✕
            </button>
            <button
              type="button"
              className="overlay-btn overlay-done"
              onMouseDown={(e) => {
                e.preventDefault();
                handleFinish();
              }}
              title="Stop & Paste"
            >
              ✓
            </button>
          </div>
        </div>

        <div className="overlay-transcript" dir="auto">
          {hasText ? (
            <>
              <span>{status.committedText}</span>
              {status.committedText && status.previewText ? " " : ""}
              {status.previewText && (
                <span className="transcript-preview">{status.previewText}</span>
              )}
            </>
          ) : (
            <span className="overlay-placeholder">در حال گوش دادن...</span>
          )}
        </div>
      </div>
    </div>
  );
}
