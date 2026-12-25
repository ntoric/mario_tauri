import { useEffect, useRef } from 'react';

/**
 * For a single-row strip that scrolls sideways (tabs, bottom menu):
 * - the mouse wheel scrolls it, since POS terminals often have a plain mouse;
 * - the active entry is scrolled into view whenever `activeKey` changes;
 * - data-more-start / data-more-end mark hidden entries, for the edge fade.
 * Does nothing while everything fits.
 */
export function useHorizontalScroll<T extends HTMLElement>(activeKey: string, activeSelector: string) {
  const ref = useRef<T>(null);

  useEffect(() => {
    const el = ref.current;
    if (!el) return;

    const update = () => {
      const max = el.scrollWidth - el.clientWidth;
      el.toggleAttribute('data-more-start', max > 1 && el.scrollLeft > 1);
      el.toggleAttribute('data-more-end', max > 1 && el.scrollLeft < max - 1);
    };
    const onWheel = (e: WheelEvent) => {
      const max = el.scrollWidth - el.clientWidth;
      if (max <= 1 || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
      const atEdge = e.deltaY < 0 ? el.scrollLeft <= 0 : el.scrollLeft >= max - 1;
      if (atEdge) return; // let the page scroll
      e.preventDefault();
      el.scrollLeft += e.deltaY;
    };

    const observer = new ResizeObserver(update);
    observer.observe(el);
    Array.from(el.children).forEach((child) => observer.observe(child));
    el.addEventListener('scroll', update, { passive: true });
    el.addEventListener('wheel', onWheel, { passive: false });
    update();
    return () => {
      observer.disconnect();
      el.removeEventListener('scroll', update);
      el.removeEventListener('wheel', onWheel);
    };
  }, []);

  useEffect(() => {
    const el = ref.current;
    const active = el?.querySelector<HTMLElement>(activeSelector);
    if (!el || !active) return;
    const box = el.getBoundingClientRect();
    const item = active.getBoundingClientRect();
    // Only the strip moves, never the page. The desktop sidebar is the same
    // list laid out vertically, hence both axes.
    el.scrollLeft += item.left + item.width / 2 - (box.left + box.width / 2);
    el.scrollTop += item.top + item.height / 2 - (box.top + box.height / 2);
  }, [activeKey, activeSelector]);

  return ref;
}
