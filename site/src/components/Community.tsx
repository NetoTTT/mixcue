import { useEffect, useState } from "react";

type Contributor = { name: string; github?: string; role?: string; avatar?: string };
type Release = { title: string; version: string; date: string; changes: string[] };

function useJson<T>(url: string): T | null {
  const [data, setData] = useState<T | null>(null);
  useEffect(() => {
    fetch(url)
      .then((r) => (r.ok ? r.json() : null))
      .then(setData)
      .catch(() => setData(null));
  }, [url]);
  return data;
}

export default function Community() {
  const contributors = useJson<Contributor[]>(`${import.meta.env.BASE_URL}contributors.json`) ?? [];
  const changelog = useJson<Release[]>(`${import.meta.env.BASE_URL}changelog.json`) ?? [];

  return (
    <section className="community" id="community">
      <div className="community-inner">
        <div className="community-col">
          <h2 className="community-title">Contributors</h2>
          <p className="community-lede">MixCue is built in the open. Thanks to everyone who helps.</p>
          <ul className="contributors">
            {contributors.map((c) => {
              const avatar = c.avatar ?? (c.github ? `https://github.com/${c.github}.png?size=96` : undefined);
              const body = (
                <>
                  {avatar ? <img src={avatar} alt="" loading="lazy" /> : <span className="contributor-initial">{c.name[0]}</span>}
                  <span>
                    <strong>{c.name}</strong>
                    {c.role && <small>{c.role}</small>}
                  </span>
                </>
              );
              return (
                <li key={c.name}>
                  {c.github ? (
                    <a href={`https://github.com/${c.github}`} target="_blank" rel="noreferrer">
                      {body}
                    </a>
                  ) : (
                    <div>{body}</div>
                  )}
                </li>
              );
            })}
          </ul>
          <a className="community-link" href="https://github.com/NetoTTT/mixcue" target="_blank" rel="noreferrer">
            Contribute on GitHub
          </a>
        </div>

        <div className="community-col">
          <h2 className="community-title">Changelog</h2>
          <ol className="changelog">
            {changelog.map((r) => (
              <li key={r.version}>
                <h3 className="changelog-title">{r.title}</h3>
                <div className="changelog-head">
                  <span className="changelog-version">{r.version}</span>
                  <time>{r.date}</time>
                </div>
                <ul>
                  {r.changes.map((c) => (
                    <li key={c}>{c}</li>
                  ))}
                </ul>
              </li>
            ))}
          </ol>
        </div>
      </div>
    </section>
  );
}
