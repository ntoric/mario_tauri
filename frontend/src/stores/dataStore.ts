import { create } from 'zustand';
import { api } from '../services/api';
import { useAuthStore, registerLoadedStores } from './authStore';
import { cache, cacheKeys } from '../utils/cache';
import { hasNativeCatalog, nativeCatalog, nativeExpenses, nativeInventory, nativePos, nativeStore, nativeTables, saveItemRecipe, syncNow, getNextInvoiceNo as nextInvoiceNo } from '../services/nativeSync';
import type { User, Category, Item, Table, TableSection, Order, Bill, Store, ExpenseCategory, Expense, RawMaterial, RawMaterialPurchase, RawMaterialTransaction } from '../types';

// Last date range the expenses screen asked for, so a background refresh
// (cloud changes pulled by the native sync) keeps the user's filter.
let lastExpenseRange: { startDate?: string; endDate?: string } = {};
// Same for the order and bill lists (Tables shows active orders, History all).
let lastOrderOptions: { status?: string; limit?: number; sort?: string } | undefined;
let lastBillLimit: number | undefined;
// Same for the purchases list filter.
let lastPurchaseParams: { materialId?: string; startDate?: string; endDate?: string } | undefined;

/** Cloud's computeItemProfit, for recipe costs computed locally. */
function withProfit(item: Item, totalCost: number): Item {
  if (totalCost <= 0) return { ...item, totalCost: 0, profit: 0, profitPercent: 0 };
  const profit = item.price - totalCost;
  return { ...item, totalCost, profit, profitPercent: item.price > 0 ? (profit / item.price) * 100 : 0 };
}

/** Retention cutoff (YYYY-MM-DD) the cloud applies to non-superadmins;
 *  mirrored locally since the desktop DB keeps the full history. Pure on its
 *  inputs (reading useAuthStore here creates a type cycle with authStore). */
function retentionMinDate(user: User | null, storeId: string | null, stores: Store[]): string | undefined {
  if (!user || user.role === 'superadmin' || !storeId) return undefined;
  const store = stores.find((s) => s.id === storeId) ?? user.stores?.find((s) => s.id === storeId);
  const days = store?.dataRetentionDays ?? 0;
  if (days <= 0) return undefined;
  const d = new Date();
  d.setDate(d.getDate() - days);
  return d.toISOString().split('T')[0];
}

export interface RawMaterialTxnQuery {
  materialId?: string;
  type?: string;
  startDate?: string;
  endDate?: string;
  page?: number;
  limit?: number;
}

interface DataState {
  // Data
  stores: Store[];
  categories: Category[];
  items: Item[];
  tables: Table[];
  tableSections: TableSection[];
  orders: Order[];
  bills: Bill[];
  users: any[];
  expenseCategories: ExpenseCategory[];
  expenses: Expense[];
  rawMaterials: RawMaterial[];
  rawMaterialPurchases: RawMaterialPurchase[];
  rawMaterialTransactions: RawMaterialTransaction[];
  rawMaterialTransactionsTotal: number;
  rawMaterialTxnQuery: RawMaterialTxnQuery;
  
  // Loading states
  isLoading: boolean;
  isInitialized: boolean;
  
  // Actions
  initialize: () => Promise<void>;
  refreshData: (force?: boolean) => Promise<void>;
  clearCache: () => void;
  
  // Store management
  fetchStores: () => Promise<void>;
  createStore: (store: Partial<Store>) => Promise<Store>;
  updateStore: (id: string, store: Partial<Store>) => Promise<void>;
  deleteStore: (id: string) => Promise<void>;
  switchStore: (storeId: string) => Promise<void>;
  
  // Categories
  fetchCategories: () => Promise<void>;
  createCategory: (category: Omit<Category, 'id' | 'storeId' | 'isActive'> & Partial<Pick<Category, 'isActive'>>) => Promise<void>;
  updateCategory: (id: string, category: Partial<Category>) => Promise<void>;
  deleteCategory: (id: string) => Promise<void>;
  reorderCategories: (categoryIds: string[]) => Promise<void>;
  
  // Items
  fetchItems: (options?: { includeProfit?: boolean }) => Promise<void>;
  createItem: (
    item: Omit<Item, 'id' | 'storeId' | 'isActive'> & Partial<Pick<Item, 'isActive'>>,
    options?: { skipRefresh?: boolean }
  ) => Promise<Item>;
  updateItem: (id: string, item: Partial<Item>) => Promise<void>;
  deleteItem: (id: string) => Promise<void>;
  
  // Tables
  fetchTables: () => Promise<void>;
  fetchTableSections: () => Promise<void>;
  createTable: (table: Omit<Table, 'id' | 'storeId' | 'isActive'> & Partial<Pick<Table, 'isActive'>>) => Promise<void>;
  updateTable: (id: string, table: Partial<Table>) => Promise<void>;
  deleteTable: (id: string) => Promise<void>;
  createTableSection: (name: string) => Promise<void>;
  renameTableSection: (oldName: string, newName: string) => Promise<void>;
  deleteTableSection: (name: string) => Promise<void>;
  setDefaultTableSection: (name: string) => Promise<void>;
  
