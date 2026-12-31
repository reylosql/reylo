import type { ReactNode } from 'react';
import { wordmark } from './wordmark';

/*
 * The homepage's figure of how a query gets its types: three plates, each with a drawing, across the
 * page, or down it on a phone. The docs' figure of the same is ./how-it-works-diagram.tsx.
 */

const color = {
  muted: 'var(--color-fd-muted-foreground)',
  headings: 'var(--color-fd-headings)',
  border: 'var(--color-fd-border)',
  plate: 'var(--reylo-plate)',
  tick: 'var(--reylo-tick)',
  accent: 'var(--color-fd-primary)',
};
const sans = 'var(--font-text), ui-sans-serif, system-ui, sans-serif';

type TextProps = { x: number; y: number; size?: number; fill?: string; weight?: number; anchor?: 'start' | 'middle' | 'end'; children: ReactNode };
function Text({ x, y, size = 14, fill = color.muted, weight = 400, anchor = 'middle', children }: TextProps) {
  return (
    <text x={x} y={y} textAnchor={anchor} style={{ fill, fontFamily: sans, fontSize: size, fontWeight: weight, letterSpacing: size > 16 ? '-0.015em' : undefined }}>
      {children}
    </text>
  );
}

/** A square-cornered plate with a tick at each corner, Reylo's in the accent. */
function Plate({ x, y, w, h, accent }: { x: number; y: number; w: number; h: number; accent?: boolean }) {
  const t = 7;
  const [x2, y2] = [x + w, y + h];
  return (
    <g>
      <rect x={x} y={y} width={w} height={h} style={{ fill: color.plate, stroke: accent ? color.accent : color.border }} />
      <path
        d={`M${x} ${y + t}V${y}H${x + t}M${x2 - t} ${y}H${x2}V${y + t}M${x} ${y2 - t}V${y2}H${x + t}M${x2 - t} ${y2}H${x2}V${y2 - t}`}
        style={{ fill: 'none', stroke: accent ? color.accent : color.tick, strokeWidth: 1.5, opacity: accent ? 1 : 0.72 }}
      />
    </g>
  );
}

function Arrow({ x1, y1, x2, y2 }: { x1: number; y1: number; x2: number; y2: number }) {
  const angle = Math.atan2(y2 - y1, x2 - x1);
  const wing = (turn: number) => `${x2 - 6 * Math.cos(angle + turn)},${y2 - 6 * Math.sin(angle + turn)}`;
  return (
    <g style={{ stroke: color.muted, strokeWidth: 1.5, fill: 'none', strokeLinecap: 'square', strokeLinejoin: 'miter' }}>
      <line x1={x1} y1={y1} x2={x2} y2={y2} />
      <polyline points={`${wing(0.62)} ${x2},${y2} ${wing(-0.62)}`} />
    </g>
  );
}

/* The drawings, each centred on (x, y): the two outlines on a 64px square, in one pen. */
type DrawingProps = { x: number; y: number; stacked?: boolean };
const pen = { fill: 'none', stroke: color.headings, strokeWidth: 2, strokeLinejoin: 'miter', strokeLinecap: 'butt' } as const;

const FileDrawing = ({ x, y }: DrawingProps) => (
  <g transform={`translate(${x - 32} ${y - 32})`} style={pen}>
    <path d="M9 3H41L55 17V61H9ZM41 3V17H55" />
    <path d="M18 27H30M34 27H46M18 36H40M18 45H26M30 45H46" style={{ stroke: color.muted }} />
  </g>
);

const ReyloDrawing = ({ x, y, stacked }: DrawingProps) => {
  const w = stacked ? 80 : 96;
  return <path transform={`translate(${x - w / 2} ${y - (w * 235.47) / 800}) scale(${w / 400})`} style={{ fill: color.accent }} d={wordmark.mark} />;
};

