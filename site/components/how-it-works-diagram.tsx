import type { ReactNode } from 'react';
import { SHOW_RUST } from '@/lib/languages';

// The site's theme variables, so the figure follows the light and dark themes as the text does.
const color = {
  text: 'var(--color-fd-foreground)',
  muted: 'var(--color-fd-muted-foreground)',
  headings: 'var(--color-fd-headings)',
  border: 'var(--color-fd-border)',
  card: 'var(--reylo-plate, var(--color-fd-card))',
  tick: 'var(--reylo-tick, var(--color-fd-muted-foreground))',
  accent: 'var(--color-fd-primary)',
};
const mono = 'var(--font-code), ui-monospace, monospace';
const sans = 'var(--font-text), ui-sans-serif, system-ui, sans-serif';

type DiagramNode = { title: string; note: string; accent?: boolean };
type DiagramLeg = { request: string; code: boolean; answer: string };

type DiagramCopy = {
  label: string;
  nodes: readonly [DiagramNode, DiagramNode, DiagramNode];
  legs: readonly [DiagramLeg, DiagramLeg];
  rowWidths: readonly [number, number, number];
};

const TS_COPY: DiagramCopy = {
  label:
    'How Reylo types a .sql import. TypeScript 7.1 hands the .sql file to Reylo, its content mapper. Reylo has your database (Postgres, MySQL, SQLite, ClickHouse, or SQL Server) prepare the statement without running it, reads the catalog, and gives TypeScript the types of its parameters and result.',
  nodes: [
    { title: 'TypeScript 7.1', note: 'tsc and the editor' },
    { title: 'Reylo', note: 'content mapper', accent: true },
    { title: 'your database', note: 'Postgres, MySQL, SQLite, and more' },
  ],
  legs: [
    { request: 'a .sql file', code: false, answer: 'its types' },
    { request: 'prepare, not run', code: false, answer: 'catalog' },
  ],
  rowWidths: [128, 116, 236],
};

const BOTH_COPY: DiagramCopy = {
  label:
    'How Reylo types a SQL query. Your SQL queries go through the Reylo inference engine. Reylo has your database (Postgres, MySQL, SQLite, ClickHouse, or SQL Server) prepare each statement without running it, reads the catalog, and returns the types of its parameters and result.',
  nodes: [
    { title: 'Your SQL queries', note: 'editors, compilers, CLI' },
    { title: 'Reylo', note: 'inference engine', accent: true },
    { title: 'Your database', note: 'Postgres, MySQL, SQLite, and more' },
  ],
  legs: [
    { request: 'a query', code: false, answer: 'its types' },
    { request: 'prepare, not run', code: false, answer: 'catalog' },
  ],
  rowWidths: [148, 112, 214],
};

type TextProps = { x: number; y: number; children: ReactNode; size?: number; fill?: string; weight?: number; anchor?: 'start' | 'middle' | 'end'; code?: boolean };

/** Real, selectable text in the page's own faces. `pre` keeps the indent of a wrapped type. */
function Text({ x, y, children, size = 12, fill = color.muted, weight = 400, anchor = 'start', code = false }: TextProps) {
  return (
    <text x={x} y={y} textAnchor={anchor} style={{ fill, fontFamily: code ? mono : sans, fontSize: size, fontWeight: weight, whiteSpace: 'pre' }}>
      {children}
    </text>
  );
}

/** A sharp 0px drafting plate with 6px L-corner brackets matching Beat 01; Reylo's framed in the accent. */
function Box({ x, y, w, h, accent = false }: { x: number; y: number; w: number; h: number; accent?: boolean }) {
  const t = 6;
  const x2 = x + w;
  const y2 = y + h;
  const tickStroke = accent ? color.accent : color.tick;
  const tickPath = `M${x} ${y + t}V${y}H${x + t}M${x2 - t} ${y}H${x2}V${y + t}M${x} ${y2 - t}V${y2}H${x + t}M${x2 - t} ${y2}H${x2}V${y2 - t}`;
  return (
    <g>
      <rect x={x} y={y} width={w} height={h} rx={0} style={{ fill: color.card, stroke: accent ? color.accent : color.border, strokeWidth: 1 }} />
      <path d={tickPath} style={{ fill: 'none', stroke: tickStroke, strokeWidth: 1.5, opacity: accent ? 1 : 0.72 }} />
    </g>
  );
}