  // Orders
  fetchOrders: (options?: { status?: string; limit?: number; sort?: string }) => Promise<void>;
  createOrder: (order: Omit<Order, 'id' | 'storeId' | 'status' | 'createdAt' | 'updatedAt' | 'createdBy'> & Partial<Pick<Order, 'status' | 'createdBy'>>, options?: { skipRefresh?: boolean }) => Promise<Order>;
  saveEBill: (order: Omit<Order, 'id' | 'storeId' | 'status' | 'createdAt' | 'updatedAt' | 'createdBy'> & Partial<Pick<Order, 'status' | 'createdBy'>>, options?: { skipRefresh?: boolean }) => Promise<Order>;
  savePrint: (orderId: string, bill: Omit<Bill, 'id' | 'storeId' | 'items' | 'isPrinted' | 'generatedAt' | 'generatedBy'> & Partial<Pick<Bill, 'items' | 'isPrinted' | 'generatedAt' | 'generatedBy'>>, options?: { skipRefresh?: boolean }) => Promise<Bill | undefined>;
  updateOrder: (id: string, order: Partial<Order>, options?: { skipRefresh?: boolean }) => Promise<void>;
  completeOrder: (id: string, paymentMethod?: string, options?: { skipRefresh?: boolean }) => Promise<void>;
  cancelOrder: (id: string, reason?: string, options?: { skipRefresh?: boolean }) => Promise<void>;
  mergeOrders: (id: string, mergeOrderId: string) => Promise<void>;
  getActiveOrderByTable: (tableId: string) => Order | undefined;
  
  // Bills
  fetchBills: (bypassCache?: boolean, limit?: number) => Promise<void>;
  /** Issue the GST bill for an order. Amounts are always computed from the
   *  order (client totals are ignored), so only the order id and bill
   *  options (payment, customer, discount, buyer) matter. */
  createBill: (bill: Partial<Bill> & { orderId: string }) => Promise<Bill>;
  enqueueBill: (bill: Omit<Bill, 'id' | 'storeId' | 'items' | 'isPrinted' | 'generatedAt' | 'generatedBy'> & Partial<Pick<Bill, 'items' | 'isPrinted' | 'generatedAt' | 'generatedBy'>>) => Promise<void>;
  getNextInvoiceNo: () => Promise<string>;
  gstMeta: import('../types').GstMeta | null;
  fetchGstMeta: () => Promise<import('../types').GstMeta>;
  
  // Users
  fetchUsers: () => Promise<void>;
  createUser: (user: any) => Promise<void>;
  updateUser: (id: string, user: any) => Promise<void>;
  deleteUser: (id: string) => Promise<void>;
  changePassword: (currentPassword: string, newPassword: string) => Promise<void>;
  resetPassword: (userId: string, password: string) => Promise<void>;

  // Expense Categories
  fetchExpenseCategories: () => Promise<void>;
  createExpenseCategory: (category: Omit<ExpenseCategory, 'id' | 'storeId' | 'isActive' | 'createdAt'>) => Promise<void>;
  updateExpenseCategory: (id: string, category: Partial<ExpenseCategory>) => Promise<void>;
  deleteExpenseCategory: (id: string) => Promise<void>;

  // Expenses
  fetchExpenses: (startDate?: string, endDate?: string) => Promise<void>;
  /** Re-run fetchExpenses with the last requested date range. */
  refreshExpenses: () => Promise<void>;
  createExpense: (expense: Omit<Expense, 'id' | 'storeId' | 'isActive' | 'createdAt' | 'updatedAt' | 'createdBy'>) => Promise<void>;
  updateExpense: (id: string, expense: Partial<Expense>) => Promise<void>;
  deleteExpense: (id: string) => Promise<void>;

  // Raw Materials (inventory)
  fetchRawMaterials: () => Promise<void>;
  createRawMaterial: (material: Partial<RawMaterial> & { openingStock?: number }) => Promise<RawMaterial>;
  updateRawMaterial: (id: string, material: Partial<RawMaterial>) => Promise<void>;
  deleteRawMaterial: (id: string) => Promise<void>;

  // Raw Material Purchases
  fetchRawMaterialPurchases: (params?: { materialId?: string; startDate?: string; endDate?: string }) => Promise<void>;
  createRawMaterialPurchase: (purchase: Partial<RawMaterialPurchase>) => Promise<void>;
  updateRawMaterialPurchase: (id: string, purchase: Partial<RawMaterialPurchase>) => Promise<void>;
  deleteRawMaterialPurchase: (id: string) => Promise<void>;

  // Raw Material Stock Transactions
  fetchRawMaterialTransactions: (params?: RawMaterialTxnQuery) => Promise<void>;
  createRawMaterialTransaction: (txn: Partial<RawMaterialTransaction>) => Promise<void>;
  deleteRawMaterialTransaction: (id: string) => Promise<void>;

  /** Re-fetch orders, bills, tables and sections with the current filters. */
  refreshOrdersAndBills: () => Promise<void>;
  /** Re-fetch materials, purchases and transactions with the current filters. */
  refreshInventory: () => Promise<void>;

