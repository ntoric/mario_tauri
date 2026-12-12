import React, { useEffect } from 'react';
import { Check, SearchX, RotateCcw, Bell } from 'lucide-react';
import { usePageHeader } from '../contexts/PageHeaderContext';
import {
  useAppearanceStore,
  ACCENT_PRESETS,
  SIZE_RANGES,
  useUIStore,
} from '../stores';
import type {
  AppearancePrefs,
  TextSize,
  CornerStyle,
  Density,
  SidebarPosition,
  SidebarStyle,
  ContentWidth,
  SidebarDesign,
  TopbarDesign,
  CardSurface,
  TableDesign,
  TabStyle,
  TabPadding,
  EmptyStyle,
  EmptyAlign,
  ButtonSize,
  ToastStyle,
  ToastPosition,
  SizeKey,
  ColorMode,
} from '../stores';
import { Btn, Badge, Empty } from './gr';
import { notify } from '../utils/toast';
import TableActionPrefs from './TableActionPrefs';

/* ------------------------------------------------------------------------ */
/* Building blocks                                                           */
/* ------------------------------------------------------------------------ */

const PrefCard: React.FC<{
  selected: boolean;
  label: string;
  onClick: () => void;
  children: React.ReactNode;
}> = ({ selected, label, onClick, children }) => (
  <button
    type="button"
    className={`pref-card${selected ? ' selected' : ''}`}
    onClick={onClick}
    aria-pressed={selected}
  >
    <span className="pref-card__preview">{children}</span>
    <span className="pref-card__label">{label}</span>
    <span className="pref-card__check"><Check size={13} /></span>
  </button>
);

function PrefSeg<T extends string>({ value, options, onChange, label }: {
  value: T;
  options: { id: T; label: string }[];
  onChange: (v: T) => void;
  label: string;
}) {
  return (
    <div className="pref-seg" role="group" aria-label={label}>
      {options.map((o) => (
        <button key={o.id} type="button" aria-pressed={value === o.id} onClick={() => onChange(o.id)}>
          {o.label}
        </button>
      ))}
    </div>
  );
}

const PrefToggle: React.FC<{
  checked: boolean;
  onChange: (v: boolean) => void;
  title: string;
  hint?: string;
}> = ({ checked, onChange, title, hint }) => (
  <label className="gr-switch pref-toggle">
    <input type="checkbox" checked={checked} onChange={(e) => onChange(e.target.checked)} />
    <span className="pref-toggle__text">
      <strong>{title}</strong>
      {hint && <small>{hint}</small>}
    </span>
  </label>
);

const Section: React.FC<{
  title: string;
  caption: string;
  action?: React.ReactNode;
  children: React.ReactNode;
}> = ({ title, caption, action, children }) => (
  <section className="gr-card appearance-card">
    <div className="appearance-head">
      <h3 className="appearance-card__title">{title}</h3>
      {action}
    </div>
    <p className="gr-caption">{caption}</p>
    {children}
  </section>
);

const Lines: React.FC = () => <span className="pv-lines"><i /><i /><i /></span>;

const MockLines: React.FC<{ gap?: number }> = ({ gap = 6 }) => (
  <span className="pv-mock__body" style={{ gap }}>
    <i /><i /><i />
  </span>
);

const ShellMock: React.FC<{ rail?: SidebarDesign; bar?: TopbarDesign }> = ({ rail = 'gradient', bar = 'minimal' }) => (
  <span className="pv-shell">
    <span className={`pv-rail pv-rail--${rail}`}><b /><b /><b /></span>
    <span className="pv-main">
      <span className={`pv-bar pv-bar--${bar}`} />
      <Lines />
    </span>
  </span>
);

/* ------------------------------------------------------------------------ */
/* Option catalogues                                                         */
/* ------------------------------------------------------------------------ */

const COLOR_MODES: { id: ColorMode; label: string }[] = [
  { id: 'light', label: 'Light' },
  { id: 'dark', label: 'Dark' },
  { id: 'system', label: 'System' },
];

