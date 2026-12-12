// Bridge to the native (Rust) local database + background sync engine.
//
// In the desktop app, categories and items are read from and written to the
// local SQLite DB; the Rust sync engine pushes local changes to the cloud and
// pulls cloud changes in the background. In a plain browser (web build/dev
// without Tauri) or if the local DB failed to open, everything falls back to
// the cloud API.

import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { Category, Item, Expense, ExpenseCategory, RawMaterial, RawMaterialPurchase, RawMaterialTransaction, ItemRecipeLine } from '../types';
import { API_URL, api } from './api';

export interface SyncStatus {
  state: 'idle' | 'offline' | 'syncing' | 'synced' | 'error';
  phase?: string | null;
  done: number;
  total: number;
  pending: number;
  failed: number;
  lastSyncedAt?: string | null;
  message?: string | null;
}

export function isTauri(): boolean {
  return typeof window !== 'undefined' && ('__TAURI_INTERNALS__' in window || '__TAURI__' in window);
}

let nativeReady: Promise<boolean> | null = null;

/** True when the native local DB is available (desktop app, DB opened). */
export function hasNativeCatalog(): Promise<boolean> {
  if (!nativeReady) {
    nativeReady = isTauri()
      ? invoke('local_db_info').then(() => true, (e) => {
          console.warn('[nativeSync] Local DB unavailable, using cloud API:', e);
          return false;
        })
      : Promise.resolve(false);
  }
  return nativeReady;
}

// Error strings from Rust commands arrive as plain strings.
function toError(e: unknown): Error {
  return e instanceof Error ? e : new Error(String(e));
}

async function call<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(cmd, args);
  } catch (e) {
    throw toError(e);
  }
}

export const nativeCatalog = {
  listCategories: (storeId: string) => call<Category[]>('catalog_list_categories', { storeId }),
  listItems: (storeId: string) => call<Item[]>('catalog_list_items', { storeId }),
  createCategory: (storeId: string, category: Partial<Category>) =>
    call<Category>('catalog_create_category', { storeId, category }),
  updateCategory: (id: string, category: Partial<Category>) =>
    call<Category>('catalog_update_category', { id, category }),
  deleteCategory: (id: string) => call<void>('catalog_delete_category', { id }),
  reorderCategories: (storeId: string, categoryIds: string[]) =>
    call<void>('catalog_reorder_categories', { storeId, categoryIds }),
  createItem: (storeId: string, item: Partial<Item>) => call<Item>('catalog_create_item', { storeId, item }),
  updateItem: (id: string, item: Partial<Item>) => call<Item>('catalog_update_item', { id, item }),
  deleteItem: (id: string) => call<void>('catalog_delete_item', { id }),
};

export interface LocalDbStatus {
  available: boolean;
  path?: string | null;
  fallback: boolean;
  migratedFrom?: string | null;
  error?: string | null;
  notes: string[];
}

/** Where/whether the local DB opened at startup (desktop only; null in a
 *  browser). Works even when the DB could not be opened. */
export async function getLocalDbStatus(): Promise<LocalDbStatus | null> {
  if (!isTauri()) return null;
  try {
    return await invoke<LocalDbStatus>('local_db_status');
  } catch {
    return null;
  }
}

export const nativeExpenses = {
  listCategories: (storeId: string) => call<ExpenseCategory[]>('expense_list_categories', { storeId }),
  createCategory: (storeId: string, category: Partial<ExpenseCategory>) =>
    call<ExpenseCategory>('expense_create_category', { storeId, category }),
  updateCategory: (id: string, category: Partial<ExpenseCategory>) =>
    call<ExpenseCategory>('expense_update_category', { id, category }),
  deleteCategory: (id: string) => call<void>('expense_delete_category', { id }),
  /** minDate: retention cutoff (YYYY-MM-DD) for non-superadmins. */
  list: (storeId: string, startDate?: string, endDate?: string, minDate?: string) =>
    call<Expense[]>('expense_list', { storeId, startDate: startDate || null, endDate: endDate || null, minDate: minDate || null }),
  create: (storeId: string, userId: string, expense: Partial<Expense>) =>
    call<Expense>('expense_create', { storeId, userId, expense }),
  update: (id: string, expense: Partial<Expense>) => call<Expense>('expense_update', { id, expense }),
  remove: (id: string) => call<void>('expense_delete', { id }),
};

