/**
 * TFT Display — preset animations, custom image upload, factory reset.
 */
import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { Badge, Button, Card, ErrorBanner, Toggle } from "../components/ui";
import { PageHeader } from "../components/Layout";
import { formatError } from "../errors";
import { useCapabilities } from "../capabilities";

interface TftPresetInfo {
  id: string;
  display_name: string;
  description: string;
  frame_count: number;
  total_ms: number;
}

type FitMode = "fill" | "contain" | "stretch";

interface NowPlayingTftInfo {
  supported: boolean;
  enabled: boolean;
  status: {
    running: boolean;
    source: string | null;
    title: string | null;
    artist: string | null;
    is_playing: boolean;
  };
  background: { close_to_tray: boolean; launch_at_login: boolean };
}

function formatDuration(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  const s = ms / 1000;
  if (s < 60) return `${s.toFixed(1)} s`;
  const m = Math.floor(s / 60);
  return `${m}m ${Math.round(s - m * 60)}s`;
}

function basename(path: string): string {
  const parts = path.split(/[/\\]/);
  return parts[parts.length - 1] ?? path;
}

/**
 * Now-Playing on the TFT: mirrors whatever Windows' media session reports
 * (Spotify, YouTube in a browser, …) onto the panel — album art, track,
 * artist, progress bar. The backend loop runs independently of this view;
 * the card just reads status and flips settings.
 */
function NowPlayingCard({ onError }: { onError: (msg: string | null) => void }) {
  const [info, setInfo] = useState<NowPlayingTftInfo | null>(null);
  const [busy, setBusy] = useState(false);

  const refresh = useCallback(() => {
    invoke<NowPlayingTftInfo>("now_playing_tft_info")
      .then(setInfo)
      .catch(() => {
        /* backend not ready yet — next poll retries */
      });
  }, []);

  // Poll while mounted so the "what's playing" line tracks the music.
  useEffect(() => {
    refresh();
    const id = setInterval(refresh, 2000);
    return () => clearInterval(id);
  }, [refresh]);

  async function run(action: () => Promise<unknown>) {
    setBusy(true);
    onError(null);
    try {
      await action();
      refresh();
    } catch (e) {
      onError(formatError(e));
    } finally {
      setBusy(false);
    }
  }

  const enabled = info?.enabled ?? false;
  const status = info?.status;
  const trackLine = !status?.running
    ? null
    : status.title
      ? `${status.is_playing ? "▶" : "⏸"} ${status.title}${status.artist ? ` — ${status.artist}` : ""}${status.source ? ` · ${status.source}` : ""}`
      : "Nothing playing right now — start some music and the panel follows.";

  return (
    <Card
      title={
        <span className="inline-flex items-center gap-2">
          <span>Now Playing</span>
          <Badge tone="neutral">New</Badge>
        </span>
      }
    >
      <p className="text-sm text-fg-2">
        Shows the music you're playing — Spotify, YouTube in a browser, any app with Windows media
        controls — on the TFT with album art, track, and artist. The panel updates only when the
        media changes (new track, pause/resume, new art), so it stays rock-steady in between.
      </p>

      {info && !info.supported && (
        <p className="mt-3 text-sm text-warn">Only available on Windows builds.</p>
      )}

      <div className="mt-4 flex flex-col gap-3">
        <Toggle
          checked={enabled}
          disabled={busy || !info?.supported}
          onChange={(v) => void run(() => invoke("now_playing_tft_set_enabled", { enabled: v }))}
        >
          Show now playing on the TFT
        </Toggle>

        {enabled && trackLine && (
          <p className="rounded-md border border-line bg-surface-raised px-3 py-2 text-sm text-fg-1">
            {trackLine}
          </p>
        )}

        {info?.supported && (
          <>
            <div className="mt-1 border-t border-line pt-3">
              <p className="text-xs uppercase tracking-wider text-fg-3">Keep it running</p>
              <div className="mt-2 flex flex-col gap-2">
                <Toggle
                  checked={info.background.close_to_tray}
                  disabled={busy}
                  onChange={(v) =>
                    void run(() =>
                      invoke("set_background_settings", {
                        closeToTray: v,
                        launchAtLogin: info.background.launch_at_login,
                      }),
                    )
                  }
                >
                  Keep running in the tray when the window is closed
                </Toggle>
                <Toggle
                  checked={info.background.launch_at_login}
                  disabled={busy}
                  onChange={(v) =>
                    void run(() =>
                      invoke("set_background_settings", {
                        closeToTray: info.background.close_to_tray,
                        launchAtLogin: v,
                      }),
                    )
                  }
                >
                  Start with Windows (hidden in the tray)
                </Toggle>
              </div>
              <p className="mt-3 text-xs text-fg-3">
                The keyboard can't fetch music data on its own, so the app pushes frames in the
                background — enable both switches above and it keeps working with the window
                closed. Needs the USB cable or the 2.4 GHz dongle; Bluetooth can't carry TFT
                uploads.
              </p>
            </div>
          </>
        )}
      </div>
    </Card>
  );
}

