import { create } from 'zustand';

const STORAGE_KEY = 'gr-appearance';
const LEGACY_SIDEBAR_KEY = 'gr-sidebar-expanded';

export type AccentId =
  | 'crimson' | 'rose' | 'tangerine' | 'amber' | 'emerald'
  | 'teal' | 'ocean' | 'indigo' | 'plum' | 'graphite' | 'custom';
export type TextSize = 'small' | 'default' | 'large' | 'xlarge';
export type CornerStyle = 'sharp' | 'default' | 'round';
export type Density = 'compact' | 'comfortable' | 'spacious';
export type SidebarPosition = 'left' | 'right';
export type SidebarStyle = 'expanded' | 'icons' | 'hover';
export type ContentWidth = 'full' | 'boxed';
export type SidebarDesign = 'gradient' | 'surface' | 'docked' | 'docked-gradient' | 'ink' | 'floating';
export type TopbarDesign = 'minimal' | 'floating' | 'docked' | 'frosted' | 'gradient' | 'ink';
export type CardSurface = 'shadow' | 'border' | 'flat' | 'glass';
export type TableDesign = 'clean' | 'tint' | 'brand' | 'airy';
export type TabStyle = 'default' | 'underline' | 'pills' | 'filled' | 'cards' | 'chips';
export type TabPadding = 'compact' | 'standard' | 'spacious';
export type EmptyStyle = 'ring' | 'dashed' | 'tint' | 'minimal';
export type EmptyAlign = 'center' | 'left';
export type ButtonSize = 'small' | 'medium' | 'large';
export type ToastStyle = 'ink' | 'surface' | 'glass' | 'accent';
export type ToastPosition =
  | 'top-left' | 'top-center' | 'top-right'
  | 'bottom-left' | 'bottom-center' | 'bottom-right';

export interface AccentPreset {
  id: Exclude<AccentId, 'custom'>;
  name: string;
  color: string;
}

export const ACCENT_PRESETS: AccentPreset[] = [
  { id: 'crimson', name: 'Crimson', color: '#d4031a' },
  { id: 'rose', name: 'Rose', color: '#c2185b' },
  { id: 'tangerine', name: 'Tangerine', color: '#e8590c' },
  { id: 'amber', name: 'Amber', color: '#b07d00' },
  { id: 'emerald', name: 'Emerald', color: '#1e8e5a' },
  { id: 'teal', name: 'Teal', color: '#0f766e' },
  { id: 'ocean', name: 'Ocean', color: '#1a64d1' },
  { id: 'indigo', name: 'Indigo', color: '#4f46e5' },
  { id: 'plum', name: 'Plum', color: '#9333ea' },
  { id: 'graphite', name: 'Graphite', color: '#3f3f46' },
];

/** Slider ranges for the type & icon size controls. */
export const SIZE_RANGES = {
  fontHeading: { min: 18, max: 34, def: 24, label: 'Headings' },
  fontSubheading: { min: 14, max: 24, def: 18, label: 'Subheadings' },
  fontBody: { min: 12, max: 20, def: 14, label: 'Paragraphs & body' },
  fontCaption: { min: 10, max: 16, def: 12, label: 'Captions & labels' },
  iconSize: { min: 14, max: 26, def: 20, label: 'Icons' },
} as const;
export type SizeKey = keyof typeof SIZE_RANGES;

export interface AppearancePrefs {
  // Colours
  accent: AccentId;
  customAccent: string;
  highContrast: boolean;
  // Text & shape
  textSize: TextSize;
  cornerStyle: CornerStyle;
  fontHeading: number;
  fontSubheading: number;
  fontBody: number;
  fontCaption: number;
  iconSize: number;
  buttonSize: ButtonSize;
  // Layout
  density: Density;
  contentWidth: ContentWidth;
  reduceMotion: boolean;
  // Sidebar
  sidebarDesign: SidebarDesign;
  sidebarPosition: SidebarPosition;
  sidebarStyle: SidebarStyle;
  sidebarLocked: boolean;
  // Topbar
  topbarDesign: TopbarDesign;
  topbarSticky: boolean;
  topbarThemeSwitch: boolean;
  // Tables & cards
  cardSurface: CardSurface;
  tableDesign: TableDesign;
  stripedRows: boolean;
  gridlines: boolean;
  // Tabs
  tabStyle: TabStyle;
  tabPadding: TabPadding;
  tabsFullWidth: boolean;
  // Empty states
  emptyStyle: EmptyStyle;
  emptyAlign: EmptyAlign;
  emptyIcon: boolean;
  emptyAction: boolean;
  // Toasts
  toastStyle: ToastStyle;
  toastPosition: ToastPosition;
  /** Auto-dismiss time in seconds. */
  toastDuration: number;
  toastProgress: boolean;
}

