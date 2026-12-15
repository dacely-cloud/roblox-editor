//! Use the process budget of the main device-local heap at startup.
//! The size of the physical card ignores memory held by other applications.
use ash::vk;
use egui_wgpu::wgpu;

pub(super) fn available(adapter: &wgpu::Adapter) -> Option<u64> {
    // SAFETY: the guard keeps the adapter alive. No handles escape this query.
    let hal = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let instance = hal.shared_instance();
    if instance.instance_api_version() < vk::API_VERSION_1_1
        || !hal
            .physical_device_capabilities()
            .supports_extension(ash::ext::memory_budget::NAME)
    {
        return None;
    }
    let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
    let mut props = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
    // SAFETY: Vulkan 1.1 provides the query and the adapter supports the
    // extension struct. The output chain is live for the entire call.
    unsafe {
        instance
            .raw_instance()
            .get_physical_device_memory_properties2(hal.raw_physical_device(), &mut props);
    }
    let memory = props.memory_properties;
    remaining(
        memory
            .memory_heaps
            .get(..memory.memory_heap_count as usize)?,
        &budget,
    )
}

fn remaining(
    heaps: &[vk::MemoryHeap],
    budget: &vk::PhysicalDeviceMemoryBudgetPropertiesEXT<'_>,
) -> Option<u64> {
    // Smaller BAR heaps can alias the main heap. Never sum them.
    let (index, heap) = heaps
        .iter()
        .enumerate()
        .filter(|(_, heap)| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
        .max_by_key(|(_, heap)| heap.size)?;
    let limit = (*budget.heap_budget.get(index)?).min(heap.size);
    // A missing estimate is different from a valid but exhausted budget.
    (limit > 0).then(|| limit.saturating_sub(budget.heap_usage[index]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_gpu_budget_excludes_usage_host_and_duplicate_heaps() {
        let gib = 1_u64 << 30;
        let local = vk::MemoryHeap::default().flags(vk::MemoryHeapFlags::DEVICE_LOCAL);
        let heaps = [
            local.size(gib / 4),
            vk::MemoryHeap::default().size(64 * gib),
            local.size(32 * gib),
        ];
        let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        budget.heap_budget[0] = gib / 4;
        budget.heap_budget[1] = 64 * gib;
        assert_eq!(remaining(&heaps, &budget), None);
        budget.heap_budget[2] = gib;
        budget.heap_usage[2] = gib / 2;
        assert_eq!(remaining(&heaps, &budget), Some(gib / 2));
        budget.heap_usage[2] = gib + 1;
        assert_eq!(remaining(&heaps, &budget), Some(0));
        budget.heap_budget[2] = 48 * gib;
        budget.heap_usage[2] = 0;
        assert_eq!(remaining(&heaps, &budget), Some(32 * gib));
    }
}
