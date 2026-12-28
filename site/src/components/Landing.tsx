import { useEffect, useRef, useState } from "react";
import { Download } from "lucide-react";
import { LogoMark } from "./LogoMark";
import Features from "./Features";
import Screens from "./Screens";
import Community from "./Community";
import Footer from "./Footer";

type Os = "windows" | "linux";

const RELEASES = "https://github.com/NetoTTT/mixcue/releases/latest";

type VersionInfo = {
  version: string;
  date: string;
  url: string;
  assets: Partial<Record<"windows_installer" | "windows_portable" | "linux_appimage" | "linux_deb", string>>;
};

function useVersion(): VersionInfo | null {
  const [info, setInfo] = useState<VersionInfo | null>(null);
  useEffect(() => {
    fetch(`${import.meta.env.BASE_URL}version.json`, { cache: "no-cache" })
      .then((r) => (r.ok ? r.json() : null))
      .then(setInfo)
      .catch(() => setInfo(null));
  }, []);
  return info;
}

function detectOs(): Os {
  return /linux|x11/i.test(navigator.userAgent) && !/android/i.test(navigator.userAgent) ? "linux" : "windows";
}

export function WaveBackground() {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current!;
    const ctx = canvas.getContext("2d")!;
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    let frame = 0;
    let raf = 0;
    let w = 0;
    let h = 0;

    const resize = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      w = canvas.clientWidth;
      h = canvas.clientHeight;
      canvas.width = w * dpr;
      canvas.height = h * dpr;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };

    const lines = 14;
    const draw = () => {
      const t = frame / 60;
      ctx.clearRect(0, 0, w, h);
      for (let i = 0; i < lines; i++) {
        const p = i / (lines - 1);
        const mid = h * (0.5 + (p - 0.5) * 0.55);
        const amp = h * 0.06 * Math.sin(Math.PI * p) + 6;
        ctx.beginPath();
        for (let x = 0; x <= w; x += 8) {
          const u = x / w;
          const env = Math.sin(Math.PI * u) ** 1.5;
          const y = mid
            + Math.sin(u * 9 + t * 0.9 + i * 0.45) * amp * env
            + Math.sin(u * 23 - t * 1.6 + i) * amp * 0.25 * env;
          x === 0 ? ctx.moveTo(x, y) : ctx.lineTo(x, y);
        }
        const lime = i === Math.floor(lines / 2);
        ctx.strokeStyle = lime ? "rgba(199,243,107,0.9)" : `rgba(245,243,236,${0.05 + 0.1 * Math.sin(Math.PI * p)})`;
        ctx.lineWidth = lime ? 2 : 1;
        ctx.stroke();
      }
      frame++;
      if (!reduced && !document.hidden) raf = requestAnimationFrame(draw);
    };

    const onVisible = () => {
      cancelAnimationFrame(raf);
      if (!document.hidden) raf = requestAnimationFrame(draw);
    };

    resize();
    draw();
    window.addEventListener("resize", resize);
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("resize", resize);
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, []);

  return <canvas ref={ref} className="landing-bg" aria-hidden="true" />;
}

export default function Landing() {
  const [os, setOs] = useState<Os>(detectOs);
  const info = useVersion();
  const assets = info?.assets ?? {};
  const fallback = info?.url ?? RELEASES;
  const primary = (os === "windows" ? assets.windows_installer : assets.linux_appimage) ?? fallback;
  const secondary = os === "windows" ? assets.windows_portable : assets.linux_deb;

  return (
    <>
    <section className="landing">
      <a className="corner-github" href="https://github.com/NetoTTT/mixcue" target="_blank" rel="noreferrer" aria-label="MixCue on GitHub">
        <svg viewBox="0 0 16 16" aria-hidden="true"><path fill="currentColor" d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0016 8c0-4.42-3.58-8-8-8z"/></svg>
      </a>
      <div className="landing-center">
        <div className="landing-brand">
          <LogoMark />
          <h1>Mix<span>Cue</span></h1>
        </div>
        <p className="landing-tagline">Sounds straight into your microphone.</p>
        <div className="landing-download">
          <div className="os-switch" role="tablist" aria-label="Operating system">
            {(["windows", "linux"] as const).map((o) => (
              <button key={o} type="button" role="tab" aria-selected={os === o} className={os === o ? "is-active" : ""} onClick={() => setOs(o)}>
                {o === "windows" ? "Windows" : "Linux"}
              </button>
            ))}
          </div>
          <a className="landing-cta" href={primary} rel="noreferrer">
            <Download size={17} />
            Download for {os === "windows" ? "Windows" : "Linux"}
          </a>
          <small>
            {info && <>v{info.version} · </>}
            {secondary ? (
              <a href={secondary} rel="noreferrer">{os === "windows" ? "Portable .exe" : ".deb package"}</a>
            ) : (
              <a href={fallback} target="_blank" rel="noreferrer">All downloads</a>
            )}
            {" · Free and open source"}
          </small>
        </div>
      </div>
    </section>
      <Features />
      <Screens />
      <div className="closing">
        <Community />
        <Footer />
      </div>
    </>
  );
}