export function Tft() {
  const caps = useCapabilities();
  const [presets, setPresets] = useState<TftPresetInfo[] | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [info, setInfo] = useState<string | null>(null);
  const [fit, setFit] = useState<FitMode>("fill");

  useEffect(() => {
    invoke<TftPresetInfo[]>("list_tft_presets")
      .then((list) => {
        setPresets(list);
        if (list.length > 0) setSelected(list[0].id);
      })
      .catch((e) => setErr(formatError(e)));
  }, []);

  async function applyPreset() {
    if (!selected) return;
    setBusy(true);
    setErr(null);
    setInfo(null);
    try {
      await invoke("apply_tft_preset", { id: selected });
      const p = presets?.find((x) => x.id === selected);
      setInfo(
        p
          ? `Uploaded ${p.display_name} (${p.frame_count} frame${p.frame_count === 1 ? "" : "s"}, ${formatDuration(p.total_ms)}). Watch the TFT.`
          : "Uploaded. Watch the TFT.",
      );
    } catch (e) {
      setErr(formatError(e));
    } finally {
      setBusy(false);
    }
  }

  async function uploadImage() {
    setBusy(true);
    setErr(null);
    setInfo(null);
    try {
      const path = await openDialog({
        multiple: false,
        directory: false,
        filters: [{ name: "Image", extensions: ["png", "jpg", "jpeg", "gif"] }],
      });
      if (typeof path !== "string") return;
      await invoke("apply_tft_image", { path, fit });
      setInfo(`Uploaded ${basename(path)} (fit: ${fit}). Watch the TFT.`);
    } catch (e) {
      setErr(formatError(e));
    } finally {
      setBusy(false);
    }
  }

  async function factoryDefault() {
    setBusy(true);
    setErr(null);
    setInfo(null);
    try {
      await invoke("tft_factory_default");
      setInfo("Restored firmware-default animation.");
    } catch (e) {
      setErr(formatError(e));
    } finally {
      setBusy(false);
    }
  }

  const current = presets?.find((p) => p.id === selected);

  return (
    <>
      <PageHeader
        title="TFT Display"
        description="Pick a preset, upload your own still or GIF, or restore the factory animation."
        action={
          <div className="flex items-center gap-2">
            {caps.can_tft_builtin && (
              <Button variant="ghost" onClick={() => void factoryDefault()} disabled={busy}>
                Factory Default
              </Button>
            )}
            {current && (
              <Button variant="primary" onClick={() => void applyPreset()} disabled={busy || !selected}>
                {busy ? "Working…" : `Apply · ${current.display_name}`}
              </Button>
            )}
          </div>
        }
      />

      <ErrorBanner>{err}</ErrorBanner>

      <div className="grid gap-6">
        <NowPlayingCard onError={setErr} />

        <Card title={<span className="inline-flex items-center gap-2"><span>Custom image</span><Badge tone="neutral">Beta</Badge></span>}>
          <p className="text-sm text-fg-2">
            Pick a PNG, JPEG, or GIF — decoded, resized to 128×128, quantised to RGB565, and uploaded.
          </p>
          <div className="mt-3 flex flex-wrap items-center gap-3">
            <Button variant="primary" onClick={() => void uploadImage()} disabled={busy}>
              {busy ? "Working…" : "Choose image…"}
            </Button>
            <div className="inline-flex overflow-hidden rounded-md border border-line">
              {(["fill", "contain", "stretch"] as FitMode[]).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  onClick={() => setFit(mode)}
                  disabled={busy}
                  className={[
                    "px-3 py-1.5 text-xs font-medium uppercase tracking-wider transition",
                    fit === mode ? "bg-accent-500/30 text-fg-0" : "bg-surface-raised text-fg-2 hover:bg-surface-elevated",
                  ].join(" ")}
                >
                  {mode}
                </button>
              ))}
            </div>
          </div>
        </Card>

        <Card title={<span className="inline-flex items-center gap-2"><span>Presets</span><Badge tone="neutral">Beta</Badge></span>}>
          {presets === null ? (
            <p className="text-sm text-fg-3">Loading presets…</p>
          ) : (
            <div className="mt-2 grid grid-cols-1 gap-2 sm:grid-cols-2">
              {presets.map((p) => {
                const isActive = p.id === selected;
                return (
                  <button
                    key={p.id}
                    type="button"
                    onClick={() => setSelected(p.id)}
                    className={[
                      "flex flex-col items-start rounded-lg border px-3 py-2.5 text-left transition",
                      isActive ? "border-accent-500/60 bg-accent-500/15 text-fg-0" : "border-line bg-surface-raised text-fg-1 hover:border-line-strong",
                    ].join(" ")}
                  >
                    <span className="flex w-full items-center justify-between">
                      <span className="font-medium">{p.display_name}</span>
                      <span className="text-[10px] uppercase tracking-wider text-fg-3">
                        {p.frame_count} fr · {formatDuration(p.total_ms)}
                      </span>
                    </span>
                    <span className="mt-1 text-xs text-fg-2">{p.description}</span>
                  </button>
                );
              })}
            </div>
          )}
        </Card>

        {info && (
          <Card title="Status">
            <p className="text-sm text-fg-1">{info}</p>
          </Card>
        )}
      </div>
    </>
  );
}
