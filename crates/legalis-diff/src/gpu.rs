//! Batch diffs on a GPU that the application provides.
//!
//! **This crate contains no GPU driver.** A driver is a native library, which
//! a Pure Rust crate cannot link, so a new [`GpuDiffEngine`] has no device and
//! computes on the processor. An application with a driver implements
//! [`ComputeBackend`] for it and attaches it with
//! [`GpuDiffEngine::attach_device`]; the engine then sends the comparisons to
//! that device.
//!
//! What the engine reports is what happened: [`GpuDiffEngine::list_devices`]
//! names the attached devices, [`GpuStats`] counts a diff as a GPU diff only
//! after a device answered, and a device that fails is an error and not a
//! reason to compute elsewhere unasked.
//! [`GpuDiffEngine::batch_compute_on_gpu`] never uses the processor.
//!
//! ```
//! use legalis_core::{Effect, EffectType, Statute};
//! use legalis_diff::gpu::create_gpu_engine;
//!
//! let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
//! let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
//! let pairs = vec![(old, new)];
//!
//! let mut engine = create_gpu_engine();
//! assert!(engine.list_devices().is_empty());
//! assert_eq!(engine.batch_compute(&pairs)?.len(), 1);
//! assert_eq!(engine.get_stats().cpu_diffs, 1);
//! assert!(engine.batch_compute_on_gpu(&pairs).is_err_and(|err| err.is_unsupported()));
//! # Ok::<(), legalis_diff::DiffError>(())
//! ```

use crate::compute::{ComputeBackend, CpuBackend, diff_batch};
use crate::service_error::ServiceError;
use crate::{DiffError, DiffResult, StatuteDiff, diff};
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// GPU device information, as stated by whoever attached the device
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GpuDevice {
    /// Device ID
    pub device_id: u32,
    /// Device name
    pub name: String,
    /// Total memory in bytes
    pub total_memory: u64,
    /// Available memory in bytes
    pub available_memory: u64,
    /// Compute capability
    pub compute_capability: (u32, u32),
}

/// GPU acceleration configuration
#[derive(Debug, Clone)]
pub struct GpuConfig {
    /// Use an attached GPU
    pub enabled: bool,
    /// Preferred device ID (None = the device attached first)
    pub device_id: Option<u32>,
    /// Largest number of pairs sent to the device at once (0 counts as 1)
    pub batch_size: usize,
    /// Smallest size of a single pair that is worth the device; see
    /// [`GpuDiffEngine::compute_diff`]
    pub min_size_for_gpu: usize,
}

impl Default for GpuConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            device_id: None,
            batch_size: 64,
            min_size_for_gpu: 100,
        }
    }
}

/// Diff engine that uses an attached GPU, or the processor when there is none
pub struct GpuDiffEngine {
    config: GpuConfig,
    /// `backends[i]` drives `devices[i]`.
    devices: Vec<GpuDevice>,
    backends: Vec<Arc<dyn ComputeBackend>>,
    stats: GpuStats,
}

impl GpuDiffEngine {
    /// Creates an engine without a device
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::gpu::{GpuDiffEngine, GpuConfig};
    ///
    /// let engine = GpuDiffEngine::new(GpuConfig::default());
    /// assert!(!engine.is_gpu_available());
    /// ```
    pub fn new(config: GpuConfig) -> Self {
        Self {
            config,
            devices: Vec::new(),
            backends: Vec::new(),
            stats: GpuStats::default(),
        }
    }