export interface TxnQueryParams {
  materialId?: string;
  type?: string;
  startDate?: string;
  endDate?: string;
  page?: number;
  limit?: number;
}

export const nativeInventory = {
  listMaterials: (storeId: string) => call<RawMaterial[]>('inventory_list_materials', { storeId }),
  createMaterial: (storeId: string, userId: string, material: Partial<RawMaterial> & { openingStock?: number }) =>
    call<RawMaterial>('inventory_create_material', { storeId, userId, material }),
  updateMaterial: (id: string, userId: string, material: Partial<RawMaterial>) =>
    call<RawMaterial>('inventory_update_material', { id, userId, material }),
  deleteMaterial: (id: string) => call<void>('inventory_delete_material', { id }),
  listPurchases: (storeId: string, p: { materialId?: string; startDate?: string; endDate?: string } = {}) =>
    call<RawMaterialPurchase[]>('inventory_list_purchases', {
      storeId, materialId: p.materialId || null, startDate: p.startDate || null, endDate: p.endDate || null,
    }),
  createPurchase: (storeId: string, userId: string, purchase: Partial<RawMaterialPurchase>) =>
    call<RawMaterialPurchase>('inventory_create_purchase', { storeId, userId, purchase }),
  updatePurchase: (id: string, userId: string, purchase: Partial<RawMaterialPurchase>) =>
    call<RawMaterialPurchase>('inventory_update_purchase', { id, userId, purchase }),
  deletePurchase: (id: string) => call<void>('inventory_delete_purchase', { id }),
  /** Array, or { items, total } when page/limit is set (same as the cloud API). */
  listTransactions: (storeId: string, query: TxnQueryParams = {}) =>
    call<RawMaterialTransaction[] | { items: RawMaterialTransaction[]; total: number }>(
      'inventory_list_transactions', { storeId, query }),
  createTransaction: (storeId: string, userId: string, transaction: Partial<RawMaterialTransaction>) =>
    call<RawMaterialTransaction>('inventory_create_transaction', { storeId, userId, transaction }),
  deleteTransaction: (id: string) => call<void>('inventory_delete_transaction', { id }),
  getRecipe: (itemId: string) => call<ItemRecipeLine[]>('inventory_get_recipe', { itemId }),
  setRecipe: (storeId: string, itemId: string, lines: { materialId: string; quantity: number }[]) =>
    call<ItemRecipeLine[]>('inventory_set_recipe', { storeId, itemId, lines }),
  /** { itemId: recipe cost } for items that have a recipe. */
  recipeCosts: (storeId: string) => call<Record<string, number>>('inventory_recipe_costs', { storeId }),
};

/** Item recipe from the local DB (desktop) or the cloud (browser). */
export async function getItemRecipe(itemId: string): Promise<ItemRecipeLine[]> {
  return (await hasNativeCatalog()) ? nativeInventory.getRecipe(itemId) : api.getItemRecipe(itemId);
}

/** Replace an item's recipe locally (desktop, synced later) or in the cloud. */
export async function saveItemRecipe(storeId: string, itemId: string, lines: { materialId: string; quantity: number }[]) {
  return (await hasNativeCatalog())
    ? nativeInventory.setRecipe(storeId, itemId, lines)
    : api.setItemRecipe(itemId, storeId, lines);
}

export interface OrderQueryParams {
  status?: string;
  from?: string;
  to?: string;
  /** undefined: 70 (cloud default); 0: all */
  limit?: number;
  sort?: string;
  minDate?: string;
}