export const APPEARANCE_DEFAULTS: AppearancePrefs = {
  accent: 'tangerine',
  customAccent: '#1a64d1',
  highContrast: false,
  textSize: 'default',
  cornerStyle: 'sharp',
  fontHeading: SIZE_RANGES.fontHeading.def,
  fontSubheading: SIZE_RANGES.fontSubheading.def,
  fontBody: SIZE_RANGES.fontBody.def,
  fontCaption: SIZE_RANGES.fontCaption.def,
  iconSize: SIZE_RANGES.iconSize.def,
  buttonSize: 'medium',
  density: 'compact',
  contentWidth: 'full',
  reduceMotion: false,
  sidebarDesign: 'gradient',
  sidebarPosition: 'left',
  sidebarStyle: 'hover',
  sidebarLocked: false,
  topbarDesign: 'frosted',
  topbarSticky: true,
  topbarThemeSwitch: true,
  cardSurface: 'shadow',
  tableDesign: 'clean',
  stripedRows: true,
  gridlines: false,
  tabStyle: 'default',
  tabPadding: 'standard',
  tabsFullWidth: false,
  emptyStyle: 'ring',
  emptyAlign: 'center',
  emptyIcon: true,
  emptyAction: true,
  toastStyle: 'ink',
  toastPosition: 'top-right',
  toastDuration: 3.5,
  toastProgress: true,
};

const PREF_KEYS = Object.keys(APPEARANCE_DEFAULTS) as (keyof AppearancePrefs)[];
const SIZE_KEYS = Object.keys(SIZE_RANGES) as SizeKey[];

interface AppearanceState extends AppearancePrefs {
  setPref: <K extends keyof AppearancePrefs>(key: K, value: AppearancePrefs[K]) => void;
  resetSizes: () => void;
  resetAll: () => void;

  setAccent: (accent: AccentId) => void;
  setCustomAccent: (hex: string) => void;
  setTextSize: (v: TextSize) => void;
  setCornerStyle: (v: CornerStyle) => void;
  setDensity: (v: Density) => void;
  setSidebarPosition: (v: SidebarPosition) => void;
  setSidebarStyle: (v: SidebarStyle) => void;
  setSidebarLocked: (v: boolean) => void;
  setContentWidth: (v: ContentWidth) => void;
  setStripedRows: (v: boolean) => void;
  setReduceMotion: (v: boolean) => void;
}

/** Drop unknown keys and values of the wrong type from persisted JSON. */
function sanitize(raw: Record<string, unknown>): Partial<AppearancePrefs> {
  const out: Record<string, unknown> = {};
  for (const k of PREF_KEYS) {
    if (k in raw && typeof raw[k] === typeof APPEARANCE_DEFAULTS[k]) out[k] = raw[k];
  }
  for (const k of SIZE_KEYS) {
    const v = out[k];
    if (typeof v === 'number') {
      const r = SIZE_RANGES[k];
      out[k] = Math.min(r.max, Math.max(r.min, Math.round(v)));
    }
  }
  if (typeof out.toastDuration === 'number') {
    out.toastDuration = Math.min(8, Math.max(2, out.toastDuration));
  }
  return out as Partial<AppearancePrefs>;
}

function loadPrefs(): AppearancePrefs {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) return { ...APPEARANCE_DEFAULTS, ...sanitize(JSON.parse(raw)) };
    // migrate the pre-appearance-store sidebar flag
    if (localStorage.getItem(LEGACY_SIDEBAR_KEY) === '1') {
      return { ...APPEARANCE_DEFAULTS, sidebarStyle: 'expanded' };
    }
  } catch {
    // localStorage unavailable or corrupt
  }
  return { ...APPEARANCE_DEFAULTS };
}

function hexToRgb(hex: string) {
  const c = hex.replace('#', '');
  if (c.length !== 6) return null;
  const r = parseInt(c.slice(0, 2), 16);
  const g = parseInt(c.slice(2, 4), 16);
  const b = parseInt(c.slice(4, 6), 16);
  return isNaN(r) || isNaN(g) || isNaN(b) ? null : { r, g, b };
}

function shade(hex: string, percent: number): string {
  const rgb = hexToRgb(hex);
  if (!rgb) return hex;
  const t = percent < 0 ? 0 : 255;
  const p = Math.abs(percent) / 100;
  const f = (c: number) => Math.round((t - c) * p) + c;
  return `#${((1 << 24) + (f(rgb.r) << 16) + (f(rgb.g) << 8) + f(rgb.b)).toString(16).slice(1)}`;
}

const CUSTOM_PROPS = [
  '--primary', '--primary-strong', '--grad-start', '--grad-mid', '--grad-end',
  '--tint', '--ink', '--heading', '--shadow-red',
];

