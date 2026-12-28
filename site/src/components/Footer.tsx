import { LogoMark } from "./LogoMark";

export default function Footer() {
  return (
    <footer className="footer">
      <div className="footer-inner">
        <div className="footer-brand">
          <LogoMark small />
          <span>
            Mix<b>Cue</b>
          </span>
        </div>
        <nav className="footer-links">
          <a href="https://github.com/NetoTTT/mixcue" target="_blank" rel="noreferrer">GitHub</a>
          <a href="https://github.com/NetoTTT/mixcue/releases" target="_blank" rel="noreferrer">Releases</a>
          <a href="https://github.com/NetoTTT/mixcue/blob/main/ROADMAP.md" target="_blank" rel="noreferrer">Roadmap</a>
          <a href="https://github.com/NetoTTT/mixcue/issues" target="_blank" rel="noreferrer">Report a bug</a>
        </nav>
        <p className="footer-note">
          Free and open source under <a href="https://www.gnu.org/licenses/gpl-3.0.en.html" target="_blank" rel="noreferrer">GPL-3.0</a>. <a href="https://vb-audio.com/Cable/" target="_blank" rel="noreferrer">VB-Cable</a> is software by{" "}
          <a href="https://vb-audio.com/" target="_blank" rel="noreferrer">VB-Audio</a>.
        </p>
      </div>
    </footer>
  );
}