    /// Attaches a device and the back end that drives it.
    ///
    /// The engine checks every equality the device reports, but not whether it
    /// reports all of them: a device that misses one gives a diff with changes
    /// that are none.
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] when a device with this ID is
    /// attached already.
    pub fn attach_device(
        &mut self,
        device: GpuDevice,
        backend: Arc<dyn ComputeBackend>,
    ) -> DiffResult<()> {
        if self
            .devices
            .iter()
            .any(|known| known.device_id == device.device_id)
        {
            return Err(DiffError::InvalidComparison(format!(
                "a GPU device with ID {} is attached already",
                device.device_id
            )));
        }
        self.devices.push(device);
        self.backends.push(backend);
        Ok(())
    }

    /// Lists the attached GPU devices
    pub fn list_devices(&self) -> &[GpuDevice] {
        &self.devices
    }

    /// The position of the device to use, if there is one and GPUs are
    /// enabled.
    fn active(&self) -> Option<usize> {
        self.config.enabled.then(|| self.selected()).flatten()
    }

    fn selected(&self) -> Option<usize> {
        match self.config.device_id {
            Some(id) => self.devices.iter().position(|d| d.device_id == id),
            None => (!self.devices.is_empty()).then_some(0),
        }
    }

    /// Computes a diff, on the GPU if one is available and the pair is large
    /// enough
    ///
    /// The size of a statute is ten for each precondition and one for each
    /// byte of the title.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::gpu::{GpuDiffEngine, GpuConfig};
    ///
    /// let mut engine = GpuDiffEngine::new(GpuConfig::default());
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let result = engine.compute_diff(&old, &new).unwrap();
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::IdMismatch`], and the error of the device when it was
    /// used.
    pub fn compute_diff(&mut self, old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        let size = self.estimate_size(old) + self.estimate_size(new);
        if size >= self.config.min_size_for_gpu
            && let Some(at) = self.active()
        {
            let mut diffs = self.on_device(at, &[(old, new)])?;
            return diffs.pop().ok_or_else(|| {
                ServiceError::Integrity("the device returned no diff".to_string()).into()
            });
        }
        let result = diff(old, new)?;
        self.stats.cpu_diffs += 1;
        Ok(result)
    }

    /// Estimates the size of a statute for GPU scheduling
    fn estimate_size(&self, statute: &Statute) -> usize {
        statute.preconditions.len() * 10 + statute.title.len()
    }

    /// Computes diffs on an attached device and counts them once all are
    /// there.
    fn on_device(
        &mut self,
        at: usize,
        pairs: &[(&Statute, &Statute)],
    ) -> DiffResult<Vec<StatuteDiff>> {
        let backend = Arc::clone(&self.backends[at]);
        let mut results = Vec::with_capacity(pairs.len());
        for chunk in pairs.chunks(self.config.batch_size.max(1)) {
            results.extend(diff_batch(backend.as_ref(), chunk)?);
        }
        self.stats.gpu_diffs += results.len();
        Ok(results)
    }

    /// Computes multiple diffs in the order of the pairs, on the GPU if one is
    /// available
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::gpu::{GpuDiffEngine, GpuConfig};
    ///
    /// let mut engine = GpuDiffEngine::new(GpuConfig::default());
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let pairs = vec![(old, new)];
    /// let results = engine.batch_compute(&pairs).unwrap();
    /// assert_eq!(results.len(), 1);
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::IdMismatch`] for a pair whose IDs differ, and the error of
    /// the device when it was used. There is one result for each pair or none
    /// at all.
    pub fn batch_compute(&mut self, pairs: &[(Statute, Statute)]) -> DiffResult<Vec<StatuteDiff>> {
        if self.active().is_some() {
            return self.batch_compute_on_gpu(pairs);
        }
        let results = diff_batch(&CpuBackend, &borrowed(pairs))?;
        self.stats.cpu_diffs += results.len();
        Ok(results)
    }

    /// [`Self::batch_compute`] that never uses the processor instead
    ///
    /// # Errors
    ///
    /// As [`Self::batch_compute`], and an error for which
    /// [`DiffError::is_unsupported`] holds when no GPU is available.
    pub fn batch_compute_on_gpu(
        &mut self,
        pairs: &[(Statute, Statute)],
    ) -> DiffResult<Vec<StatuteDiff>> {
        let at = self.active().ok_or_else(|| {
            ServiceError::unsupported(
                "no usable GPU: this crate has no driver; attach a device with \
                 GpuDiffEngine::attach_device and enable it in GpuConfig",
            )
        })?;
        let pairs = borrowed(pairs);
        // Before any chunk is sent, so that a batch is computed whole or not
        // at all.
        if let Some((old, new)) = pairs.iter().find(|(old, new)| old.id != new.id) {
            return Err(DiffError::IdMismatch(old.id.clone(), new.id.clone()));
        }
        let results = self.on_device(at, &pairs)?;
        self.stats.gpu_batch_diffs += 1;
        Ok(results)
    }

    /// Gets GPU usage statistics
    pub fn get_stats(&self) -> &GpuStats {
        &self.stats
    }

    /// Resets statistics
    pub fn reset_stats(&mut self) {
        self.stats = GpuStats::default();
    }

    /// Checks if GPUs are enabled and the selected device is attached
    pub fn is_gpu_available(&self) -> bool {
        self.active().is_some()
    }

    /// Gets the selected GPU device, also when GPUs are disabled
    pub fn get_active_device(&self) -> Option<&GpuDevice> {
        self.selected().and_then(|at| self.devices.get(at))
    }
}

