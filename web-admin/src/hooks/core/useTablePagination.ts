import { computed, ref, watch, type Ref } from 'vue'

export const tablePageSizes = [10, 20, 50, 100]

export function useTablePagination<T>(rows: Readonly<Ref<T[]>>) {
  const currentPage = ref(1)
  const pageSize = ref(20)
  const lastPage = computed(() => Math.max(1, Math.ceil(rows.value.length / pageSize.value)))
  const pageRows = computed(() => {
    const start = (Math.min(currentPage.value, lastPage.value) - 1) * pageSize.value
    return rows.value.slice(start, start + pageSize.value)
  })

  watch(pageSize, () => { currentPage.value = 1 })
  watch(lastPage, (last) => { currentPage.value = Math.min(currentPage.value, last) })

  return { currentPage, pageSize, pageRows }
}
