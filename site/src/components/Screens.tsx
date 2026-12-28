import { useEffect, useRef, useState } from "react";

const SHOTS = [
  { src: `${import.meta.env.BASE_URL}screens/library.png`, title: "Your sounds", text: "Every sound with its key, mode and volume. Click or press the key to play." },
  { src: `${import.meta.env.BASE_URL}screens/grid.png`, title: "Grid view", text: "Big pads when you want to play by mouse." },
  { src: `${import.meta.env.BASE_URL}screens/lists.png`, title: "Lists and folders", text: "Add whole folders and build lists for each game or server." },
  { src: `${import.meta.env.BASE_URL}screens/settings.png`, title: "Settings", text: "Auto gain, hear yourself and the virtual microphone in one place." },
];

function Shot({ src, alt, visible }: { src: string; alt: string; visible: boolean }) {
  const [missing, setMissing] = useState(false);
  return (
    <div className={`story-shot ${visible ? "is-visible" : ""}`} aria-hidden={!visible}>
      {missing ? (
        <div className="shot-placeholder">
          <span>{alt}</span>
          <small>{src}</small>
        </div>
      ) : (
        <img src={src} alt={alt} onError={() => setMissing(true)} />
      )}
    </div>
  );
}

export default function Screens() {
  const ref = useRef<HTMLElement>(null);
  const [active, setActive] = useState(0);
  const [progress, setProgress] = useState(0);

  useEffect(() => {
    let raf = 0;
    const update = () => {
      raf = 0;
      const el = ref.current;
      if (!el) return;
      const rect = el.getBoundingClientRect();
      const total = el.offsetHeight - window.innerHeight;
      const p = total > 0 ? Math.min(1, Math.max(0, -rect.top / total)) : 0;
      setProgress(p);
      setActive(Math.min(SHOTS.length - 1, Math.floor(p * SHOTS.length)));
    };
    const onScroll = () => {
      if (!raf) raf = requestAnimationFrame(update);
    };
    update();
    window.addEventListener("scroll", onScroll, { passive: true });
    window.addEventListener("resize", onScroll);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener("scroll", onScroll);
      window.removeEventListener("resize", onScroll);
    };
  }, []);

  const goTo = (i: number) => {
    const el = ref.current;
    if (!el) return;
    const total = el.offsetHeight - window.innerHeight;
    window.scrollTo({ top: el.offsetTop + (total * (i + 0.5)) / SHOTS.length, behavior: "smooth" });
  };

  return (
    <section className="story" id="screens" ref={ref} style={{ height: `${SHOTS.length * 100}vh` }}>
      <div className="story-sticky">
        <div className="story-inner">
          <h2 className="screens-title">
            See it <em>in action.</em>
          </h2>
          <div className="screens-stage">
            <div className="screens-frame">
              <div className="screens-titlebar" aria-hidden="true">
                <i />
                <i />
                <i />
              </div>
              <div className="screens-image">
                {SHOTS.map((s, i) => (
                  <Shot key={s.src} src={s.src} alt={s.title} visible={i === active} />
                ))}
              </div>
              <div className="story-progress" aria-hidden="true">
                <i style={{ transform: `scaleX(${progress})` }} />
              </div>
            </div>
            <div className="screens-side">
              {SHOTS.map((s, i) => (
                <button key={s.src} type="button" className={`screens-tab ${i === active ? "is-active" : ""}`} onClick={() => goTo(i)}>
                  <span className="screens-tab__num">{String(i + 1).padStart(2, "0")}</span>
                  <span>
                    <strong>{s.title}</strong>
                    <small>{s.text}</small>
                  </span>
                </button>
              ))}
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