export function applyAppearance(prefs: AppearancePrefs) {
  if (typeof document === 'undefined') return;
  const root = document.documentElement;
  const ds = root.dataset;

  ds.accent = prefs.accent;
  ds.contrast = prefs.highContrast ? 'high' : 'normal';
  ds.textSize = prefs.textSize;
  ds.corners = prefs.cornerStyle;
  ds.density = prefs.density;
  ds.contentWidth = prefs.contentWidth;
  ds.motion = prefs.reduceMotion ? 'reduced' : 'normal';
  ds.btnSize = prefs.buttonSize;
  ds.sidebarDesign = prefs.sidebarDesign;
  ds.sidebarPos = prefs.sidebarPosition;
  ds.topbar = prefs.topbarDesign;
  ds.topbarSticky = String(prefs.topbarSticky);
  ds.cards = prefs.cardSurface;
  ds.table = prefs.tableDesign;
  ds.striped = String(prefs.stripedRows);
  ds.gridlines = String(prefs.gridlines);
  ds.tabs = prefs.tabStyle;
  ds.tabPad = prefs.tabPadding;
  ds.tabsFull = String(prefs.tabsFullWidth);
  ds.empty = prefs.emptyStyle;
  ds.emptyAlign = prefs.emptyAlign;
  ds.emptyIcon = String(prefs.emptyIcon);
  ds.emptyAction = String(prefs.emptyAction);
  ds.toast = prefs.toastStyle;

  root.style.setProperty('--fs-heading', `${prefs.fontHeading}px`);
  root.style.setProperty('--fs-sub', `${prefs.fontSubheading}px`);
  root.style.setProperty('--fs-body', `${prefs.fontBody}px`);
  root.style.setProperty('--fs-caption', `${prefs.fontCaption}px`);
  root.style.setProperty('--ic-scale', String(+(prefs.iconSize / SIZE_RANGES.iconSize.def).toFixed(3)));

  // Preset accents are driven purely by CSS attribute rules so both themes are
  // covered; a custom hex needs computed shades applied as inline properties.
  CUSTOM_PROPS.forEach((p) => root.style.removeProperty(p));
  if (prefs.accent === 'custom' && hexToRgb(prefs.customAccent)) {
    const hex = prefs.customAccent;
    const dark = root.dataset.theme === 'dark';
    root.style.setProperty('--primary', dark ? shade(hex, 18) : hex);
    root.style.setProperty('--primary-strong', dark ? shade(hex, 34) : shade(hex, -16));
    root.style.setProperty('--grad-start', shade(hex, 14));
    root.style.setProperty('--grad-mid', hex);
    root.style.setProperty('--grad-end', shade(hex, -16));
    root.style.setProperty('--tint', `color-mix(in srgb, ${hex} ${dark ? 18 : 9}%, var(--surface))`);
    if (!dark) {
      root.style.setProperty('--ink', shade(hex, -52));
      root.style.setProperty('--heading', shade(hex, -56));
    }
    root.style.setProperty('--shadow-red', `0 12px 28px color-mix(in srgb, ${hex} 30%, transparent)`);
  }
}

function persist(prefs: AppearancePrefs) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(prefs));
  } catch {
    // localStorage unavailable
  }
}

export const pickPrefs = (s: AppearancePrefs): AppearancePrefs => {
  const out = {} as Record<string, unknown>;
  for (const k of PREF_KEYS) out[k] = s[k];
  return out as unknown as AppearancePrefs;
};

export const useAppearanceStore = create<AppearanceState>((set, get) => {
  const update = (patch: Partial<AppearancePrefs>) => {
    set(patch);
    const prefs = pickPrefs(get());
    persist(prefs);
    applyAppearance(prefs);
  };

  return {
    ...loadPrefs(),
    setPref: (key, value) => update({ [key]: value } as Partial<AppearancePrefs>),
    resetSizes: () => update({
      fontHeading: SIZE_RANGES.fontHeading.def,
      fontSubheading: SIZE_RANGES.fontSubheading.def,
      fontBody: SIZE_RANGES.fontBody.def,
      fontCaption: SIZE_RANGES.fontCaption.def,
      iconSize: SIZE_RANGES.iconSize.def,
      buttonSize: APPEARANCE_DEFAULTS.buttonSize,
      textSize: APPEARANCE_DEFAULTS.textSize,
    }),
    resetAll: () => update({ ...APPEARANCE_DEFAULTS }),

    setAccent: (accent) => update({ accent }),
    setCustomAccent: (customAccent) => update({ customAccent, accent: 'custom' }),
    setTextSize: (textSize) => update({ textSize }),
    setCornerStyle: (cornerStyle) => update({ cornerStyle }),
    setDensity: (density) => update({ density }),
    setSidebarPosition: (sidebarPosition) => update({ sidebarPosition }),
    setSidebarStyle: (sidebarStyle) => update({ sidebarStyle, sidebarLocked: false }),
    setSidebarLocked: (sidebarLocked) => update({ sidebarLocked }),
    setContentWidth: (contentWidth) => update({ contentWidth }),
    setStripedRows: (stripedRows) => update({ stripedRows }),
    setReduceMotion: (reduceMotion) => update({ reduceMotion }),
  };
});

// Apply persisted prefs at module load (before first paint where possible)
applyAppearance(loadPrefs());

// A custom accent's derived shades differ between light/dark — recompute when
// the theme attribute flips (driven by uiStore's colorMode).
try {
  new MutationObserver(() => {
    const s = useAppearanceStore.getState();
    if (s.accent === 'custom') applyAppearance(pickPrefs(s));
  }).observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme'] });
} catch {
  // observer unavailable
}