/** A straight arrow from (x1, y1) to (x2, y2) with an open head, drawn thin and muted. */
function Arrow({ x1, y1, x2, y2 }: { x1: number; y1: number; x2: number; y2: number }) {
  const angle = Math.atan2(y2 - y1, x2 - x1);
  const wing = (turn: number) => `${x2 - 5 * Math.cos(angle + turn)},${y2 - 5 * Math.sin(angle + turn)}`;
  return (
    <g style={{ stroke: color.muted, strokeWidth: 1.25, fill: 'none', strokeLinecap: 'round', strokeLinejoin: 'round' }}>
      <line x1={x1} y1={y1} x2={x2} y2={y2} />
      <polyline points={`${wing(0.6)} ${x2},${y2} ${wing(-0.6)}`} />
    </g>
  );
}

/**
 * A node's name, centred on x with its baseline at y. Reylo's carries the mark before it (the path
 * of components/mark.tsx), as tall as the name's capitals, so that the mark's flat top and bottom
 * sit on the cap line and the baseline; 10.9 is Inter's cap height at 15px.
 */
function NodeTitle({ x, y, node }: { x: number; y: number; node: DiagramNode }) {
  if (!node.accent) {
    return <Text x={x} y={y} anchor="middle" size={15} weight={600} fill={color.headings}>{node.title}</Text>;
  }
  const h = 10.9;
  const markWidth = (h * 400) / 235.47;
  const width = markWidth + 7 + 40;
  const left = x - width / 2;
  return (
    <g>
      <path
        transform={`translate(${left} ${y - h}) scale(${h / 235.47})`}
        style={{ fill: color.accent }}
        d="M73.61 0A9.77 9.77 0 0 0 65.16 4.88L2.82 112.85A9.77 9.77 0 0 0 2.82 122.62L65.16 230.59A9.77 9.77 0 0 0 73.61 235.47L107.45 235.47A9.77 9.77 0 0 0 115.91 220.82L59.21 122.62A9.77 9.77 0 0 1 59.21 112.85L115.91 14.65A9.77 9.77 0 0 0 107.45 0ZM284.39 112.85A9.77 9.77 0 0 1 284.39 122.62L246.43 188.38A9.77 9.77 0 0 1 237.97 193.26L162.03 193.26A9.77 9.77 0 0 1 153.57 188.38L115.61 122.62A9.77 9.77 0 0 1 115.61 112.85L153.57 47.09A9.77 9.77 0 0 1 162.03 42.21L237.97 42.21A9.77 9.77 0 0 1 246.43 47.09ZM326.39 0A9.77 9.77 0 0 1 334.84 4.88L397.18 112.85A9.77 9.77 0 0 1 397.18 122.62L334.84 230.59A9.77 9.77 0 0 1 326.39 235.47L292.55 235.47A9.77 9.77 0 0 1 284.09 220.82L340.79 122.62A9.77 9.77 0 0 0 340.79 112.85L284.09 14.65A9.77 9.77 0 0 1 292.55 0Z"
      />
      <Text x={left + markWidth + 7} y={y} size={15} weight={600} fill={color.headings}>{node.title}</Text>
    </g>
  );
}

function Figure({ w, h, label, children }: { w: number; h: number; label: string; children: ReactNode }) {
  return (
    <svg viewBox={`0 0 ${w} ${h}`} role="img" aria-label={label} style={{ display: 'block', width: '100%', height: 'auto' }}>
      <title>{label}</title>
      {children}
    </svg>
  );
}

/** The three nodes stacked in a column `w` wide, each leg's request on the left of its arrows and
 * the answer on the right. 336px tall. */
