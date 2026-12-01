// ABOUTME: Spawns a std thread with a FreeRTOS task name, priority, core, stack size and stack memory.
// ABOUTME: ESP-IDF takes the first three from the spawning thread's pthread config, which this sets for the spawn and then resets.

#[cfg(target_os = "espidf")]
use std::ffi::CStr;

#[cfg(target_os = "espidf")]
use anyhow::Result;
#[cfg(target_os = "espidf")]
use esp_idf_svc::hal::cpu::Core;
#[cfg(target_os = "espidf")]
use esp_idf_svc::hal::task::thread::{MallocCap, ThreadSpawnConfiguration};

/// Where a thread runs, at what priority, and how big its stack is. `spawn` takes the stack from
/// internal RAM; `spawn_with_psram_stack` is the one exception.
#[derive(Clone, Copy)]
#[cfg(target_os = "espidf")]
pub struct ThreadSpec {
    /// The FreeRTOS task name; FreeRTOS keeps the first 15 bytes.
    pub name: &'static CStr,
    pub core: Core,
    pub priority: u8,
    pub stack_bytes: usize,
}

#[cfg(target_os = "espidf")]
impl ThreadSpec {
    /// Runs `f` on a new thread as specified.
    pub fn spawn(self, f: impl FnOnce() + Send + 'static) -> Result<()> {
        self.spawn_configured(ThreadSpawnConfiguration::default(), f)
    }

    /// Runs `f` on a new thread whose stack is in PSRAM, and fails if PSRAM cannot hold it.
    ///
    /// PSRAM is unreachable while the flash cache is off, so `f` must never start a flash
    /// operation: no NVS read or write, no OTA, no partition access, on any path. ESP-IDF
    /// asserts on one (`spi_flash_disable_interrupts_caches_and_other_cpu`,
    /// `components/spi_flash/cache_utils.c:127`), so a mistake resets the board with that
    /// assertion in the log. Flash operations by other tasks are safe: they park this thread
    /// first (gotchas.md, "Internal RAM is the budget").
    ///
    /// Keep atomics off that stack too: no local `Atomic*`, `Once*` or `thread::scope` in `f`.
    /// Rust compiles a compare-and-swap to the native instruction, which the ESP32 cannot use
    /// on PSRAM (`components/esp_hw_support/cpu.c:204-207`). Atomics inside an `Arc` or a
    /// static are elsewhere and are fine. Keep audio threads off this: a PSRAM stack is slower.
    pub fn spawn_with_psram_stack(self, f: impl FnOnce() + Send + 'static) -> Result<()> {
        // ESP-IDF 5.5.5's pthread_create passes these caps to the stack allocation
        // (`components/pthread/pthread.c:359` and `:387`); the TCB stays in internal RAM.
        self.spawn_configured(
            ThreadSpawnConfiguration {
                stack_alloc_caps: MallocCap::Cap8bit | MallocCap::Spiram,
                ..Default::default()
            },
            f,
        )
    }

    fn spawn_configured(
        self,
        base: ThreadSpawnConfiguration,
        f: impl FnOnce() + Send + 'static,
    ) -> Result<()> {
        ThreadSpawnConfiguration {
            name: Some(self.name),
            priority: self.priority,
            pin_to_core: Some(self.core),
            ..base
        }
        .set()?;
        // Only Builder::stack_size sets a std thread's stack; ThreadSpawnConfiguration's is ignored.
        let spawned = std::thread::Builder::new()
            .stack_size(self.stack_bytes)
            .spawn(f);
        // Reset even when the spawn failed, so this thread's later spawns get the defaults.
        finish_spawn(
            spawned.map_err(anyhow::Error::from),
            ThreadSpawnConfiguration::default()
                .set()
                .map_err(anyhow::Error::from),
            |error| {
                log::error!(
                    "thread {:?}: pthread config reset failed: {error}",
                    self.name
                )
            },
        )
    }
}

/// A reset failure is reported separately from whether the thread was created.
pub(crate) fn finish_spawn<T, E>(
    spawned: std::result::Result<T, E>,
    reset: std::result::Result<(), E>,
    reset_failed: impl FnOnce(E),
) -> std::result::Result<(), E> {
    if let Err(error) = reset {
        reset_failed(error);
    }
    spawned.map(|_| ())
}
