import { useEffect, useRef, useState } from 'react';

const LINES: { text: string; kind: 'cmd' | 'ok' | 'meta' }[] = [
  { text: 'androidforge session ensure --avd Pixel_9', kind: 'cmd' },
  { text: 'ses-9f3c ready · emulator-5554 · boot verified', kind: 'ok' },
  { text: 'androidforge ui observe --json', kind: 'cmd' },
  { text: '47 actionable elements · occlusion checked', kind: 'meta' },
  { text: 'androidforge agent test --apk app.apk --install', kind: 'cmd' },
  { text: 'install → fixture → conformance · all green', kind: 'ok' },
  { text: 'androidforge mcp serve', kind: 'cmd' },
  { text: '249 MCP tools exposed to your coding agent', kind: 'meta' },
];

export default function TerminalHero() {
  const scrollRef = useRef<HTMLDivElement>(null);
  const [count, setCount] = useState(0);
  const [typed, setTyped] = useState('');
  const [reduced, setReduced] = useState(false);
  useEffect(() => {
    if (reduced) return;
    if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) { setReduced(true); return; }
    if (scrollRef.current) scrollRef.current.scrollLeft = scrollRef.current.scrollWidth;
    const line = LINES[count % LINES.length];
    if (!line) return;
    if (line.kind !== 'cmd') {
      const t = window.setTimeout(() => setCount(c => c + 1), 650);
      return () => window.clearTimeout(t);
    }
    if (typed.length < line.text.length) {
      const t = window.setTimeout(() => setTyped(line.text.slice(0, typed.length + 1)), 26);
      return () => window.clearTimeout(t);
    }
    const t = window.setTimeout(() => { setTyped(''); setCount(c => c + 1); }, 500);
    return () => window.clearTimeout(t);
  }, [count, typed]);
  const shown = [...LINES.slice(0, count % LINES.length)];
  const current = LINES[count % LINES.length];
  return (
    <div className="rounded-2xl border border-white/10 bg-panel/90 shadow-[0_40px_120px_-30px_rgba(34,197,94,0.25)] overflow-hidden">
      <div className="flex items-center gap-2 px-4 py-3 border-b border-white/5 bg-white/[0.02]">
        <span className="h-3 w-3 rounded-full bg-[#ff5f57]" />
        <span className="h-3 w-3 rounded-full bg-[#febc2e]" />
        <span className="h-3 w-3 rounded-full bg-[#28c840]" />
        <span className="ml-3 font-mono text-xs text-fog">androidforge — zsh</span>
      </div>
      <div ref={scrollRef} className="p-4 sm:p-6 font-mono text-[12px] sm:text-sm leading-6 sm:leading-7 min-h-[300px] sm:min-h-[340px] overflow-x-auto">
        {(reduced ? LINES : shown).map((l, i) => (
          <div key={i} className={(l.kind === 'cmd' ? 'text-cream' : l.kind === 'ok' ? 'text-emerald-400' : 'text-fog') + ' whitespace-nowrap'}>
            {l.kind === 'cmd' ? <span className="text-accent">$ </span> : <span className="opacity-60">→ </span>}
            {l.text}
          </div>
        ))}
        {!reduced && current && current.kind === 'cmd' && (
          <div className="text-cream whitespace-nowrap"><span className="text-accent">$ </span>{typed}<span className="cursor-blink text-accent">▍</span></div>
        )}
      </div>
    </div>
  );
}