/** Native order taking & GST billing (offline-capable). */
export const nativePos = {
  listOrders: (storeId: string, query: OrderQueryParams = {}) => call<any[]>('pos_list_orders', { storeId, query }),
  getOrder: (id: string) => call<any | null>('pos_get_order', { id }),
  createOrder: (storeId: string, userId: string, order: any) => call<any>('pos_create_order', { storeId, userId, order }),
  updateOrder: (id: string, userId: string, patch: any) => call<any>('pos_update_order', { id, userId, patch }),
  completeOrder: (id: string, userId: string, paymentMethod?: string) =>
    call<any>('pos_complete_order', { id, userId, paymentMethod: paymentMethod ?? null }),
  cancelOrder: (id: string, userId: string, reason?: string) => call<any>('pos_cancel_order', { id, userId, reason: reason ?? null }),
  mergeOrders: (id: string, mergeOrderId: string, userId: string) => call<any>('pos_merge_orders', { id, mergeOrderId, userId }),
  /** Returns the order with its issued bill embedded as `.bill`. */
  saveEBill: (storeId: string, userId: string, payload: any) => call<any>('pos_save_ebill', { storeId, userId, payload }),
  createParcel: (storeId: string, userId: string, payload: any) => call<any>('pos_create_parcel', { storeId, userId, payload }),
  savePrint: (storeId: string, userId: string, orderId: string, bill: any) =>
    call<any>('pos_save_print', { storeId, userId, orderId, bill }),
  createBill: (storeId: string, userId: string, orderId: string, bill: any) =>
    call<any>('pos_create_bill', { storeId, userId, orderId, bill }),
  listBills: (storeId: string, query: { from?: string; to?: string; limit?: number; minDate?: string } = {}) =>
    call<any[]>('pos_list_bills', { storeId, query }),
  getBill: (id: string) => call<any | null>('pos_get_bill', { id }),
  previewBill: (storeId: string, request: any) => call<any>('pos_preview_bill', { storeId, request }),
  nextInvoiceNo: (storeId: string) => call<string | null>('pos_next_invoice_no', { storeId }),
  listTables: (storeId: string) => call<any[]>('pos_list_tables', { storeId }),
  listTableSections: (storeId: string) => call<any[]>('pos_list_table_sections', { storeId }),
};

/** Business details & settings (the store row) in the local DB. Edits are
 *  validated like the cloud does, and only changed fields are queued. */
export const nativeStore = {
  list: () => call<any[]>('store_list'),
  get: (id: string) => call<any | null>('store_get', { id }),
  update: (storeId: string, role: string, patch: any) => call<any>('store_update', { storeId, role, patch }),
};

export interface LanDevice {
  id: string;
  name: string;
  blocked: boolean;
  pairedAt?: string | null;
  lastSeen?: string | null;
}

export interface LanStatus {
  enabled: boolean;
  /** Phones can find and use this desktop right now. */
  available: boolean;
  name: string;
  address?: string | null;
  port?: number | null;
  /** Phones with a live connection. */
  connected: number;
  devices: LanDevice[];
  /** One-time 6-digit code a phone enters to pair the first time. */
  pairingCode: string;
  /** Seconds until the code changes. */
  codeExpiresIn: number;
  /** Link encoded in the QR code (address + code). */
  pairUri?: string | null;
  /** QR code SVG markup (generated natively). */
  pairQrSvg?: string | null;
}

/** The local-network server phones (mario_app) connect to. */
export const nativeLan = {
  status: () => call<LanStatus>('lan_status'),
  setEnabled: (enabled: boolean) => call<void>('lan_set_enabled', { enabled }),
  newPairingCode: () => call<void>('lan_new_pairing_code'),
  setBlocked: (id: string, blocked: boolean) => call<void>('lan_set_device_blocked', { id, blocked }),
  forget: (id: string) => call<void>('lan_forget_device', { id }),
};

/** A phone on the local network asked this desktop to print a bill. */
export async function onLanBillPrint(cb: (bill: any, deviceName?: string | null) => void): Promise<UnlistenFn> {
  if (!(await hasNativeCatalog())) return () => {};
  return listen<{ bill: any; deviceName?: string | null }>('lan-bill-print', (e) => cb(e.payload.bill, e.payload.deviceName));
}

/** A phone paired (the device list changed). */
export async function onLanDevicesChanged(cb: () => void): Promise<UnlistenFn> {
  if (!(await hasNativeCatalog())) return () => {};
  return listen('lan-devices-changed', () => cb());
}

