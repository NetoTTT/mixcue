const FEATURES = [
  {
    title: "Hold to play",
    text: "Press a key and the sound plays. Let go and it stops instantly. Toggle and one-shot modes are there too, chosen per sound.",
  },
  {
    title: "Your voice stays in",
    text: "Your real microphone passes through MixCue together with the sounds, with automatic gain and a limiter so nothing clips.",
  },
  {
    title: "Plug and play",
    text: "The virtual microphone is set up for you. On Windows it is one click; on Linux nothing needs to be installed.",
  },
  {
    title: "Light on your PC",
    text: "Written in Rust. Low CPU and memory, so it stays out of the way of your game.",
  },
];

const SPECS = [
  { label: "Formats", value: "WAV · MP3 · OGG · FLAC · M4A · Opus" },
  { label: "Platforms", value: "Windows 10/11 · Linux" },
  { label: "Works with", value: "Discord, games, calls: any app that lets you choose a microphone" },
  { label: "Virtual mic", value: "VB-Cable on Windows, downloaded from VB-Audio. Built in on Linux" },
  { label: "License", value: "GPL-3.0, free and open source" },
];

export default function Features() {
  return (
    <section className="features" id="features">
      <div className="features-inner">
        <h2 className="features-title">
          A soundboard,
          <br />
          <em>built for your mic.</em>
        </h2>
        <p className="features-lede">
          MixCue plays sounds straight into your microphone. Pick "MixCue" as your mic in Discord or a game and your friends hear
          your voice and the sounds together.
        </p>

        <div className="features-grid">
          <ol className="feature-list">
            {FEATURES.map((f, i) => (
              <li key={f.title} className="feature-card">
                <span className="feature-num">{String(i + 1).padStart(2, "0")}</span>
                <div>
                  <h3>{f.title}</h3>
                  <p>{f.text}</p>
                </div>
                <span className="feature-bars" aria-hidden="true">
                  <i style={{ height: 10 + ((i * 7) % 12) }} />
                  <i style={{ height: 30 + ((i * 11) % 18) }} />
                  <i style={{ height: 18 + ((i * 5) % 14) }} />
                  <i style={{ height: 40 + ((i * 3) % 16) }} />
                </span>
              </li>
            ))}
          </ol>

          <aside className="spec-card">
            <h3>At a glance</h3>
            {SPECS.map((s) => (
              <div key={s.label} className="spec-row">
                <span>{s.label}</span>
                <p>{s.value}</p>
              </div>
            ))}
          </aside>
        </div>
      </div>
    </section>
  );
}
