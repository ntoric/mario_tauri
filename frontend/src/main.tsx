import React from 'react';
import ReactDOM from 'react-dom/client';
import { HashRouter } from 'react-router-dom';
import { GlassToaster } from './components/ui/GlassToaster';
import App from './App';
import toast from 'react-hot-toast';
import { api, API_URL } from './services/api';
import { hasNativeAuth, nativeRestore, disableNativeAuth, onAuthRevoked, onAuthSession, onAuthUser } from './services/nativeAuth';
import { useAuthStore, useDataStore } from './stores';
import { startSyncBridge, onCatalogChanged, onLanBillPrint } from './services/nativeSync';
import { printerService } from './services/printer';
import { buildInvoicePrintJob } from './utils/gstInvoice';
import './index.css';

async function bootstrap() {
  // Restore persisted auth before first render so the store plugin's async
  // read can't flash the login screen on a valid session.
  await Promise.all([api.hydrateToken(), useAuthStore.persist.rehydrate()]);

  // Desktop: only a device holding a valid cloud-issued key is signed in.
  const signOutNotice = await restoreNativeSession();

  // Desktop: hand session/store to the native sync engine and refresh the
  // menu whenever it applies changes pulled from the cloud.
  void startSyncBridge(useAuthStore);
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;
  const pendingEntities = new Set<string>();
  void onCatalogChanged((storeId, entities) => {
    if (storeId !== useAuthStore.getState().currentStoreId) return;
    entities.forEach((e) => pendingEntities.add(e));
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => {
      const data = useDataStore.getState();
      const changed = new Set(pendingEntities);
      pendingEntities.clear();
      if (changed.has('category') || changed.has('item')) {
        void data.fetchCategories();
        void data.fetchItems({ includeProfit: true });
      }
      if (['order', 'bill', 'table', 'table_section'].some((e) => changed.has(e))) {
        void data.refreshOrdersAndBills();
      }
      const inventory = ['raw_material', 'raw_material_purchase', 'raw_material_transaction', 'item_recipe'];
      if (inventory.some((e) => changed.has(e))) {
        void data.refreshInventory();
        // Item cost/profit derives from recipes and material average cost.
        if (!changed.has('item')) void data.fetchItems({ includeProfit: true });
      }
      if (changed.has('store')) {
        // Business details/settings changed elsewhere (web or another device).
        void data.fetchStores(); // local rows are read fresh
      }
      if (changed.has('expense_category') || changed.has('expense')) {
        void data.fetchExpenseCategories();
        void data.refreshExpenses(); // keeps the screen's date filter
      }
    }, 300);
  });

  // A phone on the local network sent a bill to print (remote billing).
  void onLanBillPrint(async (bill, deviceName) => {
    const storeId = useAuthStore.getState().currentStoreId;
    const store = useDataStore.getState().stores.find((s) => s.id === storeId);
    const from = deviceName || 'a phone';
    if (!store) return;
    try {
      await printerService.printInvoice(buildInvoicePrintJob(bill, store));
      toast.success(`Printed bill ${bill?.invoiceNo ?? ''} from ${from}`);
    } catch (err: any) {
      toast.error(`Couldn't print bill ${bill?.invoiceNo ?? ''} from ${from}: ${err?.message || err}`, { duration: 8000 });
    }
  });

  if (signOutNotice) {
    setTimeout(() => toast.error(signOutNotice, { duration: 6000 }), 300);
  }

  ReactDOM.createRoot(document.getElementById('root')!).render(
    <React.StrictMode>
      <HashRouter>
        <App />
        <GlassToaster />
      </HashRouter>
    </React.StrictMode>
  );
}

/** Restores the desktop sign-in from the native device key and wires the
 *  native auth events. Returns a message to show if the user was signed out. */
async function restoreNativeSession(): Promise<string | null> {
  if (!(await hasNativeAuth())) return null;
  const auth = useAuthStore.getState();
  let result;
  try {
    result = await nativeRestore(API_URL);
  } catch (e) {
    console.warn('[auth] Native sign-in unavailable, using web login:', e);
    disableNativeAuth();
    return null;
  }

  let notice: string | null = null;
  if (!result.authenticated) {
    // No key, logged out, or the cloud rejected the key: must sign in again
    // (this also applies once to users upgrading from the web-only login).
    if (auth.isAuthenticated || api.getToken()) auth.clearAuth();
    notice = result.reason ?? null;
  } else {
    if (result.token) api.setToken(result.token); // online: fresh session
    useAuthStore.setState({
      user: result.user ?? auth.user,
      token: result.token ?? auth.token,
      isAuthenticated: true,
    });
    useAuthStore.getState().ensureStoreSelected();
  }

  // Keep the store's token in step with renewed sessions.
  api.onTokenChange((token) => {
    if (useAuthStore.getState().token !== token) useAuthStore.setState({ token });
  });
  // Cloud rejected the key (background check or a failed renewal): sign out.
  void onAuthRevoked((reason) => {
    if (!useAuthStore.getState().isAuthenticated) return;
    useAuthStore.getState().clearAuth();
    toast.error(reason || 'You have been signed out. Please sign in again.', { duration: 6000 });
    window.location.hash = '/login';
  });
  // Session renewed in the background (e.g. sync hit an expired session).
  void onAuthSession((s) => {
    if (!useAuthStore.getState().isAuthenticated) return;
    if (s.token) api.setToken(s.token);
    if (s.user) useAuthStore.getState().setUser(s.user);
  });
  // Periodic check returns fresh roles/stores.
  void onAuthUser((user) => {
    if (!useAuthStore.getState().isAuthenticated || !user) return;
    useAuthStore.getState().setUser(user);
    useAuthStore.getState().ensureStoreSelected();
  });
  return notice;
}

void bootstrap();