fn borrowed(pairs: &[(Statute, Statute)]) -> Vec<(&Statute, &Statute)> {
    pairs.iter().map(|(old, new)| (old, new)).collect()
}

/// GPU usage statistics
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GpuStats {
    /// Number of diffs computed on GPU, singly or in batches
    pub gpu_diffs: usize,
    /// Number of diffs computed on CPU, singly or in batches
    pub cpu_diffs: usize,
    /// Number of batches computed on GPU
    pub gpu_batch_diffs: usize,
}

impl GpuStats {
    /// Calculates the percentage of the diffs that a GPU computed
    pub fn gpu_utilization(&self) -> f64 {
        let total = self.gpu_diffs + self.cpu_diffs;
        if total == 0 {
            0.0
        } else {
            (self.gpu_diffs as f64 / total as f64) * 100.0
        }
    }

    /// Gets total number of diffs computed
    pub fn total_diffs(&self) -> usize {
        self.gpu_diffs + self.cpu_diffs
    }
}

/// Creates an engine with default configuration and without a device
///
/// # Examples
///
/// ```
/// use legalis_diff::gpu::create_gpu_engine;
///
/// let engine = create_gpu_engine();
/// ```
pub fn create_gpu_engine() -> GpuDiffEngine {
    GpuDiffEngine::new(GpuConfig::default())
}

