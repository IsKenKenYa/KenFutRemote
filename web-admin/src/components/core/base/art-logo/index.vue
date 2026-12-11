<!-- KenFutRemote 系统 Logo -->
<template>
  <div class="flex-cc shrink-0">
    <svg
      :style="logoStyle"
      viewBox="4 11 136 122"
      fill="none"
      xmlns="http://www.w3.org/2000/svg"
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="kfr-adp-gold" x1="100%" y1="25%" x2="0%" y2="60%">
          <stop offset="0" stop-color="#FED71A" />
          <stop offset="1" stop-color="#FCA106" />
        </linearGradient>
        <linearGradient id="kfr-adp-blue" x1="0%" y1="0%" x2="45%" y2="100%">
          <stop offset="0" stop-color="#668DFF" />
          <stop offset=".42" stop-color="#5579FF" />
          <stop offset="1" stop-color="#2346CD" />
        </linearGradient>
      </defs>
      <g fill="none" stroke-width="15" stroke-linecap="round" stroke-linejoin="round">
        <path
          d="M99 28 H37 Q18 28 18 47 V72 Q18 91 37 91 H48 L62 78"
          stroke="url(#kfr-adp-blue)"
        />
        <path
          d="M99 28 H37 Q18 28 18 47 V72 Q18 91 37 91 H48 L62 78"
          stroke="url(#kfr-adp-gold)"
          transform="rotate(180 72 72)"
        />
      </g>
    </svg>
  </div>
</template>

<script setup lang="ts">
  defineOptions({ name: 'ArtLogo' })

  interface Props {
    /** logo 大小 */
    size?: number | string
  }

  const props = withDefaults(defineProps<Props>(), {
    size: 32
  })

  const logoStyle = computed(() => ({
    width: `${props.size}px`,
    height: `${props.size}px`
  }))
</script>