function Stack({ w, copy }: { w: number; copy: DiagramCopy }) {
  const boxHeight = 64;
  const gap = 72;
  const ys = [0.5, 0.5 + boxHeight + gap, 0.5 + 2 * (boxHeight + gap)];
  const middle = w / 2;
  return (
    <g>
      {copy.nodes.map((node, i) => (
        <g key={node.title}>
          <Box x={0.5} y={ys[i]!} w={w - 1} h={boxHeight} accent={node.accent} />
          <NodeTitle x={middle} y={ys[i]! + 28} node={node} />
          <Text x={middle} y={ys[i]! + 48} anchor="middle" size={12.5}>{node.note}</Text>
        </g>
      ))}
      {copy.legs.map((leg, i) => {
        const from = ys[i]! + boxHeight + 10;
        const to = ys[i + 1]! - 10;
        const baseline = (from + to) / 2 + 4;
        return (
          <g key={leg.request}>
            <Text x={middle - 20} y={baseline} anchor="end" code={leg.code}>{leg.request}</Text>
            <Arrow x1={middle - 8} y1={from} x2={middle - 8} y2={to} />
            <Arrow x1={middle + 8} y1={to} x2={middle + 8} y2={from} />
            <Text x={middle + 20} y={baseline}>{leg.answer}</Text>
          </g>
        );
      })}
    </g>
  );
}

const stackHeight = 3 * 64 + 2 * 72;
const rowHeight = 72;

/**
 * The three nodes in a row at the text column's width (672px, the 42rem column, at a 1440px
 * window), drawn at that size so its text is the size it was drawn at: each leg's request above its
 * arrows and the answer under them, so the figure meets both edges of the column.
 */
function Wide({ copy }: { copy: DiagramCopy }) {
  const w = 672;
  const { rowWidths } = copy;
  const gap = (w - 1 - rowWidths.reduce((a, b) => a + b, 0)) / 2;
  const xs = [0.5, 0.5 + rowWidths[0] + gap, 0.5 + rowWidths[0] + rowWidths[1] + 2 * gap];
  const y = 0.5;
  const middle = y + rowHeight / 2;
  return (
    <Figure w={w} h={rowHeight + 1} label={copy.label}>
      {copy.nodes.map((node, i) => (
        <g key={node.title}>
          <Box x={xs[i]!} y={y} w={rowWidths[i]!} h={rowHeight} accent={node.accent} />
          <NodeTitle x={xs[i]! + rowWidths[i]! / 2} y={y + 32} node={node} />
          <Text x={xs[i]! + rowWidths[i]! / 2} y={y + 52} anchor="middle" size={12.5}>{node.note}</Text>
        </g>
      ))}
      {copy.legs.map((leg, i) => {
        const from = xs[i]! + rowWidths[i]! + 10;
        const to = xs[i + 1]! - 10;
        const center = (from + to) / 2;
        return (
          <g key={leg.request}>
            <Text x={center} y={middle - 14} anchor="middle" code={leg.code}>{leg.request}</Text>
            <Arrow x1={from} y1={middle - 5} x2={to} y2={middle - 5} />
            <Arrow x1={to} y1={middle + 5} x2={from} y2={middle + 5} />
            <Text x={center} y={middle + 24} anchor="middle">{leg.answer}</Text>
          </g>
        );
      })}
    </Figure>
  );
}

/** The same figure for a phone's column (328px on a 360px screen): the nodes stacked. */
function Narrow({ copy }: { copy: DiagramCopy }) {
  const w = 328;
  return (
    <Figure w={w} h={stackHeight + 1} label={copy.label}>
      <Stack w={w} copy={copy} />
    </Figure>
  );
}

/**
 * The diagram that opens Inference: a query through the compiler/editor, Reylo, and the database,
 * and the types that come back. A container query picks the form: the wide one from a 588px column
 * (drawn for the page's 672px, where its text is the size it was drawn at, and no smaller than
 * 10.5px at 588px), and the stacked one below that, kept to 400px so that it does not grow larger
 * than the page's text on a small tablet. `stacked` draws the stacked one at any width, centred, for
 * a column beside other content; `typescriptOnly` keeps the TypeScript 7.1 content mapper wording
 * for `/typescript`.
 */
export function HowItWorksDiagram({ stacked, typescriptOnly = false }: { stacked?: boolean; typescriptOnly?: boolean }) {
  const copy = !SHOW_RUST || typescriptOnly ? TS_COPY : BOTH_COPY;
  if (stacked) {
    return (
      <figure className="mx-auto my-0 max-w-[400px]">
        <Narrow copy={copy} />
      </figure>
    );
  }
  return (
    <figure className="@container my-8">
      <div className="hidden @min-[588px]:block">
        <Wide copy={copy} />
      </div>
      <div className="max-w-[400px] @min-[588px]:hidden">
        <Narrow copy={copy} />
      </div>
    </figure>
  );
}