  // Item Recipes — replaces an item's recipe and refreshes cost/profit data
  setItemRecipe: (itemId: string, lines: { materialId: string; quantity: number }[]) => Promise<void>;
}

const BILLS_CACHE_TTL = 3 * 60 * 1000;

// Dedupe by bill id and order: IssueBill can return an already-issued bill
// (e.g. print-only followed by print-and-complete), which must not produce a
// second entry in the list.
const prependBill = (bills: Bill[], bill: Bill): Bill[] => [
  bill,
  ...bills.filter(b => b.id !== bill.id && b.orderId !== bill.orderId),
];

export const useDataStore = create<DataState>((set, get) => ({
  stores: [],
  categories: [],
  items: [],
  tables: [],
  tableSections: [],
  orders: [],
  bills: [],
  users: [],
  expenseCategories: [],
  expenses: [],
  rawMaterials: [],
  rawMaterialPurchases: [],
  rawMaterialTransactions: [],
  rawMaterialTransactionsTotal: 0,
  rawMaterialTxnQuery: {},
  isLoading: false,
  isInitialized: false,

  initialize: async () => {
    if (get().isInitialized) return;
    
    // Clear cache on app startup
    cache.clear();
    
    await get().refreshData();
    set({ isInitialized: true });
  },

  refreshData: async (force = false) => {
    // Clear cache if force refresh
    if (force) {
      cache.clear();
    }

    // Always fetch stores first (needed to determine current store for business_admin/staff)
    await get().fetchStores();
    
    // Ensure store is selected after fetching stores
    const authStore = useAuthStore.getState();
    authStore.ensureStoreSelected();
    
    const currentStoreId = authStore.currentStoreId;
    
    // If still no store selected, skip fetching store-specific data
    if (!currentStoreId) {
      console.warn('[DataStore] No store selected, skipping store-specific data fetch');
      return;
    }

    set({ isLoading: true });
    try {
      await Promise.all([
        get().fetchCategories(),
        get().fetchItems(),
        get().fetchTables(),
        get().fetchTableSections(),
        get().fetchOrders(), // bounded by the backend default limit
        get().fetchBills(),
        get().fetchUsers(),
      ]);
    } finally {
      set({ isLoading: false });
    }
  },

  clearCache: () => {
    cache.clear();
    console.log('[DataStore] Cache cleared manually');
  },

  // Store management
  fetchStores: async () => {
    try {
      const cacheKey = cacheKeys.stores();
      if (await hasNativeCatalog()) {
        // Desktop: the local rows win (they include edits still being synced);
        // the cloud list adds stores this device doesn't hold. Offline, local only.
        const local: Store[] = await nativeStore.list().catch(() => []);
        let cloud: Store[] | null = cache.get<Store[]>(cacheKey) ?? null;
        if (!cloud) {
          cloud = await api.getStores().catch(() => null);
          if (cloud) cache.set(cacheKey, cloud);
        }
        const localById = new Map(local.map((s) => [s.id, s]));
        set({ stores: cloud ? cloud.map((s) => ({ ...s, ...localById.get(s.id) })) : local });
        return;
      }

      // Try cache first
      const cached = cache.get<Store[]>(cacheKey);
      if (cached) {
        set({ stores: cached });
        return;
      }
      
      const stores = await api.getStores();
      cache.set(cacheKey, stores);
      set({ stores });
    } catch (error) {
      console.error('Failed to fetch stores:', error);
    }
  },

  createStore: async (store) => {
    const newStore = await api.createStore(store);
    cache.delete(cacheKeys.stores());
    await get().fetchStores();
    return newStore;
  },

  updateStore: async (id, store) => {
    // Desktop edits stores it holds locally (works offline, synced later);
    // other stores (superadmin managing all stores) go to the cloud.
    if ((await hasNativeCatalog()) && (await nativeStore.get(id).catch(() => null))) {
      await nativeStore.update(id, useAuthStore.getState().user?.role ?? '', store);
    } else {
      await api.updateStore(id, store);
    }
    cache.delete(cacheKeys.stores());
    await get().fetchStores();
  },

  deleteStore: async (id) => {
    await api.deleteStore(id);
    cache.delete(cacheKeys.stores());
    await get().fetchStores();
  },

  switchStore: async (storeId) => {
    await api.switchStore(storeId);
    useAuthStore.getState().setCurrentStore(storeId);
    
    // Drop all store-scoped data so the previous store's records are never
    // rendered under the newly selected store while refetch is in flight.
    set({
      categories: [],
      items: [],
      tables: [],
      tableSections: [],
      orders: [],
      bills: [],
      expenseCategories: [],
      expenses: [],
      rawMaterials: [],
      rawMaterialPurchases: [],
      rawMaterialTransactions: [],
      rawMaterialTransactionsTotal: 0,
      rawMaterialTxnQuery: {},
    });

    // Clear store-specific cache when switching stores
    cache.deleteByPrefix('categories:');
    cache.deleteByPrefix('items:');
    cache.deleteByPrefix('orders:');
    cache.deleteByPrefix('bills:');
    
    await get().refreshData();
  },

  // Categories
  fetchCategories: async () => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      // Desktop: the local DB is the source of truth (kept in sync natively).
      if (await hasNativeCatalog()) {
        set({ categories: await nativeCatalog.listCategories(currentStoreId) });
        return;
      }

      const cacheKey = cacheKeys.categories(currentStoreId);
      
      // Try cache first
      const cached = cache.get<Category[]>(cacheKey);
      if (cached) {
        set({ categories: cached });
        return;
      }
      
      const categories = await api.getCategories(currentStoreId);
      cache.set(cacheKey, categories);
      set({ categories });
    } catch (error) {
      console.error('Failed to fetch categories:', error);
    }
  },

  createCategory: async (category) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeCatalog.createCategory(currentStoreId, category);
    } else {
      await api.createCategory({ ...category, storeId: currentStoreId });
    }
    cache.delete(cacheKeys.categories(currentStoreId));
    await get().fetchCategories();
  },

  updateCategory: async (id, category) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeCatalog.updateCategory(id, category);
    } else {
      await api.updateCategory(id, category);
    }
    cache.delete(cacheKeys.categories(currentStoreId));
    await get().fetchCategories();
  },

  deleteCategory: async (id) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeCatalog.deleteCategory(id);
    } else {
      await api.deleteCategory(id);
    }
    cache.delete(cacheKeys.categories(currentStoreId));
    await get().fetchCategories();
  },

  reorderCategories: async (categoryIds) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeCatalog.reorderCategories(currentStoreId, categoryIds);
    } else {
      await api.reorderCategories(currentStoreId, categoryIds);
    }
    cache.delete(cacheKeys.categories(currentStoreId));
    await get().fetchCategories();
  },

  // Items
  fetchItems: async (options?: { includeProfit?: boolean }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    const includeProfit = options?.includeProfit ?? false;
    try {
      if (await hasNativeCatalog()) {
        let items = await nativeCatalog.listItems(currentStoreId);
        if (!includeProfit) {
          set({ items });
          return;
        }
        // Recipe-based cost is computed locally (recipes + material avg cost
        // live in the local DB). Items without a recipe use legacy per-item
        // expense entries, which are still cloud-only: overlay those online.
        const recipeCost = await nativeInventory.recipeCosts(currentStoreId);
        items = items.map((i) => (i.id in recipeCost ? withProfit(i, recipeCost[i.id]) : i));
        set({ items });
        api.getItems(currentStoreId, true).then((cloudItems: Item[]) => {
          if (useAuthStore.getState().currentStoreId !== currentStoreId) return;
          const byId = new Map(cloudItems.map(i => [i.id, i]));
          set(state => ({
            items: state.items.map(i => {
              const c = byId.get(i.id);
              return c && !(i.id in recipeCost)
                ? { ...i, totalCost: c.totalCost, profit: c.profit, profitPercent: c.profitPercent }
                : i;
            }),
          }));
        }).catch(() => { /* offline — items without a recipe keep empty profit columns */ });
        return;
      }

      const cacheKey = cacheKeys.items(currentStoreId, includeProfit);
      
      // Try cache first
      const cached = cache.get<Item[]>(cacheKey);
      if (cached) {
        set({ items: cached });
        return;
      }
      
      const items = await api.getItems(currentStoreId, includeProfit);
      cache.set(cacheKey, items);
      set({ items });
    } catch (error) {
      console.error('Failed to fetch items:', error);
    }
  },

  createItem: async (item, options) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    const created = (await hasNativeCatalog())
      ? await nativeCatalog.createItem(currentStoreId, item)
      : await api.createItem({ ...item, storeId: currentStoreId }) as Item;
    cache.delete(cacheKeys.items(currentStoreId, false));
    cache.delete(cacheKeys.items(currentStoreId, true));
    if (!options?.skipRefresh) {
      await get().fetchItems({ includeProfit: true });
    }
    return created;
  },

  updateItem: async (id, item) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeCatalog.updateItem(id, item);
    } else {
      await api.updateItem(id, item);
    }
    cache.delete(cacheKeys.items(currentStoreId, false));
    cache.delete(cacheKeys.items(currentStoreId, true));
    await get().fetchItems({ includeProfit: true });
  },

  deleteItem: async (id) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeCatalog.deleteItem(id);
    } else {
      await api.deleteItem(id);
    }
    cache.delete(cacheKeys.items(currentStoreId, false));
    cache.delete(cacheKeys.items(currentStoreId, true));
    await get().fetchItems({ includeProfit: true });
  },

  // Tables
  fetchTables: async () => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      // Desktop: tables are synced down and read locally (managed online).
      const tables = (await hasNativeCatalog())
        ? await nativePos.listTables(currentStoreId)
        : await api.getTables(currentStoreId);
      set({ tables });
    } catch (error) {
      console.error('Failed to fetch tables:', error);
    }
  },

  fetchTableSections: async () => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      const sections = (await hasNativeCatalog())
        ? await nativePos.listTableSections(currentStoreId)
        : await api.getTableSections(currentStoreId);
      set({ tableSections: sections || [] });
    } catch (error) {
      console.error('Failed to fetch table sections:', error);
    }
  },

  createTable: async (table) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) await nativeTables.create(currentStoreId, table);
    else await api.createTable({ ...table, storeId: currentStoreId });
    await get().fetchTables();
  },

  updateTable: async (id, table) => {
    if (await hasNativeCatalog()) {
      // Native update replaces the row (like PUT), so start from the current table.
      const current = get().tables.find((t) => t.id === id);
      await nativeTables.update(id, { ...current, ...table });
    } else await api.updateTable(id, table);
    await get().fetchTables();
  },

  deleteTable: async (id) => {
    if (await hasNativeCatalog()) await nativeTables.remove(id);
    else await api.deleteTable(id);
    await get().fetchTables();
  },

  createTableSection: async (name) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) await nativeTables.createSection(currentStoreId, name);
    else await api.createTableSection(currentStoreId, name);
    await get().fetchTableSections();
  },

  renameTableSection: async (oldName, newName) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) await nativeTables.renameSection(currentStoreId, oldName, newName);
    else await api.renameTableSection(currentStoreId, oldName, newName);
    await Promise.all([get().fetchTableSections(), get().fetchTables()]);
  },

  deleteTableSection: async (name) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) await nativeTables.deleteSection(currentStoreId, name);
    else await api.deleteTableSection(currentStoreId, name);
    await Promise.all([get().fetchTableSections(), get().fetchTables()]);
  },

  setDefaultTableSection: async (name) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) await nativeTables.setDefaultSection(currentStoreId, name);
    else await api.setDefaultTableSection(currentStoreId, name);
    await get().fetchTableSections();
  },

  // Orders
  fetchOrders: async (options?: { status?: string; limit?: number; sort?: string }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      lastOrderOptions = options;
      const orders = (await hasNativeCatalog())
        ? await nativePos.listOrders(currentStoreId, {
            status: options?.status, limit: options?.limit, sort: options?.sort,
            minDate: retentionMinDate(useAuthStore.getState().user, currentStoreId, get().stores),
          })
        : await api.getOrders(currentStoreId, options?.status, options?.limit, options?.sort);
      set({ orders });
    } catch (error) {
      console.error('Failed to fetch orders:', error);
    }
  },

  createOrder: async (order, options?: { skipRefresh?: boolean }) => {
    let currentStoreId = useAuthStore.getState().currentStoreId;
    let currentUser = useAuthStore.getState().user;

    // If user is null, try to refresh from server
    if (!currentUser) {
      const authStore = useAuthStore.getState();
      currentUser = await authStore.refreshUser();
      currentStoreId = authStore.currentStoreId;
    }

    if (!currentStoreId || !currentUser) {
      console.error('[DataStore] Auth failed:', { currentStoreId, currentUser });
      throw new Error('User or store not authenticated');
    }
    const newOrder = (await hasNativeCatalog())
      ? await nativePos.createOrder(currentStoreId, currentUser.id, order)
      : await api.createOrder({
          ...order,
          storeId: currentStoreId,
          createdBy: currentUser.id,
        });

    if (!options?.skipRefresh) {
      // Optimistic update: add new order to the beginning of the array
      set(state => ({ orders: [newOrder, ...state.orders] }));
    }
    return newOrder;
  },

  saveEBill: async (order, options?: { skipRefresh?: boolean }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    const savedOrder = (await hasNativeCatalog())
      ? await nativePos.saveEBill(currentStoreId, currentUser.id, order)
      : await api.saveEBill({
          ...order,
          storeId: currentStoreId,
          createdBy: currentUser.id,
        });

    if (!options?.skipRefresh) {
      // Optimistic update: add new order to the beginning of the array
      set(state => ({ orders: [savedOrder, ...state.orders] }));
      // The response embeds the issued bill — prepend it instead of
      // refetching the entire bill history.
      if (savedOrder.bill) {
        set(state => ({ bills: prependBill(state.bills, savedOrder.bill!) }));
        cache.set(cacheKeys.bills(currentStoreId), get().bills, BILLS_CACHE_TTL);
      }
    }
    return savedOrder;
  },


  savePrint: async (orderId, bill, options?: { skipRefresh?: boolean }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    const completedOrder = (await hasNativeCatalog())
      ? await nativePos.savePrint(currentStoreId, currentUser.id, orderId, bill)
      : await api.savePrint(orderId, {
          ...bill,
          storeId: currentStoreId,
          generatedBy: currentUser.id,
        });

    if (!options?.skipRefresh) {
      // Optimistic update: update the order with completed status
      if (completedOrder) {
        set(state => ({
          orders: state.orders.map(o => o.id === orderId ? completedOrder : o)
        }));
      }
      // The response embeds the issued bill — prepend it instead of
      // refetching the entire bill history.
      if (completedOrder?.bill) {
        set(state => ({ bills: prependBill(state.bills, completedOrder.bill!) }));
        cache.set(cacheKeys.bills(currentStoreId), get().bills, BILLS_CACHE_TTL);
      }
    }
    return completedOrder?.bill;
  },

  updateOrder: async (id, order, options?: { skipRefresh?: boolean }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    const updatedOrder = (await hasNativeCatalog())
      ? await nativePos.updateOrder(id, useAuthStore.getState().user?.id ?? '', order)
      : await api.updateOrder(id, order);

    if (!options?.skipRefresh) {
      // Optimistic update: update the order in the array
      set(state => ({
        orders: state.orders.map(o => o.id === id ? updatedOrder : o)
      }));
    }
  },

  completeOrder: async (id, paymentMethod, options?: { skipRefresh?: boolean }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativePos.completeOrder(id, useAuthStore.getState().user?.id ?? '', paymentMethod);
    } else {
      await api.completeOrder(id, paymentMethod);
    }

    if (!options?.skipRefresh) {
      // Optimistic update: remove completed order from active orders
      set(state => ({
        orders: state.orders.map(o => o.id === id ? { ...o, status: 'completed', paymentMethod: paymentMethod || o.paymentMethod } : o)
      }));
    }
  },

  cancelOrder: async (id, reason, options?: { skipRefresh?: boolean }) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    const cancelledOrder = (await hasNativeCatalog())
      ? await nativePos.cancelOrder(id, useAuthStore.getState().user?.id ?? '', reason)
      : await api.cancelOrder(id, reason);

    if (!options?.skipRefresh) {
      // Optimistic update: update the order status to cancelled
      if (cancelledOrder) {
        set(state => ({
          orders: state.orders.map(o => o.id === id ? cancelledOrder : o)
        }));
      }
      // Cancelling an order also cancels its bill server-side.
      set(state => ({
        bills: state.bills.map(b => b.orderId === id ? { ...b, status: 'cancelled' } : b)
      }));
      cache.set(cacheKeys.bills(currentStoreId), get().bills, BILLS_CACHE_TTL);
    }
  },

  mergeOrders: async (id, mergeOrderId) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    const merged = (await hasNativeCatalog())
      ? await nativePos.mergeOrders(id, mergeOrderId, useAuthStore.getState().user?.id ?? '')
      : await api.mergeOrders(id, mergeOrderId);
    if (merged?.id) {
      // Optimistic update: swap in the merged order and drop the folded one.
      set(state => ({
        orders: state.orders.map(o => o.id === id ? merged : o).filter(o => o.id !== mergeOrderId)
      }));
    } else {
      await get().fetchOrders({ status: 'active' });
    }
  },

  getActiveOrderByTable: (tableId) => {
    return get().orders.find(o => o.tableId === tableId && o.status === 'active');
  },

  // Bills
  fetchBills: async (bypassCache = false, limit?: number) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      lastBillLimit = limit;
      if (await hasNativeCatalog()) {
        // Local reads are cheap: no cache layer needed.
        const bills = await nativePos.listBills(currentStoreId, {
          limit,
          minDate: retentionMinDate(useAuthStore.getState().user, currentStoreId, get().stores),
        });
        set({ bills });
        return;
      }
      const cacheKey = cacheKeys.bills(currentStoreId);

      if (!bypassCache) {
        // Try cache first
        const cached = cache.get<Bill[]>(cacheKey);
        if (cached) {
          set({ bills: cached });
          return;
        }
      }

      const bills = await api.getBills(currentStoreId, limit);
      cache.set(cacheKey, bills, BILLS_CACHE_TTL);
      set({ bills });
    } catch (error) {
      console.error('Failed to fetch bills:', error);
    }
  },

  createBill: async (bill) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    const created = ((await hasNativeCatalog())
      ? await nativePos.createBill(currentStoreId, currentUser.id, (bill as any).orderId, bill)
      : await api.createBill({
          ...bill,
          storeId: currentStoreId,
          generatedBy: currentUser.id,
        })) as Bill;
    // The response is the issued bill — prepend it instead of refetching the
    // entire bill history.
    set(state => ({ bills: prependBill(state.bills, created) }));
    cache.set(cacheKeys.bills(currentStoreId), get().bills, BILLS_CACHE_TTL);
    return created;
  },

  gstMeta: null,
  fetchGstMeta: async () => {
    if (get().gstMeta) return get().gstMeta!;
    const meta = await api.getGstMeta();
    set({ gstMeta: meta });
    return meta as import('../types').GstMeta;
  },

  enqueueBill: async (bill) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    const currentStore = get().stores.find(s => s.id === currentStoreId);
    if (!currentStore?.remoteBillingEnabled) {
      throw new Error('Remote Billing is not enabled for this store.');
    }

    // Remote billing (print on another device) is cloud-only: make sure the
    // desktop's pending order changes reached the cloud first.
    const native = await hasNativeCatalog();
    if (native) await syncNow();
    await api.enqueueBill({
      ...bill,
      storeId: currentStoreId,
      generatedBy: currentUser.id,
    });
    // A real bill is issued server-side before queueing, but the response
    // doesn't carry it — drop the cached list so the next fetch sees it.
    cache.delete(cacheKeys.bills(currentStoreId));

    // Mark order as completed and release the table
    const completed = native
      ? await nativePos.completeOrder(bill.orderId, currentUser.id, bill.paymentMethod || 'cash')
      : await api.completeOrder(bill.orderId, bill.paymentMethod || 'cash');
    if (completed?.id) {
      set(state => ({
        orders: state.orders.map(o => o.id === bill.orderId ? completed : o)
      }));
    } else {
      await get().fetchOrders({ status: 'active' });
    }
  },

  getNextInvoiceNo: async () => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    return nextInvoiceNo(currentStoreId);
  },

  // Users
  fetchUsers: async () => {
    try {
      const cacheKey = cacheKeys.users();
      
      // Try cache first
      const cached = cache.get<any[]>(cacheKey);
      if (cached) {
        set({ users: cached });
        return;
      }
      
      const users = await api.getUsers();
      cache.set(cacheKey, users);
      set({ users });
    } catch (error) {
      console.error('Failed to fetch users:', error);
    }
  },

  createUser: async (user) => {
    try {
      await api.createUser(user);
      cache.delete(cacheKeys.users());
      await get().fetchUsers();
    } catch (error: any) {
      console.error('Create user error:', error);
      throw error;
    }
  },

  updateUser: async (id, user) => {
    await api.updateUser(id, user);
    cache.delete(cacheKeys.users());
    await get().fetchUsers();
  },

  deleteUser: async (id) => {
    await api.deleteUser(id);
    cache.delete(cacheKeys.users());
    await get().fetchUsers();
  },

  changePassword: async (currentPassword, newPassword) => {
    await api.changePassword(currentPassword, newPassword);
  },

  resetPassword: async (userId, password) => {
    await api.resetPassword(userId, password);
  },

  // Expense Categories
  fetchExpenseCategories: async () => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      const expenseCategories = (await hasNativeCatalog())
        ? await nativeExpenses.listCategories(currentStoreId)
        : await api.getExpenseCategories(currentStoreId);
      set({ expenseCategories: expenseCategories || [] });
    } catch (error) {
      console.error('Failed to fetch expense categories:', error);
    }
  },

  createExpenseCategory: async (category) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    if (await hasNativeCatalog()) {
      await nativeExpenses.createCategory(currentStoreId, category);
    } else {
      await api.createExpenseCategory({ ...category, storeId: currentStoreId });
    }
    await get().fetchExpenseCategories();
  },

  updateExpenseCategory: async (id, category) => {
    if (await hasNativeCatalog()) {
      await nativeExpenses.updateCategory(id, category);
    } else {
      await api.updateExpenseCategory(id, category);
    }
    await get().fetchExpenseCategories();
  },

  deleteExpenseCategory: async (id) => {
    if (await hasNativeCatalog()) {
      await nativeExpenses.deleteCategory(id);
    } else {
      await api.deleteExpenseCategory(id);
    }
    await get().fetchExpenseCategories();
  },

  // Expenses
  fetchExpenses: async (startDate, endDate) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    lastExpenseRange = { startDate, endDate };
    try {
      const expenses = (await hasNativeCatalog())
        ? await nativeExpenses.list(
            currentStoreId, startDate, endDate,
            retentionMinDate(useAuthStore.getState().user, currentStoreId, get().stores),
          )
        : await api.getExpenses(currentStoreId, startDate, endDate);
      set({ expenses: expenses || [] });
    } catch (error) {
      console.error('Failed to fetch expenses:', error);
    }
  },

  refreshExpenses: async () => {
    await get().fetchExpenses(lastExpenseRange.startDate, lastExpenseRange.endDate);
  },

  createExpense: async (expense) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    if (await hasNativeCatalog()) {
      await nativeExpenses.create(currentStoreId, currentUser.id, expense);
    } else {
      await api.createExpense({
        ...expense,
        storeId: currentStoreId,
        createdBy: currentUser.id,
      });
    }
    await get().fetchExpenses();
  },

  updateExpense: async (id, expense) => {
    if (await hasNativeCatalog()) {
      await nativeExpenses.update(id, expense);
    } else {
      await api.updateExpense(id, expense);
    }
    await get().fetchExpenses();
  },

  deleteExpense: async (id) => {
    if (await hasNativeCatalog()) {
      await nativeExpenses.remove(id);
    } else {
      await api.deleteExpense(id);
    }
    await get().fetchExpenses();
  },

  // Raw Materials (inventory) — local DB on desktop (synced natively), cloud API otherwise
  fetchRawMaterials: async () => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      const rawMaterials = (await hasNativeCatalog())
        ? await nativeInventory.listMaterials(currentStoreId)
        : await api.getRawMaterials(currentStoreId);
      set({ rawMaterials: rawMaterials || [] });
    } catch (error) {
      console.error('Failed to fetch raw materials:', error);
    }
  },

  createRawMaterial: async (material) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    const created: RawMaterial = (await hasNativeCatalog())
      ? await nativeInventory.createMaterial(currentStoreId, currentUser.id, material)
      : await api.createRawMaterial({ ...material, storeId: currentStoreId, createdBy: currentUser.id });
    await get().fetchRawMaterials();
    return created;
  },

  updateRawMaterial: async (id, material) => {
    const currentUser = useAuthStore.getState().user;
    if (await hasNativeCatalog()) {
      await nativeInventory.updateMaterial(id, currentUser?.id ?? '', material);
    } else {
      await api.updateRawMaterial(id, material);
    }
    await get().fetchRawMaterials();
  },

  deleteRawMaterial: async (id) => {
    if (await hasNativeCatalog()) {
      await nativeInventory.deleteMaterial(id);
    } else {
      await api.deleteRawMaterial(id);
    }
    await get().fetchRawMaterials();
  },

  // Raw Material Purchases — writes affect stock, so materials are refreshed too
  fetchRawMaterialPurchases: async (params) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    lastPurchaseParams = params;
    try {
      const rawMaterialPurchases = (await hasNativeCatalog())
        ? await nativeInventory.listPurchases(currentStoreId, params)
        : await api.getRawMaterialPurchases(currentStoreId, params);
      set({ rawMaterialPurchases: rawMaterialPurchases || [] });
    } catch (error) {
      console.error('Failed to fetch raw material purchases:', error);
    }
  },

  createRawMaterialPurchase: async (purchase) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    if (await hasNativeCatalog()) {
      await nativeInventory.createPurchase(currentStoreId, currentUser.id, purchase);
    } else {
      await api.createRawMaterialPurchase({ ...purchase, storeId: currentStoreId, createdBy: currentUser.id });
    }
    await Promise.all([get().fetchRawMaterialPurchases(), get().fetchRawMaterials()]);
  },

  updateRawMaterialPurchase: async (id, purchase) => {
    const currentUser = useAuthStore.getState().user;
    if (await hasNativeCatalog()) {
      await nativeInventory.updatePurchase(id, currentUser?.id ?? '', purchase);
    } else {
      await api.updateRawMaterialPurchase(id, purchase);
    }
    await Promise.all([get().fetchRawMaterialPurchases(), get().fetchRawMaterials()]);
  },

  deleteRawMaterialPurchase: async (id) => {
    if (await hasNativeCatalog()) {
      await nativeInventory.deletePurchase(id);
    } else {
      await api.deleteRawMaterialPurchase(id);
    }
    await Promise.all([get().fetchRawMaterialPurchases(), get().fetchRawMaterials()]);
  },

  // Raw Material Stock Transactions
  fetchRawMaterialTransactions: async (params) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) return;
    try {
      const res = (await hasNativeCatalog())
        ? await nativeInventory.listTransactions(currentStoreId, params)
        : await api.getRawMaterialTransactions(currentStoreId, params);
      // Paginated requests return { items, total }; legacy calls return an array.
      if (Array.isArray(res)) {
        set({ rawMaterialTransactions: res || [], rawMaterialTransactionsTotal: res?.length || 0 });
      } else {
        set({ rawMaterialTransactions: res?.items || [], rawMaterialTransactionsTotal: res?.total || 0 });
      }
      set({ rawMaterialTxnQuery: params || {} });
    } catch (error) {
      console.error('Failed to fetch raw material transactions:', error);
    }
  },

  createRawMaterialTransaction: async (txn) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    const currentUser = useAuthStore.getState().user;
    if (!currentStoreId || !currentUser) {
      throw new Error('User or store not authenticated');
    }
    if (await hasNativeCatalog()) {
      await nativeInventory.createTransaction(currentStoreId, currentUser.id, txn);
    } else {
      await api.createRawMaterialTransaction({ ...txn, storeId: currentStoreId, createdBy: currentUser.id });
    }
    await Promise.all([get().fetchRawMaterialTransactions(get().rawMaterialTxnQuery), get().fetchRawMaterials()]);
  },

  deleteRawMaterialTransaction: async (id) => {
    if (await hasNativeCatalog()) {
      await nativeInventory.deleteTransaction(id);
    } else {
      await api.deleteRawMaterialTransaction(id);
    }
    await Promise.all([get().fetchRawMaterialTransactions(get().rawMaterialTxnQuery), get().fetchRawMaterials()]);
  },

  /** Background refresh after cloud order/bill/table changes, keeping list filters. */
  refreshOrdersAndBills: async () => {
    await Promise.all([
      get().fetchOrders(lastOrderOptions),
      get().fetchBills(true, lastBillLimit),
      get().fetchTables(),
      get().fetchTableSections(),
    ]);
  },

  /** Background refresh after cloud inventory changes, keeping list filters. */
  refreshInventory: async () => {
    await Promise.all([
      get().fetchRawMaterials(),
      get().fetchRawMaterialPurchases(lastPurchaseParams),
      get().fetchRawMaterialTransactions(get().rawMaterialTxnQuery),
    ]);
  },

  setItemRecipe: async (itemId, lines) => {
    const currentStoreId = useAuthStore.getState().currentStoreId;
    if (!currentStoreId) {
      throw new Error('Store not selected');
    }
    await saveItemRecipe(currentStoreId, itemId, lines);
    // Item cost/profit derives from recipes — bust the items cache so the
    // list and profit columns reflect the new recipe immediately.
    cache.delete(cacheKeys.items(currentStoreId, false));
    cache.delete(cacheKeys.items(currentStoreId, true));
    await get().fetchItems({ includeProfit: true });
  },
}));

// Lets authStore read the loaded stores without importing this module.
registerLoadedStores(() => useDataStore.getState().stores);
