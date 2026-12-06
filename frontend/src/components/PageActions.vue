<script setup lang="ts">
import { onMounted, ref } from "vue";

const ready = ref(false);

onMounted(() => {
  ready.value = Boolean(document.getElementById("page-header-actions"));
});
</script>

<template>
  <Teleport v-if="ready" to="#page-header-actions">
    <div class="page-actions-inner">
      <slot />
    </div>
  </Teleport>
</template>
