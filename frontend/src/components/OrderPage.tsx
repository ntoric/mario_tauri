import React, { useState, useEffect, useRef, useCallback } from 'react';
import { ArrowLeft, Plus, Minus, Trash2, Receipt, Search, Printer, X, FileText, ChefHat, Save, HelpCircle, Star, ShoppingCart, ChevronUp } from 'lucide-react';
import { useParams, useNavigate } from 'react-router-dom';
import { useDataStore, useAuthStore } from '../stores';
import { usePageHeader } from '../contexts/PageHeaderContext';
import { formatCurrency } from '../utils/currency';
import { ConfirmDialog } from './ConfirmDialog';
import OrderTimer from './OrderTimer';
import ShortcutsHelp, { ShortcutGroup } from './ShortcutsHelp';
import { useKeyboardShortcuts, ShortcutBinding } from '../hooks/useKeyboardShortcut';
import { printerService } from '../services/printer';
import { buildInvoicePrintJob } from '../utils/gstInvoice';
import GstBillSummary from './GstBillSummary';
import type { Bill } from '../types';
import { isTaxEnabled, computeCartTotals } from '../utils/tax';
import { orderItemUnitPrice } from '../utils/order';
import { sortCategories, sortItemsByCategoryOrder, matchesSearchQuery } from '../utils/category';
import notify from '../utils/toast';
import { Empty } from './gr';
import type { OrderItem, Item } from '../types';

