export function LogoMark({ small = false }: { small?: boolean }) {
  return (
    <svg className={`logo-mark ${small ? "logo-mark--small" : ""}`} viewBox="0 0 100 100" aria-hidden="true">
      <rect x="3" y="3" width="94" height="94" rx="20" fill="#20231F" />
      <g transform="translate(13 13) scale(0.74)">
        <path d="M56 14 H30 Q14 14 14 30 V70 Q14 86 30 86 H56 Q66 86 66 76 V72 Q66 66 60 66 H46 Q36 66 36 56 V44 Q36 34 46 34 H60 Q66 34 66 28 V24 Q66 14 56 14 Z" fill="#F5F3EC" />
        <rect x="70" y="30" width="17" height="40" rx="10" fill="#C7F36B" />
      </g>
    </svg>
  );
}
