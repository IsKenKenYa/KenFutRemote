<script setup lang="ts">
import { ref, watch } from 'vue'
import { X } from 'lucide-vue-next'
import { ApiError, api } from '@/api/client'
import { useClipboard } from '@/composables/useClipboard'
import { useToast } from '@/composables/useToast'

const props = defineProps<{
  open: boolean
}>()

const emit = defineEmits<{
  close: []
  created: []
}>()

const toast = useToast()
const { copy } = useClipboard()

const maxUses = ref(1)
const ttlHours = ref(72)
const note = ref('')
const submitting = ref(false)

watch(
  () => props.open,
  (isOpen) => {
    if (isOpen) {
      maxUses.value = 1
      ttlHours.value = 72
      note.value = ''
    }
  },
)

async function handleSubmit(): Promise<void> {
  if (maxUses.value < 1 || ttlHours.value < 1) {
    toast.error('使用次数与有效时长必须大于 0')
    return
  }
  submitting.value = true
  try {
    const created = await api.createInvite({
      max_uses: maxUses.value,
      ttl_hours: ttlHours.value,
      note: note.value.trim() || undefined,
    })
    emit('created')
    emit('close')
    if (created?.code) {
      await copy(created.code, created.code, `已生成并复制邀请码 ${created.code}`)
    } else {
      toast.success('邀请码已生成')
    }
  } catch (err) {
    toast.error(err instanceof ApiError ? err.message : '生成邀请码失败')
  } finally {
    submitting.value = false
  }
}
</script>

<template>
  <Teleport to="body">
    <div
      v-if="open"
      class="fixed inset-0 z-50 flex items-center justify-center p-4"
      style="background: rgba(10, 12, 18, 0.45); backdrop-filter: blur(4px)"
      @click.self="!submitting && emit('close')"
    >
      <div
        class="w-full max-w-[420px] rounded-[16px] border p-5"
        style="background: var(--bg-elevated); border-color: var(--border-hairline); box-shadow: var(--shadow-2)"
      >
        <div class="flex items-center justify-between mb-4">
          <h3 class="m-0 text-[15px] font-semibold" style="color: var(--text-primary)">生成邀请码</h3>
          <button
            type="button"
            class="kfr-icon-btn !w-7 !h-7"
            :disabled="submitting"
            aria-label="关闭"
            @click="emit('close')"
          >
            <X :size="15" />
          </button>
        </div>

        <form class="flex flex-col gap-3.5" @submit.prevent="handleSubmit">
          <div class="flex flex-col gap-1.5">
            <label for="invite-uses" class="text-[12px] font-medium" style="color: var(--text-secondary)">
              最大可用次数（1 为一次性邀请码）
            </label>
            <div class="flex items-center gap-2">
              <input
                id="invite-uses"
                v-model.number="maxUses"
                type="number"
                min="1"
                max="1000"
                class="kfr-input tabular"
                :disabled="submitting"
              />
              <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" @click="maxUses = 1">
                一次性
              </button>
              <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" @click="maxUses = 5">
                5 次
              </button>
            </div>
          </div>

          <div class="flex flex-col gap-1.5">
            <label for="invite-ttl" class="text-[12px] font-medium" style="color: var(--text-secondary)">
              有效期（小时）
            </label>
            <div class="flex items-center gap-2">
              <input
                id="invite-ttl"
                v-model.number="ttlHours"
                type="number"
                min="1"
                max="8760"
                class="kfr-input tabular"
                :disabled="submitting"
              />
              <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" @click="ttlHours = 24">
                24h
              </button>
              <button type="button" class="kfr-btn kfr-btn-secondary kfr-btn-sm" @click="ttlHours = 168">
                7 天
              </button>
            </div>
          </div>

          <div class="flex flex-col gap-1.5">
            <label for="invite-note" class="text-[12px] font-medium" style="color: var(--text-secondary)">
              备注（可选）
            </label>
            <input
              id="invite-note"
              v-model="note"
              type="text"
              placeholder="例如：研发团队成员"
              class="kfr-input"
              :disabled="submitting"
            />
          </div>

          <div class="flex justify-end gap-2 mt-2">
            <button
              type="button"
              class="kfr-btn kfr-btn-secondary"
              :disabled="submitting"
              @click="emit('close')"
            >
              取消
            </button>
            <button type="submit" class="kfr-btn kfr-btn-primary" :disabled="submitting">
              {{ submitting ? '生成中…' : '生成并复制' }}
            </button>
          </div>
        </form>
      </div>
    </div>
  </Teleport>
</template>
