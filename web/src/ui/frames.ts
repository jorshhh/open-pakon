// What the frame pages (Adjust, Export) share: picking frames and fitting
// the page to the window.
import { ref, type Ref } from 'vue';

// Click one, Shift a run from the current one, ⌘/Ctrl one more. Positions
// 0..count-1; `cur` is the current frame (the run's anchor), set by a pick.
export function useSelection(count: () => number, cur: Ref<number>) {
  const sel = ref<number[]>([cur.value]);
  function pick(i: number, e?: MouseEvent) {
    if (e?.shiftKey && sel.value.length) {
      const lo = Math.min(cur.value, i), hi = Math.max(cur.value, i);
      sel.value = Array.from({ length: hi - lo + 1 }, (_, k) => lo + k);
    } else if (e && (e.metaKey || e.ctrlKey)) {
      sel.value = sel.value.includes(i) ? sel.value.filter(s => s !== i) : [...sel.value, i];
      if (!sel.value.length) sel.value = [i];
    } else {
      sel.value = [i];
    }
    cur.value = i;
  }
  const selectAll = () => { sel.value = Array.from({ length: count() }, (_, i) => i); };
  return { sel, pick, selectAll };
}

// The height that takes `el` from where it starts down to the bottom bar,
// less the card's padding and `extra` (whatever sits under it).
export function fitHeight(el: HTMLElement, extra = 0): number {
  const top = el.getBoundingClientRect().top + window.scrollY;
  const below = parseFloat(getComputedStyle(document.body).paddingBottom) || 0;
  return Math.max(320, Math.floor(window.innerHeight - top - below - 28 - extra));
}