const SIDEBAR_DESIGNS: { id: SidebarDesign; label: string }[] = [
  { id: 'gradient', label: 'Brand Gradient' },
  { id: 'surface', label: 'Clean Surface' },
  { id: 'docked', label: 'Docked Edge' },
  { id: 'docked-gradient', label: 'Docked Gradient' },
  { id: 'ink', label: 'Executive Ink' },
  { id: 'floating', label: 'Floating Icons' },
];

const SIDEBAR_MODES: { id: SidebarStyle; label: string }[] = [
  { id: 'icons', label: 'Collapsed' },
  { id: 'hover', label: 'Auto-expand' },
  { id: 'expanded', label: 'Fixed expanded' },
];

const SIDEBAR_POSITIONS: { id: SidebarPosition; label: string }[] = [
  { id: 'left', label: 'Left' },
  { id: 'right', label: 'Right' },
];

const TOPBAR_DESIGNS: { id: TopbarDesign; label: string }[] = [
  { id: 'minimal', label: 'Clean Minimal' },
  { id: 'floating', label: 'Floating Card' },
  { id: 'docked', label: 'Docked Bar' },
  { id: 'frosted', label: 'Frosted Glass' },
  { id: 'gradient', label: 'Brand Gradient' },
  { id: 'ink', label: 'Executive Ink' },
];

const CARD_SURFACES: { id: CardSurface; label: string }[] = [
  { id: 'shadow', label: 'Soft Shadow' },
  { id: 'border', label: 'Crisp Border' },
  { id: 'flat', label: 'Flat Minimal' },
  { id: 'glass', label: 'Frosted Glass' },
];

const CORNERS: { id: CornerStyle; label: string }[] = [
  { id: 'sharp', label: 'Crisp' },
  { id: 'default', label: 'Rounded' },
  { id: 'round', label: 'Extra Soft' },
];

const TABLE_DESIGNS: { id: TableDesign; label: string }[] = [
  { id: 'clean', label: 'Clean Surface' },
  { id: 'tint', label: 'Accent Tint' },
  { id: 'brand', label: 'Brand Header' },
  { id: 'airy', label: 'Airy Minimal' },
];

const TAB_STYLES: { id: TabStyle; label: string }[] = [
  { id: 'default', label: 'Adaptive Default' },
  { id: 'underline', label: 'Brand Underline' },
  { id: 'pills', label: 'Soft Pills' },
  { id: 'filled', label: 'Brand Filled' },
  { id: 'cards', label: 'Card Tabs' },
  { id: 'chips', label: 'Tinted Chips' },
];

const TAB_PADDINGS: { id: TabPadding; label: string }[] = [
  { id: 'compact', label: 'Compact' },
  { id: 'standard', label: 'Standard' },
  { id: 'spacious', label: 'Spacious' },
];

const EMPTY_STYLES: { id: EmptyStyle; label: string }[] = [
  { id: 'ring', label: 'Illustrated Ring' },
  { id: 'dashed', label: 'Dashed Frame' },
  { id: 'tint', label: 'Accent Tint' },
  { id: 'minimal', label: 'Clean Minimal' },
];

const EMPTY_ALIGNS: { id: EmptyAlign; label: string }[] = [
  { id: 'center', label: 'Centered' },
  { id: 'left', label: 'Left-aligned' },
];

const BUTTON_SIZES: { id: ButtonSize; label: string }[] = [
  { id: 'small', label: 'Small' },
  { id: 'medium', label: 'Medium' },
  { id: 'large', label: 'Large' },
];

const ZOOMS: { id: TextSize; label: string }[] = [
  { id: 'small', label: '92%' },
  { id: 'default', label: '100%' },
  { id: 'large', label: '108%' },
  { id: 'xlarge', label: '116%' },
];

const TOAST_STYLES: { id: ToastStyle; label: string }[] = [
  { id: 'ink', label: 'Executive Ink' },
  { id: 'surface', label: 'Clean Surface' },
  { id: 'glass', label: 'Frosted Glass' },
  { id: 'accent', label: 'Brand Accent' },
];