/** Table & section management in the local DB; queued and pushed to the cloud. */
export const nativeTables = {
  create: (storeId: string, table: any) => call<any>('tables_create', { storeId, table }),
  update: (id: string, table: any) => call<any>('tables_update', { id, table }),
  remove: (id: string) => call<void>('tables_delete', { id }),
  createSection: (storeId: string, name: string) => call<void>('sections_create', { storeId, name }),
  renameSection: (storeId: string, oldName: string, newName: string) =>
    call<void>('sections_rename', { storeId, oldName, newName }),
  setDefaultSection: (storeId: string, name: string) => call<void>('sections_set_default', { storeId, name }),
  deleteSection: (storeId: string, name: string) => call<void>('sections_delete', { storeId, name }),
};

/** Parcel order + bill (native on desktop, cloud in the browser). */
export async function createParcelOrder(storeId: string, userId: string, payload: any) {
  return (await hasNativeCatalog())
    ? nativePos.createParcel(storeId, userId, payload)
    : api.createParcelOrder({ ...payload, storeId });
}

/** GST bill preview (native on desktop, cloud in the browser). */
export async function previewBill(req: { storeId: string } & Record<string, any>) {
  if (await hasNativeCatalog()) {
    const { storeId, ...request } = req;
    return nativePos.previewBill(storeId, request);
  }
  return api.previewBill(req as any);
}

/** A bill with up-to-date credit-note info: the cloud when reachable (credit
 *  notes are cloud-only), else the local copy. */
export async function getBillFresh(id: string) {
  try {
    return await api.getBill(id);
  } catch (err) {
    if (await hasNativeCatalog()) {
      const local = await nativePos.getBill(id);
      if (local) return local;
    }
    throw err;
  }
}

/** Next invoice number: this device's reserved block on desktop. */
export async function getNextInvoiceNo(storeId: string): Promise<string> {
  if (await hasNativeCatalog()) {
    const n = await nativePos.nextInvoiceNo(storeId);
    if (n) return n;
  }
  return api.getNextInvoiceNo(storeId);
}

/** Ask the background engine for a sync now, without waiting for it. */
export function requestSync() {
  void syncNow().catch(() => {});
}

/** Run a sync cycle now and wait for it (e.g. before calling cloud-only APIs
 *  that need a just-created item to exist in the cloud). */
export async function syncNow(): Promise<SyncStatus | null> {
  if (!(await hasNativeCatalog())) return null;
  return call<SyncStatus>('sync_now');
}

export async function getSyncStatus(): Promise<SyncStatus | null> {
  if (!(await hasNativeCatalog())) return null;
  return call<SyncStatus>('sync_get_status');
}

export async function onSyncStatus(cb: (s: SyncStatus) => void): Promise<UnlistenFn> {
  if (!(await hasNativeCatalog())) return () => {};
  return listen<SyncStatus>('sync-status', (e) => cb(e.payload));
}

/** Fired when cloud changes were applied locally. `entities` lists what
 *  changed: category, item, expense_category, expense. */
export async function onCatalogChanged(cb: (storeId: string, entities: string[]) => void): Promise<UnlistenFn> {
  if (!(await hasNativeCatalog())) return () => {};
  return listen<{ storeId: string; entities?: string[] }>('catalog-changed', (e) =>
    cb(e.payload.storeId, e.payload.entities ?? ['category', 'item']),
  );
}

interface AuthSnapshot {
  isAuthenticated: boolean;
  token: string | null;
  currentStoreId: string | null;
}

/** Keep the Rust sync engine told about server URL, session and store.
 *  The auth store is passed in (not imported) to avoid an import cycle with
 *  dataStore. */
export async function startSyncBridge(authStore: {
  getState: () => AuthSnapshot;
  subscribe: (listener: () => void) => unknown;
}): Promise<void> {
  if (!(await hasNativeCatalog())) return;
  let last = '';
  const push = () => {
    const { isAuthenticated, token: stateToken, currentStoreId } = authStore.getState();
    // api holds the freshest token (desktop sessions are renewed in place).
    const token = isAuthenticated ? api.getToken() || stateToken : null;
    const context = { apiUrl: API_URL, token: token || null, storeId: currentStoreId || null };
    const key = JSON.stringify(context);
    if (key === last) return;
    last = key;
    invoke('sync_set_context', { context }).catch((e) => console.warn('[nativeSync] set context failed:', e));
  };
  push();
  authStore.subscribe(push);
}
