<script setup lang="ts">
// A frame to pick in a cell: the outline goes round the picture itself, as
// large as the cell takes it, and the rest of the cell stays the panel's.
// `ratio` is the picture's width over height (3:2 until it is known).
// Pin the picture with `absolute inset-0`: WebKit makes a full-height one in
// the flow 4 px too tall here, which shows as a black line along its top.
import { computed } from 'vue';

defineOptions({ inheritAttrs: false });
const props = defineProps<{ selected?: boolean; ratio?: number }>();
// The border is outside the picture (box-content), so it takes none of it, and
// as thick on a selected frame, so the picture stays the same size.
const OUTLINE_PX = 4;   // both sides
const size = computed(() => {
  const ratio = props.ratio || 1.5;
  return { width: `min(100cqw - ${OUTLINE_PX}px, (100cqh - ${OUTLINE_PX}px) * ${ratio})`, aspectRatio: String(ratio) };
});
</script>

<template>
  <div class="@container-size grid place-items-center">
    <button v-bind="$attrs" type="button" :style="size"
            :class="['relative box-content overflow-hidden border-2 p-0', selected ? 'border-danger' : 'border-accent/80']">
      <slot />
    </button>
  </div>
</template>