const TOAST_POSITIONS: { id: ToastPosition; label: string }[] = [
  { id: 'top-left', label: 'Top left' },
  { id: 'top-center', label: 'Top center' },
  { id: 'top-right', label: 'Top right' },
  { id: 'bottom-left', label: 'Bottom left' },
  { id: 'bottom-center', label: 'Bottom center' },
  { id: 'bottom-right', label: 'Bottom right' },
];

const DENSITIES: { id: Density; label: string; gap: number }[] = [
  { id: 'compact', label: 'Compact', gap: 3 },
  { id: 'comfortable', label: 'Comfortable', gap: 6 },
  { id: 'spacious', label: 'Spacious', gap: 10 },
];

const CONTENT_WIDTHS: { id: ContentWidth; label: string }[] = [
  { id: 'full', label: 'Full width' },
  { id: 'boxed', label: 'Boxed' },
];

const nameOf = <T extends string>(list: { id: T; label: string }[], id: T) =>
  list.find((o) => o.id === id)?.label ?? id;

const TEST_TOASTS = [
  () => notify.success('Order #1042 saved'),
  () => notify.info('A new update is available'),
  () => notify.warning('Printer paper is running low'),
  () => notify.error('Could not reach the kitchen printer'),
];
let testToastIndex = 0;

/* ------------------------------------------------------------------------ */
/* Page                                                                      */
/* ------------------------------------------------------------------------ */