const OrderPageContent: React.FC = () => {
  const { tableId } = useParams<{ tableId: string }>();
  const navigate = useNavigate();
  const { setHeaderContent } = usePageHeader();

  const {
    categories, items, stores, tables,
    createOrder, updateOrder, completeOrder, createBill,
    saveEBill, savePrint, cancelOrder,
    fetchCategories, fetchItems, fetchTables, fetchOrders,
    getActiveOrderByTable,
  } = useDataStore();
  const { user, currentStoreId } = useAuthStore();
  const currentStore = stores.find(s => s.id === currentStoreId);
  const taxEnabled = isTaxEnabled(currentStore);

  const table = tables.find(t => t.id === tableId);
  const existingOrder = table ? getActiveOrderByTable(table.id) : undefined;
  const viewOnly = false;

  const [selectedCategory, setSelectedCategory] = useState<string>('all');
  const [searchQuery, setSearchQuery] = useState<string>('');
  const [categorySearch, setCategorySearch] = useState<string>('');
  const [categorySearchOpen, setCategorySearchOpen] = useState<boolean>(false);
  const [orderItems, setOrderItems] = useState<OrderItem[]>([]);
  const [showBillDialog, setShowBillDialog] = useState(false);
  const [paymentMethod, setPaymentMethod] = useState('upi');
  const [isPrinting, setIsPrinting] = useState(false);

  const [isSubmitting, setIsSubmitting] = useState(false);
  const [actionType, setActionType] = useState<string>('');
  const [showBreakdown, setShowBreakdown] = useState(false);
  const [printerConfirm, setPrinterConfirm] = useState<{
    show: boolean;
    title: string;
    message: string;
    onConfirm: () => void;
  }>({ show: false, title: '', message: '', onConfirm: () => {} });
  const [errorDialog, setErrorDialog] = useState<{
    show: boolean;
    message: string;
  }>({ show: false, message: '' });

  // Keyboard navigation state
  const [kbFocusedItemIndex, setKbFocusedItemIndex] = useState<number>(-1);
  const [showShortcutsHelp, setShowShortcutsHelp] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const itemsGridRef = useRef<HTMLDivElement>(null);

  // Prevent outer .page-content from scrolling; keep bottom bar fixed
  useEffect(() => {
    const pageContent = document.querySelector('.page-content');
    if (pageContent) {
      pageContent.classList.add('order-page-active');
    }
    return () => {
      if (pageContent) {
        pageContent.classList.remove('order-page-active');
      }
    };
  }, []);

  // Fetch data on mount
  useEffect(() => {
    fetchCategories();
    fetchItems();
    fetchTables();
    fetchOrders({ status: 'active' });
  }, [fetchCategories, fetchItems, fetchTables, fetchOrders]);

  // Set page header
  useEffect(() => {
    const title = existingOrder ? `Edit Order - Table ${table?.name || table?.number || ''}` : `New Order - Table ${table?.name || table?.number || ''}`;
    setHeaderContent({
      title,
      subtitle: currentStore?.name || '',
      actions: (
        <>
          <button className="gr-btn gr-btn--secondary" onClick={() => setShowShortcutsHelp(true)} title="Keyboard shortcuts (?)">
            <HelpCircle size={16} />
          </button>
          <button className="gr-btn gr-btn--secondary" onClick={() => navigate('/')}>
            <ArrowLeft size={16} />
            Back to Tables
          </button>
        </>
      ),
    });
  }, [table, existingOrder, currentStore, setHeaderContent, navigate]);

  // Initialize order items when existingOrder is loaded
  useEffect(() => {
    if (existingOrder) {
      setOrderItems(existingOrder.items || []);
      setPaymentMethod(existingOrder.paymentMethod || 'upi');
    } else {
      setOrderItems([]);
      setPaymentMethod('upi');
    }
    setShowBillDialog(false);
    setIsPrinting(false);
    setSelectedCategory('all');
    setSearchQuery('');
  }, [existingOrder?.id]);

  // Log button state for debugging
  useEffect(() => {
    console.log('[BUTTON STATE] orderItems:', orderItems.length, 'isSubmitting:', isSubmitting, 'isPrinting:', isPrinting);
  }, [orderItems.length, isSubmitting, isPrinting]);

  // IDs of disabled categories — items belonging to these are hidden from ordering.
  const disabledCategoryIds = new Set(
    categories.filter(c => c.enabled === false).map(c => c.id)
  );

  const filteredItems = sortItemsByCategoryOrder(items.filter(item => {
    if (item.enabled === false) return false;
    if (disabledCategoryIds.has(item.categoryId)) return false;
    const matchesCategory = selectedCategory === 'all' || item.categoryId === selectedCategory;
    const category = categories.find(cat => cat.id === item.categoryId);
    const categoryName = category?.name || '';
    const matchesSearch = matchesSearchQuery(item.name, searchQuery) ||
      matchesSearchQuery(categoryName, searchQuery);
    return matchesCategory && matchesSearch;
  }), categories);

  const addItemToOrder = (item: Item) => {
    if (viewOnly) return;

    const existingItem = orderItems.find(oi => oi.itemId === item.id);
    if (existingItem) {
      setOrderItems(orderItems.map(oi =>
        oi.itemId === item.id
          ? { ...oi, quantity: oi.quantity + 1 }
          : oi
      ));
    } else {
      setOrderItems([...orderItems, { itemId: item.id, item, quantity: 1 }]);
    }
  };

  const updateQuantity = (itemId: string, delta: number) => {
    if (viewOnly) return;

    setOrderItems(orderItems.map(oi => {
      if (oi.itemId === itemId) {
        const newQuantity = oi.quantity + delta;
        return newQuantity > 0 ? { ...oi, quantity: newQuantity } : oi;
      }
      return oi;
    }).filter(oi => oi.quantity > 0));
  };

  const removeItem = (itemId: string) => {
    if (viewOnly) return;
    setOrderItems(orderItems.filter(oi => oi.itemId !== itemId));
  };

  const cartTotals = () => computeCartTotals(currentStore, orderItems.map(oi => ({
    unitPrice: orderItemUnitPrice(oi), quantity: oi.quantity,
    taxPercent: oi.item.taxPercent, taxCategory: (oi.item as any).taxCategory,
  })), 0);
  const calculateTotal = () => cartTotals().gross;

  const calculateTax = () => cartTotals().totalTax;

  const buildPrintItems = () => {
    return orderItems.map(oi => {
      const itemTotal = orderItemUnitPrice(oi) * oi.quantity;
      const taxPercent = taxEnabled ? (oi.item.taxPercent || 0) : 0;
      return {
        name: oi.item.name,
        hsn: oi.item.description || '',
        qty: oi.quantity,
        unit: 'PCS',
        rate: orderItemUnitPrice(oi),
        tax_percent: taxPercent,
        amount: itemTotal,
      };
    });
  };

  const printKOT = async (orderId: string) => {
    if (!currentStore?.printerName) return;
    try {
      await printerService.printKOT({
        type: 'kot',
        printer: {
          type: 'usb',
          name: currentStore.printerName || 'Thermal Printer',
          vendor_id: currentStore.printerVendorId || '0x0fe6',
          product_id: currentStore.printerProductId || '0x811e',
          paper_width: (currentStore.invoiceSize as '2inch' | '3inch') || '3inch',
        },
        kot: {
          order_id: parseInt(orderId.slice(-6), 36) || 0,
          table_number: table?.name || String(table?.number ?? ''),
          waiter_name: '',
          date: new Date().toLocaleString('en-IN'),
          items: orderItems.map(oi => ({
            name: oi.item.name,
            qty: oi.quantity,
            unit: 'PCS',
            rate: orderItemUnitPrice(oi),
            tax_percent: taxEnabled ? (oi.item.taxPercent || 0) : 0,
            amount: orderItemUnitPrice(oi) * oi.quantity,
          })),
          notes: '',
          order_type: 'DINE_IN',
          customer_name: 'Guest',
          customer_mobile: '',
        },
      });
    } catch (error) {
      console.error('Failed to print KOT:', error);
      throw error;
    }
  };

  const printIssuedBill = async (bill: Bill | undefined) => {
    if (!currentStore) throw new Error('Store not selected');
    const job = buildInvoicePrintJob(bill, currentStore, orderItems);
    if (!job) throw new Error('Bill was not returned by the server');
    await printerService.printInvoice(job);
  };

  const handleSave = async () => {
    if (orderItems.length === 0) return;

    const totalAmount = calculateTotal();
    const taxAmount = calculateTax();

    setActionType('save');
    setIsSubmitting(true);
    try {
      if (existingOrder) {
        await updateOrder(existingOrder.id, {
          items: orderItems,
          totalAmount,
          taxAmount,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
      } else {
        await createOrder({
          tableId: table.id,
          tableNumber: table.number,
          items: orderItems,
          totalAmount,
          taxAmount,
          discountAmount: 0,
          paymentMethod,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
      }

      notify.success(existingOrder ? 'Order updated' : `Order placed for ${table.name || `Table ${table.number}`}`);
      navigate('/');
      setOrderItems([]);
    } catch (error: any) {
      console.error('Failed to save order:', error);
      if (error?.message === 'User or store not authenticated' || error?.message === 'Store not selected') {
        setErrorDialog({ show: true, message: 'Session expired. Please log in again.' });
      } else {
        setErrorDialog({ show: true, message: (error as Error).message || 'Failed to save order. Please check your connection and try again.' });
      }
    } finally {
      setIsSubmitting(false);
      setActionType('');
    }
  };

  const handleKOT = async (withPrint = false) => {
    console.log('[KOT] handleKOT called', { withPrint, orderItemsLength: orderItems.length, orderItems });
    if (orderItems.length === 0) {
      console.log('[KOT] Early return: orderItems is empty');
      return;
    }

    const totalAmount = calculateTotal();
    const taxAmount = calculateTax();

    console.log('[KOT] Starting KOT save', { withPrint, orderItemsLength: orderItems.length, totalAmount, taxAmount, tableId: table.id, existingOrderId: existingOrder?.id });

    // Pre-check: KOT print requested but no printer configured
    if (withPrint && !currentStore?.printerName) {
      setPrinterConfirm({
        show: true,
        title: 'Printer Not Available',
        message: 'No printer is configured in settings. Save order without printing KOT?',
        onConfirm: () => {
          setPrinterConfirm(p => ({ ...p, show: false }));
          handleKOT(false);
        },
      });
      return;
    }

    setActionType(withPrint ? 'kot-print' : 'kot');
    setIsSubmitting(true);
    try {
      let orderId = existingOrder?.id;
      if (existingOrder) {
        console.log('[KOT] Updating existing order', existingOrder.id);
        await updateOrder(existingOrder.id, {
          items: orderItems,
          totalAmount,
          taxAmount,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
        console.log('[KOT] Order updated successfully');
      } else {
        console.log('[KOT] Creating new order', { tableId: table.id, tableNumber: table.number, items: orderItems, totalAmount, taxAmount, paymentMethod });
        const newOrder = await createOrder({
          tableId: table.id,
          tableNumber: table.number,
          items: orderItems,
          totalAmount,
          taxAmount,
          discountAmount: 0,
          paymentMethod,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
        console.log('[KOT] New order created', newOrder);
        orderId = newOrder.id;
      }

      if (withPrint && orderId) {
        try {
          await printKOT(orderId);
        } catch (error) {
          console.error('Failed to print KOT:', error);
          // Don't block the order save if KOT printing fails
          notify.warning('Order saved but KOT printing failed');
        }
      }

      notify.success(existingOrder ? 'Order updated' : 'Order placed');
      console.log('[KOT] Navigating back to tables');
      navigate('/');
      setOrderItems([]);
    } catch (error: any) {
      console.error('[KOT] Failed to save order:', error);
      console.error('[KOT] Error details:', { message: error?.message, stack: error?.stack, response: error?.response });
      if (error?.message === 'User or store not authenticated' || error?.message === 'Store not selected') {
        console.error('[KOT] Auth error detected, showing error dialog instead of redirect');
        setErrorDialog({ show: true, message: 'Session expired. Please log in again.' });
        // Comment out redirect to see the error
        // window.location.hash = '/login';
        // window.location.reload();
      } else {
        setErrorDialog({ show: true, message: (error as Error).message || 'Failed to save order. Please check your connection and try again.' });
      }
    } finally {
      setIsSubmitting(false);
      setActionType('');
    }
  };

  const handleSaveEBill = async () => {
    if (orderItems.length === 0) return;

    const totalAmount = calculateTotal();
    const taxAmount = calculateTax();

    setActionType('e-bill');
    setIsSubmitting(true);
    try {
      if (existingOrder) {
        // For existing orders: update, then finalize as e-bill (bill + complete)
        await updateOrder(existingOrder.id, {
          items: orderItems,
          totalAmount,
          taxAmount,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
        await savePrint(existingOrder.id, {
          orderId: existingOrder.id,
          tableNumber: table.number,
          tableName: table.name,
          subtotal: totalAmount,
          taxTotal: taxAmount,
          discount: 0,
          total: totalAmount + taxAmount,
          paymentMethod,
          customerName: 'Walk-in Customer',
        } as any, { skipRefresh: true }); // Skip refresh since we navigate away
      } else {
        await saveEBill({
          tableId: table.id,
          tableNumber: table.number,
          tableName: table.name,
          items: orderItems,
          totalAmount,
          taxAmount,
          discountAmount: 0,
          paymentMethod,
        } as any, { skipRefresh: true }); // Skip refresh since we navigate away
      }
      notify.success('E-bill saved');
      navigate('/');
      setOrderItems([]);
    } catch (error: any) {
      console.error('Failed to save e-bill:', error);
      if (error?.message === 'User or store not authenticated' || error?.message === 'Store not selected') {
        setErrorDialog({ show: true, message: 'Session expired. Please log in again.' });
        window.location.hash = '/login';
        window.location.reload();
      } else {
        setErrorDialog({ show: true, message: (error as Error).message || 'Failed to save e-bill. Please check your connection and try again.' });
      }
    } finally {
      setIsSubmitting(false);
      setActionType('');
    }
  };

  const handleSavePrint = async () => {
    if (orderItems.length === 0) return;

    const totalAmount = calculateTotal();
    const taxAmount = calculateTax();
    const total = totalAmount + taxAmount;

    // Pre-check: no printer configured
    if (!currentStore?.printerName) {
      setPrinterConfirm({
        show: true,
        title: 'Printer Not Available',
        message: 'No printer is configured. Save order only?',
        onConfirm: async () => {
          setPrinterConfirm(p => ({ ...p, show: false }));
          await handleSave();
        },
      });
      return;
    }

    setActionType('save-print');
    setIsPrinting(true);
    try {
      let orderId = existingOrder?.id;
      if (existingOrder) {
        await updateOrder(existingOrder.id, {
          items: orderItems,
          totalAmount,
          taxAmount,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
        orderId = existingOrder.id;
      } else {
        const newOrder = await createOrder({
          tableId: table.id,
          tableNumber: table.number,
          items: orderItems,
          totalAmount,
          taxAmount,
          discountAmount: 0,
          paymentMethod,
        }, { skipRefresh: true }); // Skip refresh since we navigate away
        orderId = newOrder.id;
      }

      if (!orderId) throw new Error('Failed to create or update order');

      // Issue the GST bill, then print it
      const bill = await savePrint(orderId, {
        orderId,
        tableNumber: table.number,
        tableName: table.name,
        subtotal: totalAmount,
        taxTotal: taxAmount,
        discount: 0,
        total,
        paymentMethod,
        customerName: 'Walk-in Customer',
      } as any, { skipRefresh: true });
      try {
        await printIssuedBill(bill!);
      } catch (printError) {
        console.error('Failed to print invoice:', printError);
        // Printer not working - ask to save order only (order stays on table, not completed)
        setPrinterConfirm({
          show: true,
          title: 'Printer Not Working',
          message: 'Failed to print the bill. Save order only?',
          onConfirm: async () => {
            setPrinterConfirm(p => ({ ...p, show: false }));
            notify.info(`Bill ${bill?.invoiceNo} saved — reprint from History`);
            navigate('/');
            setOrderItems([]);
          },
        });
        return;
      }

      notify.success('Order billed and printed');
      navigate('/');
      setOrderItems([]);
    } catch (error: any) {
      console.error('Failed to save and print:', error);
      setErrorDialog({ show: true, message: (error as Error).message || 'Failed to save and print. Please try again.' });
    } finally {
      setIsPrinting(false);
      setActionType('');
    }
  };

  const handleCancel = () => {
    if (existingOrder) {
      setPrinterConfirm({
        show: true,
        title: 'Cancel Order',
        message: `Are you sure you want to cancel the order for Table ${table.name || table.number}?`,
        onConfirm: async () => {
          setPrinterConfirm(p => ({ ...p, show: false }));
          try {
            await cancelOrder(existingOrder.id, undefined, { skipRefresh: true });
            notify.success('Order cancelled');
            navigate('/');
            setOrderItems([]);
          } catch (error: any) {
            console.error('Failed to cancel order:', error);
            setErrorDialog({ show: true, message: (error as Error).message || 'Failed to cancel order.' });
          }
        },
      });
    } else if (orderItems.length > 0) {
      setPrinterConfirm({
        show: true,
        title: 'Discard Order',
        message: 'You have unsaved items in the cart. Discard this order and go back to tables?',
        onConfirm: () => {
          setPrinterConfirm(p => ({ ...p, show: false }));
          navigate('/');
          setOrderItems([]);
        },
      });
    } else {
      navigate('/');
      setOrderItems([]);
    }
  };

  const total = calculateTotal() + calculateTax();

  // Keep keyboard focus index in range when the filtered items list changes.
  useEffect(() => {
    setKbFocusedItemIndex(idx => {
      if (filteredItems.length === 0) return -1;
      if (idx < 0 || idx >= filteredItems.length) return -1;
      return idx;
    });
  }, [filteredItems.length]);

  // Scroll focused item card into view.
  useEffect(() => {
    if (kbFocusedItemIndex < 0) return;
    const el = itemsGridRef.current?.querySelector('.item-card.kb-focused') as HTMLElement | null;
    el?.scrollIntoView({ block: 'nearest' });
  }, [kbFocusedItemIndex]);

  const anyModalOpen = !!(showBillDialog || printerConfirm.show || errorDialog.show || showShortcutsHelp);

  const adjustLastItemQty = useCallback((delta: number) => {
    setOrderItems(items => {
      if (items.length === 0) return items;
      const lastIdx = items.length - 1;
      const last = items[lastIdx];
      const newQty = last.quantity + delta;
      if (newQty <= 0) {
        return items.filter((_, i) => i !== lastIdx);
      }
      return items.map((oi, i) => i === lastIdx ? { ...oi, quantity: newQty } : oi);
    });
  }, []);

  const orderShortcuts: ShortcutBinding[] = [
    { key: '?', modifiers: { shift: true }, handler: () => setShowShortcutsHelp(true), preventDefault: true },
    { key: 'Escape', handler: () => {
      if (showShortcutsHelp) { setShowShortcutsHelp(false); return; }
      if (printerConfirm.show) { setPrinterConfirm(p => ({ ...p, show: false })); return; }
      if (errorDialog.show) { setErrorDialog({ show: false, message: '' }); return; }
      if (showBreakdown) { setShowBreakdown(false); return; }
      // If search input is focused, blur it first.
      if (document.activeElement === searchInputRef.current) {
        searchInputRef.current?.blur();
        return;
      }
      handleCancel();
    }, allowInInput: true },
    { key: 's', modifiers: { ctrl: true }, handler: () => { if (!isSubmitting && orderItems.length > 0) handleSave(); }, preventDefault: true },
    { key: 'p', modifiers: { ctrl: true }, handler: () => { if (!isPrinting && !isSubmitting && orderItems.length > 0) handleSavePrint(); }, preventDefault: true },
    { key: 'Enter', modifiers: { ctrl: true }, handler: () => { if (!isPrinting && !isSubmitting && orderItems.length > 0) handleSavePrint(); }, preventDefault: true },
    { key: 'k', modifiers: { ctrl: true }, handler: () => { if (!isSubmitting && orderItems.length > 0) handleKOT(false); }, preventDefault: true },
    { key: 'k', modifiers: { ctrl: true, shift: true }, handler: () => { if (!isSubmitting && orderItems.length > 0) handleKOT(true); }, preventDefault: true },
    { key: 'e', modifiers: { ctrl: true }, handler: () => { if (!isSubmitting && orderItems.length > 0) handleSaveEBill(); }, preventDefault: true },
    { key: '1', handler: () => { if (!anyModalOpen) setPaymentMethod('cash'); }, preventDefault: true },
    { key: '2', handler: () => { if (!anyModalOpen) setPaymentMethod('card'); }, preventDefault: true },
    { key: '3', handler: () => { if (!anyModalOpen) setPaymentMethod('upi'); }, preventDefault: true },
    { key: '/', handler: () => { if (!anyModalOpen) searchInputRef.current?.focus(); }, preventDefault: true },
    { key: '+', modifiers: { shift: true }, handler: () => adjustLastItemQty(1), preventDefault: true },
    { key: '-', handler: () => adjustLastItemQty(-1), preventDefault: true },
    { key: 'ArrowDown', handler: () => {
      if (anyModalOpen) return;
      setKbFocusedItemIndex(idx => {
        if (filteredItems.length === 0) return -1;
        return idx < 0 ? 0 : Math.min(idx + 1, filteredItems.length - 1);
      });
    } },
    { key: 'ArrowUp', handler: () => {
      if (anyModalOpen) return;
      setKbFocusedItemIndex(idx => {
        if (filteredItems.length === 0) return -1;
        return idx <= 0 ? 0 : idx - 1;
      });
    } },
    { key: 'Enter', handler: () => {
      if (anyModalOpen) return;
      const focused = kbFocusedItemIndex >= 0 ? filteredItems[kbFocusedItemIndex] : undefined;
      if (focused) addItemToOrder(focused);
    } },
  ];
  useKeyboardShortcuts(orderShortcuts);

  const orderShortcutGroups: ShortcutGroup[] = [
    {
      title: 'Save & Print',
      entries: [
        { binding: { key: 's', modifiers: { ctrl: true } }, description: 'Save order to table' },
        { binding: { key: 'p', modifiers: { ctrl: true } }, description: 'Save, print bill & release table' },
        { binding: { key: 'Enter', modifiers: { ctrl: true } }, description: 'Save & print (same as Ctrl+P)' },
        { binding: { key: 'k', modifiers: { ctrl: true } }, description: 'KOT (save & keep on table)' },
        { binding: { key: 'k', modifiers: { ctrl: true, shift: true } }, description: 'KOT & print' },
        { binding: { key: 'e', modifiers: { ctrl: true } }, description: 'Save as E-Bill' },
      ],
    },
    {
      title: 'Payment Method',
      entries: [
        { binding: { key: '1' }, description: 'Cash' },
        { binding: { key: '2' }, description: 'Card' },
        { binding: { key: '3' }, description: 'UPI' },
      ],
    },
    {
      title: 'Items & Cart',
      entries: [
        { binding: { key: '/' }, description: 'Focus search box' },
        { binding: { key: 'ArrowDown' }, description: 'Move focus to next item' },
        { binding: { key: 'ArrowUp' }, description: 'Move focus to previous item' },
        { binding: { key: 'Enter' }, description: 'Add focused item to cart' },
        { binding: { key: '+', modifiers: { shift: true } }, description: 'Add one of last cart item' },
        { binding: { key: '-' }, description: 'Remove one of last cart item' },
      ],
    },
    {
      title: 'Navigation',
      entries: [
        { binding: { key: '?', modifiers: { shift: true } }, description: 'Show this help' },
        { binding: { key: 'Escape' }, description: 'Close dialog / back to tables' },
      ],
    },
  ];

  return (
    <div className="order-page">
      <div className="order-page-layout">
        {/* Left Sidebar - Categories (Petpooja style) */}
        <div className="order-page-left">
          <div className="order-categories-head">
            <h3>Categories</h3>
            <button
              className="cat-search-toggle"
              onClick={() => {
                if (categorySearchOpen) setCategorySearch('');
                setCategorySearchOpen(!categorySearchOpen);
              }}
              aria-label={categorySearchOpen ? 'Close category search' : 'Search categories'}
              title="Search categories"
            >
              {categorySearchOpen ? <X size={14} /> : <Search size={14} />}
            </button>
          </div>
          {categorySearchOpen && (
            <div className="order-search-box category-search-box">
              <Search size={14} className="search-icon" />
              <input
                type="text"
                placeholder="Search categories..."
                value={categorySearch}
                onChange={(e) => setCategorySearch(e.target.value)}
                className="order-search-input"
                autoFocus
              />
              {categorySearch && (
                <button
                  className="clear-search-btn"
                  onClick={() => setCategorySearch('')}
                >
                  <X size={12} />
                </button>
              )}
            </div>
          )}
          <div className="order-categories-vertical">
            <button
              className={`category-btn-vertical ${selectedCategory === 'all' ? 'active' : ''}`}
              onClick={() => setSelectedCategory('all')}
            >
              All Items
            </button>
            {sortCategories(categories.filter(c =>
              c.enabled !== false &&
              matchesSearchQuery(c.name, categorySearch)
            )).map(cat => (
              <button
                key={cat.id}
                className={`category-btn-vertical ${selectedCategory === cat.id ? 'active' : ''}`}
                data-ctx-category={cat.id}
                onClick={() => setSelectedCategory(cat.id)}
              >
                <span>{cat.name}</span>
                {cat.isFavourite && (
                  <Star size={12} fill="currentColor" style={{ color: 'var(--primary)', marginLeft: 'auto', flexShrink: 0 }} />
                )}
              </button>
            ))}
          </div>
        </div>

        {/* Main Area - Items Grid */}
        <div className="order-page-main">
          <div className="order-search-box">
            <Search size={16} className="search-icon" />
            <input
              type="text"
              placeholder="Search items... (press / to focus)"
              value={searchQuery}
              onChange={(e) => setSearchQuery(e.target.value)}
              className="order-search-input"
              ref={searchInputRef}
            />
            {searchQuery && (
              <button
                className="clear-search-btn"
                onClick={() => setSearchQuery('')}
              >
                <Trash2 size={14} />
              </button>
            )}
          </div>

          <div className="items-grid-scrollable" ref={itemsGridRef}>
            {filteredItems.map((item, idx) => (
              <div
                key={item.id}
                className={`item-card ${idx === kbFocusedItemIndex ? 'kb-focused' : ''}`}
                data-ctx-item={item.id}
                data-tooltip={item.name}
                onClick={() => addItemToOrder(item)}
              >
                {item.isFavourite && (
                  <Star size={12} fill="currentColor" style={{ color: 'var(--primary)', position: 'absolute', top: '4px', right: '4px' }} />
                )}
                <div className="item-category">{categories.find(c => c.id === item.categoryId)?.name || ''}</div>
                <div className="item-name">{item.name}</div>
                <div className="item-price">{formatCurrency(item.price)}</div>
              </div>
            ))}
          </div>
        </div>

        {/* Right Sidebar - Cart / Bill (Petpooja style) */}
        <div className="order-page-right">
          <div className="order-page-left-header">
            <h3>Cart ({orderItems.length})</h3>
            {existingOrder && (
              <OrderTimer createdAt={existingOrder.createdAt} className="detail-timer" />
            )}
          </div>

          {orderItems.length === 0 ? (
            <Empty compact icon={<ShoppingCart />} text="Click items to add" />
          ) : (
            <div className="order-items-scrollable">
              {orderItems.map(oi => (
                <div key={oi.itemId} className="order-item-compact">
                  <div className="order-item-info">
                    <div className="order-item-name">{oi.item.name}</div>
                    <div className="order-item-category">{categories.find(c => c.id === oi.item.categoryId)?.name || ''}</div>
                    <div className="order-item-price">{formatCurrency(orderItemUnitPrice(oi))} x {oi.quantity}</div>
                  </div>
                  <div className="order-item-actions">
                    {!viewOnly && (
                      <>
                        <button
                          className="pos-qtybtn"
                          onClick={() => updateQuantity(oi.itemId, -1)}
                        >
                          <Minus size={10} />
                        </button>
                        <span className="order-item-quantity">{oi.quantity}</span>
                        <button
                          className="pos-qtybtn"
                          onClick={() => updateQuantity(oi.itemId, 1)}
                        >
                          <Plus size={10} />
                        </button>
                        <button
                          className="remove-item-btn"
                          onClick={() => removeItem(oi.itemId)}
                        >
                          <Trash2 size={12} />
                        </button>
                      </>
                    )}
                    {viewOnly && (
                      <span className="order-item-quantity">x{oi.quantity}</span>
                    )}
                  </div>
                </div>
              ))}
            </div>
          )}

          {/* Cart totals summary */}
          {orderItems.length > 0 && (
            <div className="order-cart-summary">
              <div className="cart-summary-row">
                <span>Subtotal</span>
                <span>{formatCurrency(calculateTotal())}</span>
              </div>
              {taxEnabled && (
                <div className="cart-summary-row">
                  <span>Tax</span>
                  <span>{formatCurrency(calculateTax())}</span>
                </div>
              )}
                <GstBillSummary storeId={currentStoreId!} orderId={existingOrder?.id} items={existingOrder ? undefined : orderItems.map(oi => ({ itemId: oi.itemId, quantity: oi.quantity, unitPrice: orderItemUnitPrice(oi) }))} />
                <div className="cart-summary-row total">
                <span>Total</span>
                <span className="cart-amount">{formatCurrency(total)}</span>
              </div>
            </div>
          )}
        </div>
      </div>

      {/* Bottom Action Bar */}
      <div className="order-page-bottom-bar">
        <div className="order-page-bottom-bar-info">
          <div className="bottom-bar-total-wrap">
            <button
              className={`bottom-bar-total-btn ${showBreakdown ? 'open' : ''}`}
              onClick={() => setShowBreakdown(!showBreakdown)}
            >
              Total: {formatCurrency(total)}
              <ChevronUp size={14} className="breakdown-chevron" />
            </button>
            {showBreakdown && orderItems.length > 0 && (
              <>
                <div className="bottom-bar-breakdown-overlay" onClick={() => setShowBreakdown(false)} />
                <div className="bottom-bar-breakdown">
                  <div className="breakdown-row">
                    <span>Subtotal</span>
                    <span>{formatCurrency(calculateTotal())}</span>
                  </div>
                  {taxEnabled && (
                    <div className="breakdown-row">
                      <span>Tax</span>
                      <span>{formatCurrency(calculateTax())}</span>
                    </div>
                  )}
                  <div className="breakdown-row final">
                    <span>Total</span>
                    <span>{formatCurrency(total)}</span>
                  </div>
                </div>
              </>
            )}
          </div>
          <div className="bottom-bar-payment">
            <span className="payment-label-inline">Pay:</span>
            <div className="payment-method-pills">
              <button
                className={`payment-pill ${paymentMethod === 'cash' ? 'active' : ''}`}
                onClick={() => setPaymentMethod('cash')}
              >
                Cash
              </button>
              <button
                className={`payment-pill ${paymentMethod === 'card' ? 'active' : ''}`}
                onClick={() => setPaymentMethod('card')}
              >
                Card
              </button>
              <button
                className={`payment-pill ${paymentMethod === 'upi' ? 'active' : ''}`}
                onClick={() => setPaymentMethod('upi')}
              >
                UPI
              </button>
            </div>
          </div>
        </div>
        <div className="order-page-bottom-bar-actions">
          {!viewOnly && (
            <>
              <button
                className="gr-btn gr-btn--secondary"
                onClick={handleSave}
                disabled={orderItems.length === 0 || isSubmitting}
                title="Save order to table and go back (Ctrl+S)"
              >
                <Save size={14} />
                {actionType === 'save' ? 'Saving...' : 'Save'}
              </button>
              <button
                className="gr-btn gr-btn--soft"
                onClick={handleSaveEBill}
                disabled={orderItems.length === 0 || isSubmitting}
                title="Save as E-Bill (no table hold) (Ctrl+E)"
              >
                <FileText size={14} />
                {actionType === 'e-bill' ? 'Saving...' : 'Save & E-Bill'}
              </button>
              <button
                className="gr-btn gr-btn--primary"
                onClick={handleSavePrint}
                disabled={orderItems.length === 0 || isSubmitting || isPrinting}
                title="Save, Print Bill & Release Table (Ctrl+P)"
              >
                <Printer size={14} />
                {actionType === 'save-print' ? 'Processing...' : 'Save & Print'}
              </button>
              <button
                type="button"
                className="gr-btn gr-btn--success"
                onClick={(e) => {
                  e.preventDefault();
                  console.log('[KOT BUTTON] KOT button clicked');
                  handleKOT(false);
                }}
                disabled={orderItems.length === 0 || isSubmitting}
                title="Save Order & Keep on Table (Ctrl+K)"
              >
                <Save size={14} />
                {actionType === 'kot' ? 'Saving...' : 'KOT'}
              </button>
              <button
                type="button"
                className="gr-btn gr-btn--success"
                onClick={(e) => {
                  e.preventDefault();
                  console.log('[KOT BUTTON] KOT & Print button clicked');
                  handleKOT(true);
                }}
                disabled={orderItems.length === 0 || isSubmitting}
                title="Save Order, Print KOT & Keep on Table (Ctrl+Shift+K)"
              >
                <ChefHat size={14} />
                {actionType === 'kot-print' ? 'Saving...' : 'KOT & Print'}
              </button>
            </>
          )}
          <button className="gr-btn gr-btn--danger" onClick={handleCancel} title="Cancel / back (Esc)">
            <X size={14} />
            Cancel
          </button>
        </div>
      </div>

      <ConfirmDialog
        isOpen={printerConfirm.show}
        title={printerConfirm.title}
        message={printerConfirm.message}
        confirmLabel="Proceed"
        cancelLabel="Cancel"
        variant="warning"
        onConfirm={printerConfirm.onConfirm}
        onCancel={() => setPrinterConfirm(p => ({ ...p, show: false }))}
      />
      <ConfirmDialog
        isOpen={errorDialog.show}
        title="Error"
        message={errorDialog.message}
        confirmLabel="OK"
        cancelLabel=""
        variant="danger"
        onConfirm={() => setErrorDialog({ show: false, message: '' })}
        onCancel={() => setErrorDialog({ show: false, message: '' })}
      />

      <ShortcutsHelp
        isOpen={showShortcutsHelp}
        onClose={() => setShowShortcutsHelp(false)}
        groups={orderShortcutGroups}
      />
    </div>
  );
};

// The table is resolved here, before OrderPageContent mounts: returning early
// inside it skipped hooks, which crashed the page when tables loaded late
// (e.g. reloading the app on an order).
const OrderPage: React.FC = () => {
  const { tableId } = useParams<{ tableId: string }>();
  const navigate = useNavigate();
  const tableExists = useDataStore(s => s.tables.some(t => t.id === tableId));
  const fetchTables = useDataStore(s => s.fetchTables);

  useEffect(() => {
    if (!tableExists) fetchTables();
  }, [tableExists, fetchTables]);

  if (!tableExists) {
    return (
      <Empty
        icon={<Search />}
        title="Table not found"
        action={
          <button className="gr-btn gr-btn--secondary" onClick={() => navigate('/')}>
            Back to Tables
          </button>
        }
      />
    );
  }

  return <OrderPageContent />;
};

export default OrderPage;
