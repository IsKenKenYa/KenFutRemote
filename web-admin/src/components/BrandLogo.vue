<script setup lang="ts">
withDefaults(
  defineProps<{
    size?: number
  }>(),
  { size: 24 },
)
</script>

<template>
  <svg
    :width="size"
    :height="size"
    viewBox="4 11 136 122"
    fill="none"
    xmlns="http://www.w3.org/2000/svg"
    aria-hidden="true"
  >
    <defs>
      <linearGradient id="kfr-logo-gold" x1="100%" y1="25%" x2="0%" y2="60%">
        <stop offset="0" stop-color="#FED71A" />
        <stop offset="1" stop-color="#FCA106" />
      </linearGradient>
      <linearGradient id="kfr-logo-blue" x1="0%" y1="0%" x2="45%" y2="100%">
        <stop offset="0" stop-color="#668DFF" />
        <stop offset=".42" stop-color="#5579FF" />
        <stop offset="1" stop-color="#2346CD" />
      </linearGradient>
    </defs>
    <g fill="none" stroke-width="15" stroke-linecap="round" stroke-linejoin="round">
      <path d="M99 28 H37 Q18 28 18 47 V72 Q18 91 37 91 H48 L62 78" stroke="url(#kfr-logo-blue)" />
      <path
        d="M99 28 H37 Q18 28 18 47 V72 Q18 91 37 91 H48 L62 78"
        stroke="url(#kfr-logo-gold)"
        transform="rotate(180 72 72)"
      />
    </g>
  </svg>
</template>