const Appearance: React.FC = () => {
  const { setHeaderContent } = usePageHeader();
  const colorMode = useUIStore((s) => s.colorMode);
  const setColorMode = useUIStore((s) => s.setColorMode);
  const prefs = useAppearanceStore();
  const set = prefs.setPref;

  useEffect(() => {
    setHeaderContent({
      title: 'Appearance',
      subtitle: 'Customise colours, navigation, components, text and notifications. Changes apply instantly and are saved on this device.',
      actions: (
        <Btn
          variant="secondary"
          size="sm"
          leftIcon={<RotateCcw size={15} />}
          onClick={() => {
            useAppearanceStore.getState().resetAll();
            notify.success('Appearance reset to defaults');
          }}
        >
          Reset defaults
        </Btn>
      ),
    });
  }, [setHeaderContent]);

  const handleHexInput = (value: string) => {
    let v = value.trim();
    if (v && !v.startsWith('#')) v = `#${v}`;
    prefs.setCustomAccent(v.slice(0, 7));
  };

  const accentName = prefs.accent === 'custom'
    ? `Custom ${prefs.customAccent}`
    : ACCENT_PRESETS.find((a) => a.id === prefs.accent)?.name ?? prefs.accent;

  const sizeKeys = Object.keys(SIZE_RANGES) as SizeKey[];

  return (
    <div className="dev-settings-page appearance-page appearance-layout">
      <div className="appearance-main">
        {/* ------------------------------ Theme ------------------------------ */}
        <Section title="Theme" caption="Light, dark, or follow your device's setting.">
          <div className="pref-grid pref-grid--3">
            {COLOR_MODES.map((m) => (
              <PrefCard key={m.id} selected={colorMode === m.id} label={m.label} onClick={() => setColorMode(m.id)}>
                {m.id === 'system' ? (
                  <span className="pv-window" style={{ background: 'linear-gradient(110deg, #f4f4f5 50%, #161314 50%)' }}>
                    <span className="pv-toggle" />
                  </span>
                ) : (
                  <span className={`pv-window pv-window--${m.id}`}><span className="pv-toggle" /></span>
                )}
              </PrefCard>
            ))}
          </div>
        </Section>

        {/* ----------------------------- Colours ----------------------------- */}
        <Section title="Colours" caption="The accent used for buttons, highlights, navigation and charts.">
          <div className="accent-swatches">
            {ACCENT_PRESETS.map((a) => (
              <button
                key={a.id}
                type="button"
                className={`accent-swatch${prefs.accent === a.id ? ' selected' : ''}`}
                onClick={() => prefs.setAccent(a.id)}
                aria-pressed={prefs.accent === a.id}
              >
                <span className="accent-swatch__dot" style={{ background: a.color }}>
                  {prefs.accent === a.id && <Check size={16} />}
                </span>
                {a.name}
              </button>
            ))}
          </div>

          <div className="custom-accent">
            <label
              className={`custom-accent__picker${prefs.accent === 'custom' ? ' selected' : ''}`}
              style={{ background: prefs.customAccent }}
              title="Pick a custom colour"
            >
              <input
                type="color"
                value={/^#[0-9a-fA-F]{6}$/.test(prefs.customAccent) ? prefs.customAccent : '#1a64d1'}
                onChange={(e) => prefs.setCustomAccent(e.target.value)}
              />
            </label>
            <span className="custom-accent__name">Custom brand colour</span>
            <input
              className="gr-input custom-accent__hex"
              value={prefs.customAccent}
              onChange={(e) => handleHexInput(e.target.value)}
              onFocus={() => { if (prefs.accent !== 'custom') prefs.setAccent('custom'); }}
              spellCheck={false}
              aria-label="Custom accent colour hex"
            />
          </div>

          <div className="pref-toggles">
            <PrefToggle
              checked={prefs.highContrast}
              onChange={(v) => set('highContrast', v)}
              title="High-contrast borders"
              hint="Stronger dividers, outlines and secondary text."
            />
          </div>
        </Section>

        {/* ----------------------------- Sidebar ----------------------------- */}
        <Section title="Sidebar" caption="How the navigation rail looks and behaves.">
          <span className="pref-label">Design</span>
          <div className="pref-grid pref-grid--6">
            {SIDEBAR_DESIGNS.map((d) => (
              <PrefCard key={d.id} selected={prefs.sidebarDesign === d.id} label={d.label} onClick={() => set('sidebarDesign', d.id)}>
                <ShellMock rail={d.id} />
              </PrefCard>
            ))}
          </div>

          <div className="pref-pair">
            <div>
              <span className="pref-label">Sidebar mode</span>
              <p className="gr-caption">Auto-expand opens the menu when you point at it. The pin button keeps it open.</p>
              <div className="pref-grid pref-grid--3">
                {SIDEBAR_MODES.map((s) => (
                  <PrefCard key={s.id} selected={prefs.sidebarStyle === s.id} label={s.label} onClick={() => prefs.setSidebarStyle(s.id)}>
                    <span className="pv-mock">
                      <i className={`pv-mock__rail${s.id === 'icons' ? ' pv-mock__rail--icons' : s.id === 'hover' ? ' pv-mock__rail--hover' : ''}`} />
                      <MockLines />
                    </span>
                  </PrefCard>
                ))}
              </div>
            </div>
            <div>
              <span className="pref-label">Position</span>
              <p className="gr-caption">On wide screens. Phones always use the bottom bar.</p>
              <div className="pref-grid pref-grid--2">
                {SIDEBAR_POSITIONS.map((s) => (
                  <PrefCard key={s.id} selected={prefs.sidebarPosition === s.id} label={s.label} onClick={() => prefs.setSidebarPosition(s.id)}>
                    <span className={`pv-mock${s.id === 'right' ? ' pv-mock--right' : ''}`}>
                      <i className="pv-mock__rail" />
                      <MockLines />
                    </span>
                  </PrefCard>
                ))}
              </div>
            </div>
          </div>
        </Section>

        {/* ------------------------------ Topbar ----------------------------- */}
        <Section title="Top bar" caption="The page header with the title, store and quick controls.">
          <span className="pref-label">Design</span>
          <div className="pref-grid pref-grid--6">
            {TOPBAR_DESIGNS.map((d) => (
              <PrefCard key={d.id} selected={prefs.topbarDesign === d.id} label={d.label} onClick={() => set('topbarDesign', d.id)}>
                <ShellMock rail={prefs.sidebarDesign} bar={d.id} />
              </PrefCard>
            ))}
          </div>
          <div className="pref-toggles">
            <PrefToggle
              checked={prefs.topbarSticky}
              onChange={(v) => set('topbarSticky', v)}
              title="Sticky top bar"
              hint="Keep the header visible while scrolling."
            />
            <PrefToggle
              checked={prefs.topbarThemeSwitch}
              onChange={(v) => set('topbarThemeSwitch', v)}
              title="Show theme switch"
              hint="Light / dark toggle in the header."
            />
          </div>
        </Section>

        {/* ------------------------- Tables & cards -------------------------- */}
        <Section title="Tables & cards" caption="Panels, lists and data tables across the app.">
          <span className="pref-label">Card surface</span>
          <div className="pref-grid pref-grid--4">
            {CARD_SURFACES.map((c) => (
              <PrefCard key={c.id} selected={prefs.cardSurface === c.id} label={c.label} onClick={() => set('cardSurface', c.id)}>
                <span className={`pv-cardbg${c.id === 'glass' ? ' pv-cardbg--glass' : ''}`}>
                  <span className={`pv-card pv-card--${c.id}`}><i /><i /></span>
                </span>
              </PrefCard>
            ))}
          </div>

          <span className="pref-label">Corner roundness</span>
          <div className="pref-grid pref-grid--3">
            {CORNERS.map((c, i) => (
              <PrefCard key={c.id} selected={prefs.cornerStyle === c.id} label={c.label} onClick={() => prefs.setCornerStyle(c.id)}>
                <span className="pv-corners">
                  <i style={{ borderRadius: ['3px', '12px', '22px'][i] }} />
                  <i className="pv-corners__dot" style={{ borderRadius: ['3px', '6px', '999px'][i] }} />
                </span>
              </PrefCard>
            ))}
          </div>

          <span className="pref-label">Table design</span>
          <div className="pref-grid pref-grid--4">
            {TABLE_DESIGNS.map((t) => (
              <PrefCard key={t.id} selected={prefs.tableDesign === t.id} label={t.label} onClick={() => set('tableDesign', t.id)}>
                <span className={`pv-table pv-table--${t.id}`}>
                  <b><i /><i /><i /></b>
                  <span><i /><i /><i /></span>
                  <span><i /><i /><i /></span>
                </span>
              </PrefCard>
            ))}
          </div>

          <div className="pref-toggles">
            <PrefToggle checked={prefs.stripedRows} onChange={prefs.setStripedRows} title="Zebra row striping" hint="Alternate row shading for easier scanning." />
            <PrefToggle checked={prefs.gridlines} onChange={(v) => set('gridlines', v)} title="Vertical gridlines" hint="Separate table columns with lines." />
          </div>
        </Section>

        {/* ------------------------------- Tabs ------------------------------ */}
        <Section title="Tab selector" caption="Filters and section switches such as Items, Expenses and Order History.">
          <div className="pref-grid pref-grid--6">
            {TAB_STYLES.map((t) => (
              <PrefCard key={t.id} selected={prefs.tabStyle === t.id} label={t.label} onClick={() => set('tabStyle', t.id)}>
                <span className={`pv-tabs pv-tabs--${t.id}`}>
                  <span className="on">All</span><span>Open</span><span>Paid</span>
                </span>
              </PrefCard>
            ))}
          </div>
          <span className="pref-label">Tab padding</span>
          <PrefSeg label="Tab padding" value={prefs.tabPadding} options={TAB_PADDINGS} onChange={(v) => set('tabPadding', v)} />
          <div className="pref-toggles">
            <PrefToggle checked={prefs.tabsFullWidth} onChange={(v) => set('tabsFullWidth', v)} title="Full-width tabs" hint="Stretch tabs to fill the row." />
          </div>
        </Section>

        {/* --------------------------- Empty states -------------------------- */}
        <Section title="Empty states" caption="What lists and reports show when there is nothing to display.">
          <div className="pref-grid pref-grid--4">
            {EMPTY_STYLES.map((e) => (
              <PrefCard key={e.id} selected={prefs.emptyStyle === e.id} label={e.label} onClick={() => set('emptyStyle', e.id)}>
                <span className={`pv-empty pv-empty--${e.id}`}><b /><i /></span>
              </PrefCard>
            ))}
          </div>
          <span className="pref-label">Alignment</span>
          <PrefSeg label="Empty state alignment" value={prefs.emptyAlign} options={EMPTY_ALIGNS} onChange={(v) => set('emptyAlign', v)} />
          <div className="pref-toggles">
            <PrefToggle checked={prefs.emptyIcon} onChange={(v) => set('emptyIcon', v)} title="Show decorative icon" />
            <PrefToggle checked={prefs.emptyAction} onChange={(v) => set('emptyAction', v)} title="Show action button" hint="e.g. “Add item” on an empty menu." />
          </div>
        </Section>

        {/* --------------------- Text, buttons & icons ----------------------- */}
        <Section
          title="Text, buttons & icons"
          caption="Fine-tune type sizes, icon size and button size."
          action={<Btn variant="ghost" size="sm" leftIcon={<RotateCcw size={14} />} onClick={prefs.resetSizes}>Reset sizes</Btn>}
        >
          {sizeKeys.map((k) => {
            const r = SIZE_RANGES[k];
            return (
              <div className="pref-slider" key={k}>
                <span className="pref-slider__name">{r.label}</span>
                <input
                  type="range"
                  min={r.min}
                  max={r.max}
                  step={1}
                  value={prefs[k]}
                  onChange={(e) => set(k, Number(e.target.value) as AppearancePrefs[typeof k])}
                  aria-label={`${r.label} size`}
                />
                <span className="pref-slider__value">{prefs[k]}px</span>
              </div>
            );
          })}

          <div className="pref-pair">
            <div>
              <span className="pref-label">Button size</span>
              <PrefSeg label="Button size" value={prefs.buttonSize} options={BUTTON_SIZES} onChange={(v) => set('buttonSize', v)} />
            </div>
            <div>
              <span className="pref-label">Interface zoom</span>
              <PrefSeg label="Interface zoom" value={prefs.textSize} options={ZOOMS} onChange={prefs.setTextSize} />
            </div>
          </div>
        </Section>

        {/* ---------------------------- Toasts ------------------------------- */}
        <Section
          title="Toast notifications"
          caption="Pop-up messages such as “Order saved”."
          action={
            <Btn
              variant="soft"
              size="sm"
              leftIcon={<Bell size={14} />}
              onClick={() => { TEST_TOASTS[testToastIndex++ % TEST_TOASTS.length](); }}
            >
              Test toast
            </Btn>
          }
        >
          <div className="pref-grid pref-grid--4">
            {TOAST_STYLES.map((t) => (
              <PrefCard key={t.id} selected={prefs.toastStyle === t.id} label={t.label} onClick={() => set('toastStyle', t.id)}>
                <span className={`pv-toast pv-toast--${t.id}`}><b /><i /></span>
              </PrefCard>
            ))}
          </div>

          <span className="pref-label">Screen position</span>
          <div className="pref-positions" role="group" aria-label="Toast position">
            {TOAST_POSITIONS.map((p) => (
              <button key={p.id} type="button" aria-pressed={prefs.toastPosition === p.id} onClick={() => set('toastPosition', p.id)}>
                {p.label}
              </button>
            ))}
          </div>

          <div className="pref-slider">
            <span className="pref-slider__name">Auto-dismiss</span>
            <input
              type="range"
              min={2}
              max={8}
              step={0.5}
              value={prefs.toastDuration}
              onChange={(e) => set('toastDuration', Number(e.target.value))}
              aria-label="Auto-dismiss time in seconds"
            />
            <span className="pref-slider__value">{prefs.toastDuration.toFixed(1)}s</span>
          </div>
          <p className="gr-caption">Error messages always stay for at least 5 seconds.</p>

          <div className="pref-toggles">
            <PrefToggle checked={prefs.toastProgress} onChange={(v) => set('toastProgress', v)} title="Countdown progress bar" hint="Shows the time left before a toast closes." />
          </div>
        </Section>

        {/* ----------------------------- Display ----------------------------- */}
        <Section title="Display" caption="Spacing, page width and motion.">
          <span className="pref-label">Density</span>
          <div className="pref-grid pref-grid--3">
            {DENSITIES.map((d) => (
              <PrefCard key={d.id} selected={prefs.density === d.id} label={d.label} onClick={() => prefs.setDensity(d.id)}>
                <MockLines gap={d.gap} />
              </PrefCard>
            ))}
          </div>

          <span className="pref-label">Content width</span>
          <p className="gr-caption">Boxed keeps pages at a readable width on very large screens.</p>
          <div className="pref-grid pref-grid--2">
            {CONTENT_WIDTHS.map((c) => (
              <PrefCard key={c.id} selected={prefs.contentWidth === c.id} label={c.label} onClick={() => prefs.setContentWidth(c.id)}>
                <span className="pv-mock">
                  <i className="pv-mock__rail" />
                  <span className={`pv-mock__body${c.id === 'boxed' ? ' pv-mock__body--boxed' : ''}`}>
                    <i /><i /><i />
                  </span>
                </span>
              </PrefCard>
            ))}
          </div>

          <div className="pref-toggles">
            <PrefToggle checked={prefs.reduceMotion} onChange={prefs.setReduceMotion} title="Reduce motion" hint="Turn off animations and transitions." />
          </div>
        </Section>

        {/* ---------------------------- Table cards -------------------------- */}
        <Section
          title="Table cards"
          caption="Quick actions on occupied tables. Off by default — every action is always in the right-click or touch-and-hold menu on a table."
        >
          <TableActionPrefs />
        </Section>
      </div>

      {/* ----------------------------- Live preview ----------------------------- */}
      <aside className="appearance-preview" aria-label="Live preview">
        <div className="gr-card appearance-card">
          <span className="gr-overline">Live preview</span>
          <h2 className="gr-h2" style={{ margin: 0 }}>Heading</h2>
          <h3 className="gr-h3" style={{ margin: 0 }}>Subheading</h3>
          <p style={{ margin: 0 }}>Body text for paragraphs, table cells and descriptions.</p>
          <p className="gr-caption" style={{ margin: 0 }}>Caption and label text</p>

          <div className="appearance-preview__row">
            <Badge variant="success" dot>Active</Badge>
            <Btn variant="primary" size="sm">Primary</Btn>
            <Btn variant="soft" size="sm">Soft</Btn>
          </div>

          <div className="inv-tabs">
            <button type="button" className="inv-tab active">All<span className="inv-tab-count">12</span></button>
            <button type="button" className="inv-tab">Open</button>
            <button type="button" className="inv-tab">Paid</button>
          </div>

          <div className="gr-tablewrap">
            <table className="gr-table">
              <thead>
                <tr><th>Order</th><th>Total</th><th>Status</th></tr>
              </thead>
              <tbody>
                <tr><td className="is-strong">Table 4</td><td>₹1,240</td><td>Paid</td></tr>
                <tr><td className="is-strong">Parcel 12</td><td>₹380</td><td>Open</td></tr>
                <tr><td className="is-strong">Table 9</td><td>₹2,015</td><td>Paid</td></tr>
              </tbody>
            </table>
          </div>

          <div className="appearance-preview__meta">
            <span>{nameOf(SIDEBAR_DESIGNS, prefs.sidebarDesign)} · {nameOf(TOPBAR_DESIGNS, prefs.topbarDesign)} · {prefs.fontBody}px</span>
            <span>{accentName} · Icons {prefs.iconSize}px · {nameOf(CARD_SURFACES, prefs.cardSurface)}</span>
          </div>
        </div>

        <div className="gr-card" style={{ padding: 0, overflow: 'hidden' }}>
          <Empty
            icon={<SearchX />}
            title="No matching records"
            text="Try a different filter."
            action={<Btn variant="soft" size="sm">Clear filter</Btn>}
          />
        </div>
      </aside>
    </div>
  );
};

export default Appearance;