const DatabaseDrawing = ({ x, y }: DrawingProps) => (
  <g transform={`translate(${x - 32} ${y - 32})`} style={pen}>
    <path d="M7 13V51C7 56.5 18 61 32 61S57 56.5 57 51V13" />
    <ellipse cx="32" cy="13" rx="25" ry="10" />
    <path d="M7 26C7 31.500 18 36 32 36S57 31.500 57 26M7 38.500C7 44 18 48.500 32 48.500S57 44 57 38.500" style={{ stroke: color.muted }} />
  </g>
);

const LABEL =
  'How Reylo types a SQL query. Your SQL queries go through the Reylo inference engine. Reylo has your database prepare each statement without running it, reads the catalog, and returns the types of its parameters and result.';
const NODES = [
  { title: 'Your SQL queries', note: 'editors, compilers, CLI', Drawing: FileDrawing },
  { title: 'Reylo', note: 'inference engine', Drawing: ReyloDrawing, accent: true },
  { title: 'Your database', note: 'Postgres, MySQL, and more', Drawing: DatabaseDrawing },
];
/** What each arrow carries between two plates: there, then back. */
const LEGS = [
  ['a query', 'its types'],
  ['prepare, not run', 'catalog'],
] as const;

/** Three square plates in a row, the width of the page's column. */
function Across() {
  const [w, side, gap] = [960, 232, 132];
  const x = (i: number) => 0.5 + i * (side + gap - 0.5);
  const middle = side / 2;
  return (
    <svg className="rh-plates-across" viewBox={`0 0 ${w} ${side + 1}`} role="img" aria-label={LABEL}>
      {NODES.map(({ title, note, Drawing, accent }, i) => (
        <g key={title}>
          <Plate x={x(i)} y={0.5} w={side} h={side} accent={accent} />
          <Drawing x={x(i) + side / 2} y={82} />
          <Text x={x(i) + side / 2} y={162} size={19} weight={600} fill={color.headings}>
            {title}
          </Text>
          <Text x={x(i) + side / 2} y={188}>{note}</Text>
        </g>
      ))}
      {LEGS.map(([there, back], i) => {
        const [from, to] = [x(i) + side + 14, x(i + 1) - 14];
        return (
          <g key={there}>
            <Text x={(from + to) / 2} y={middle - 20}>{there}</Text>
            <Arrow x1={from} y1={middle - 7} x2={to} y2={middle - 7} />
            <Arrow x1={to} y1={middle + 7} x2={from} y2={middle + 7} />
            <Text x={(from + to) / 2} y={middle + 30}>{back}</Text>
          </g>
        );
      })}
    </svg>
  );
}

/** The same down a phone, drawn at a 390px window's size, each drawing at the left of its name. */
function Down() {
  const [w, h, gap] = [328, 104, 76];
  const y = (i: number) => 0.5 + i * (h + gap);
  const middle = w / 2;
  return (
    <svg className="rh-plates-down" viewBox={`0 0 ${w} ${3 * h + 2 * gap + 1}`} role="img" aria-label={LABEL}>
      {NODES.map(({ title, note, Drawing, accent }, i) => (
        <g key={title}>
          <Plate x={0.5} y={y(i)} w={w - 1} h={h} accent={accent} />
          <Drawing x={64} y={y(i) + h / 2} stacked />
          <Text x={126} y={y(i) + h / 2 - 4} size={19} weight={600} fill={color.headings} anchor="start">
            {title}
          </Text>
          <Text x={126} y={y(i) + h / 2 + 21} anchor="start">{note}</Text>
        </g>
      ))}
      {LEGS.map(([there, back], i) => {
        const [from, to] = [y(i) + h + 14, y(i + 1) - 14];
        const baseline = (from + to) / 2 + 5;
        return (
          <g key={there}>
            <Text x={middle - 24} y={baseline} anchor="end">{there}</Text>
            <Arrow x1={middle - 8} y1={from} x2={middle - 8} y2={to} />
            <Arrow x1={middle + 8} y1={to} x2={middle + 8} y2={from} />
            <Text x={middle + 24} y={baseline} anchor="start">{back}</Text>
          </g>
        );
      })}
    </svg>
  );
}

export const HomeDiagram = () => (
  <div className="rh-plates">
    <Across />
    <Down />
  </div>
);