/// Computes diffs with a new engine, which has no device: on the processor.
/// To use a GPU, attach it to a [`GpuDiffEngine`].
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::gpu::gpu_diff_batch;
///
/// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
/// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
///
/// let pairs = vec![(old, new)];
/// let results = gpu_diff_batch(&pairs).unwrap();
/// assert_eq!(results.len(), 1);
/// ```
///
/// # Errors
///
/// As [`GpuDiffEngine::batch_compute`].
pub fn gpu_diff_batch(pairs: &[(Statute, Statute)]) -> DiffResult<Vec<StatuteDiff>> {
    let mut engine = create_gpu_engine();
    engine.batch_compute(pairs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute::PreconditionPair;
    use crate::service_error::ServiceResult;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn statute(id: &str, title: &str, ages: &[u32]) -> Statute {
        let mut statute = Statute::new(id, title, Effect::new(EffectType::Grant, "Test benefit"));
        statute.preconditions = ages
            .iter()
            .map(|value| Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: *value,
            })
            .collect();
        statute
    }

    fn pairs(count: u32) -> Vec<(Statute, Statute)> {
        (0..count)
            .map(|i| {
                let id = format!("law-{i}");
                (
                    statute(&id, "Old", &[i, 7]),
                    statute(&id, "New", &[7, i, 9]),
                )
            })
            .collect()
    }

    /// A device for tests: records the sizes of the batches it was sent.
    #[derive(Default)]
    struct Device {
        calls: AtomicUsize,
        largest: AtomicUsize,
        broken: bool,
    }

    impl ComputeBackend for Device {
        fn device(&self) -> String {
            "test device".to_string()
        }
        fn equality_classes(&self, pairs: &[PreconditionPair<'_>]) -> ServiceResult<Vec<Vec<u32>>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.largest.fetch_max(pairs.len(), Ordering::SeqCst);
            if self.broken {
                return Err(ServiceError::Internal("device lost".to_string()));
            }
            CpuBackend.equality_classes(pairs)
        }
    }

    fn info(device_id: u32) -> GpuDevice {
        GpuDevice {
            device_id,
            name: format!("test device {device_id}"),
            total_memory: 1,
            available_memory: 1,
            compute_capability: (1, 0),
        }
    }

    fn engine(config: GpuConfig, device: Device) -> (GpuDiffEngine, Arc<Device>) {
        let device = Arc::new(device);
        let mut engine = GpuDiffEngine::new(config);
        engine
            .attach_device(info(3), device.clone())
            .expect("attached");
        (engine, device)
    }

    fn json(diffs: &[StatuteDiff]) -> serde_json::Value {
        serde_json::to_value(diffs).expect("json")
    }

    #[test]
    fn without_a_device_everything_runs_and_counts_on_the_cpu() {
        let mut engine = create_gpu_engine();
        assert!(engine.list_devices().is_empty());
        assert!(engine.get_active_device().is_none());
        let pairs = pairs(5);
        let batch = engine.batch_compute(&pairs).expect("computed");
        assert_eq!(
            json(&batch),
            json(&gpu_diff_batch(&pairs).expect("computed"))
        );
        for ((old, new), got) in pairs.iter().zip(&batch) {
            let single = engine.compute_diff(old, new).expect("computed");
            assert_eq!(json(&[single]), json(std::slice::from_ref(got)));
        }
        let stats = engine.get_stats();
        assert_eq!((stats.cpu_diffs, stats.gpu_diffs), (10, 0));
        assert_eq!(stats.gpu_batch_diffs, 0);
        assert_eq!(stats.gpu_utilization(), 0.0);
        let refused = engine.batch_compute_on_gpu(&pairs);
        assert!(refused.is_err_and(|err| err.is_unsupported()));
        engine.reset_stats();
        assert_eq!(engine.get_stats().total_diffs(), 0);
    }

    #[test]
    fn an_attached_device_does_the_work_in_chunks() {
        let config = GpuConfig {
            batch_size: 4,
            ..Default::default()
        };
        let (mut engine, device) = engine(config, Device::default());
        assert!(engine.is_gpu_available());
        let pairs = pairs(10);
        let batch = engine.batch_compute(&pairs).expect("computed");
        assert_eq!(
            json(&batch),
            json(&gpu_diff_batch(&pairs).expect("computed"))
        );
        assert_eq!(device.calls.load(Ordering::SeqCst), 3);
        assert_eq!(device.largest.load(Ordering::SeqCst), 4);
        let stats = engine.get_stats();
        assert_eq!((stats.gpu_diffs, stats.cpu_diffs), (10, 0));
        assert_eq!(stats.gpu_batch_diffs, 1);
    }

    #[test]
    fn small_pairs_stay_on_the_cpu() {
        let (mut engine, device) = engine(GpuConfig::default(), Device::default());
        let small = statute("law", "Old", &[1]);
        engine.compute_diff(&small, &small).expect("computed");
        assert_eq!(device.calls.load(Ordering::SeqCst), 0);
        let large = statute("law", "Old", &[1, 2, 3, 4, 5]);
        engine.compute_diff(&large, &large).expect("computed");
        assert_eq!(device.calls.load(Ordering::SeqCst), 1);
        assert_eq!(engine.get_stats().gpu_utilization(), 50.0);
    }

    #[test]
    fn a_failing_device_is_an_error_and_counts_nothing() {
        let broken = Device {
            broken: true,
            ..Device::default()
        };
        let config = GpuConfig {
            min_size_for_gpu: 0,
            ..Default::default()
        };
        let (mut engine, _) = engine(config, broken);
        let pairs = pairs(2);
        assert!(engine.batch_compute(&pairs).is_err());
        assert!(engine.compute_diff(&pairs[0].0, &pairs[0].1).is_err());
        assert_eq!(engine.get_stats().total_diffs(), 0);
        assert_eq!(engine.get_stats().gpu_batch_diffs, 0);
    }

    #[test]
    fn a_wrong_pair_stops_the_batch_before_the_device() {
        let (mut engine, device) = engine(GpuConfig::default(), Device::default());
        let mut pairs = pairs(100);
        pairs[99].1.id = "other".to_string();
        let result = engine.batch_compute(&pairs);
        assert!(matches!(result, Err(DiffError::IdMismatch(old, _)) if old == "law-99"));
        assert_eq!(device.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn the_selected_device_is_the_one_in_use() {
        let select = |device_id, enabled| GpuConfig {
            device_id,
            enabled,
            ..Default::default()
        };
        let (absent, _) = engine(select(Some(9), true), Device::default());
        assert!(!absent.is_gpu_available());
        assert!(absent.get_active_device().is_none());
        let (disabled, _) = engine(select(None, false), Device::default());
        assert!(!disabled.is_gpu_available());
        assert!(disabled.get_active_device().is_some());

        let (mut second, first) = engine(select(Some(4), true), Device::default());
        assert!(second.attach_device(info(3), first.clone()).is_err());
        let other = Arc::new(Device::default());
        second
            .attach_device(info(4), other.clone())
            .expect("new ID");
        second.batch_compute(&pairs(1)).expect("computed");
        assert_eq!(first.calls.load(Ordering::SeqCst), 0);
        assert_eq!(other.calls.load(Ordering::SeqCst), 1);
    }
}
