export function MagnifierIcon({ size = 18 }: { size?: number }) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" focusable="false">
      <circle cx="10.5" cy="10.5" r="6.5" />
      <path d="m16 16 4.5 4.5" />
    </svg>
  );
}

export function FindButton({ outline = false, onClick }: { outline?: boolean; onClick: () => void }) {
  const label = outline ? "Find in this outline" : "Find in this page";
  return (
    <button type="button" className="icon-btn find-open" onClick={onClick} aria-label={label} title={label}>
      <MagnifierIcon />
    </button>
  );
}
