use std::fs::{self, File};
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::Deserialize;
use tokio::process::Child;
use tokio::sync::mpsc;

pub const LOCAL_CONTEXT_SIZE: u32 = 65_536;
pub const LOCAL_MAX_TOKENS: u32 = 16_384;
pub const LOCAL_TEMPERATURE: f32 = 0.3;
pub const LOCAL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub const LOCAL_HEADROOM_GIB: f64 = 1.0;

static ACTIVE_LLAMA_PID: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalBackend {
    Cuda,
    Vulkan,
    Metal,
    Cpu,
}

impl LocalBackend {
    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Cuda => "cuda",
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
            Self::Cpu => "cpu",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::Cuda => "CUDA",
            Self::Vulkan => "Vulkan",
            Self::Metal => "Metal",
            Self::Cpu => "CPU",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "cuda" => Some(Self::Cuda),
            "vulkan" => Some(Self::Vulkan),
            "metal" => Some(Self::Metal),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }

    pub fn is_gpu(self) -> bool {
        matches!(self, Self::Cuda | Self::Vulkan | Self::Metal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalEffortSupport {
    /// Model natively honors OpenAI-style `reasoning_effort` (`low` / `high`).
    NativeEffort,
    /// Model toggles thinking via `chat_template_kwargs: { "enable_thinking": bool }`.
    EnableThinking,
    /// Model has no reasoning effort control.
    None,
}

#[derive(Debug, Clone, Copy)]
pub struct LocalModelSpec {
    pub id: &'static str,
    pub display: &'static str,
    pub hf_repo: &'static str,
    pub filename: &'static str,
    pub size_bytes: u64,
    /// Estimated weights size in GiB.
    pub weights_gib: f64,
    /// Exact 64k (65536 ctx) Q8_0 KV cache footprint in GiB.
    pub kv_cache_64k_q8_gib: f64,
    /// Runtime compute buffer & backend overhead in GiB.
    pub runtime_overhead_gib: f64,
    pub effort: LocalEffortSupport,
    pub notes: &'static str,
}

impl LocalModelSpec {
    /// Total VRAM/RAM footprint at 64k Q8_0 KV cache (excluding headroom).
    pub fn total_runtime_gib(&self) -> f64 {
        self.weights_gib + self.kv_cache_64k_q8_gib + self.runtime_overhead_gib
    }

    /// Minimum available VRAM/RAM required to run comfortably with >= 1.0 GiB headroom.
    pub fn min_avail_gib(&self) -> f64 {
        self.total_runtime_gib() + LOCAL_HEADROOM_GIB
    }

    pub fn download_url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/main/{}?download=true",
            self.hf_repo, self.filename
        )
    }

    pub fn supports_effort(&self) -> bool {
        self.effort != LocalEffortSupport::None
    }
}

/// Verified Q4_K_M GGUF catalog with exact Hugging Face repos and 64k Q8_0 KV cache budgets.
pub const LOCAL_MODELS: &[LocalModelSpec] = &[
    LocalModelSpec {
        id: "nanbeige-4.3-3b",
        display: "Nanbeige 4.3 3B",
        hf_repo: "Nanbeige/Nanbeige4.3-3B-GGUF",
        filename: "Nanbeige4.3-3B-Q4_K_M.gguf",
        size_bytes: 2_793_675_360,
        weights_gib: 2.60,
        kv_cache_64k_q8_gib: 5.84,
        runtime_overhead_gib: 0.56,
        effort: LocalEffortSupport::EnableThinking,
        notes: "Looped reasoner · heavy 64k Q8 KV cache (5.84 GiB)",
    },
    LocalModelSpec {
        id: "spark-x2.6-4b",
        display: "Spark X2.6 4B",
        hf_repo: "XHToken/Spark-X2.6-4B-GGUF",
        filename: "Spark-X2.6-4B-Q4_K_M.gguf",
        size_bytes: 3_543_441_312,
        weights_gib: 3.30,
        kv_cache_64k_q8_gib: 1.25,
        runtime_overhead_gib: 0.55,
        effort: LocalEffortSupport::NativeEffort,
        notes: "Strong 4B hybrid-attention · native low/high effort",
    },
    LocalModelSpec {
        id: "lfm3-1.7b",
        display: "LFM3 1.7B",
        hf_repo: "LiquidAI/LFM3-1.7B-GGUF",
        filename: "LFM3-1.7B-Q4_K_M.gguf",
        size_bytes: 1_099_627_808,
        weights_gib: 1.02,
        kv_cache_64k_q8_gib: 0.43,
        runtime_overhead_gib: 0.35,
        effort: LocalEffortSupport::None,
        notes: "Ultra-lightweight 1.7B · tiny 64k Q8 KV cache (0.43 GiB)",
    },
];

pub fn find_local_model(id: &str) -> Option<&'static LocalModelSpec> {
    let needle = id.trim().to_ascii_lowercase();
    LOCAL_MODELS
        .iter()
        .find(|m| m.id == needle || m.display.to_ascii_lowercase() == needle)
}

/// Recommend the strongest model whose weights + 64k Q8_0 KV cache + overhead + 1 GiB headroom
/// fits inside `avail_mib`.
pub fn recommend_model(avail_mib: u64) -> Option<&'static LocalModelSpec> {
    let avail_gib = avail_mib as f64 / 1024.0;
    LOCAL_MODELS
        .iter()
        .find(|m| avail_gib >= m.min_avail_gib())
}

pub fn model_fits_memory(spec: &LocalModelSpec, avail_mib: u64) -> bool {
    (avail_mib as f64 / 1024.0) >= spec.min_avail_gib()
}

#[derive(Debug, Clone)]
pub struct DedicatedGpu {
    pub name: String,
    pub backend: LocalBackend,
    pub vram_total_mib: u64,
    pub vram_avail_mib: u64,
}

#[derive(Debug, Clone)]
pub struct HardwareInfo {
    pub dedicated_gpu: Option<DedicatedGpu>,
    pub ram_total_mib: u64,
    pub ram_avail_mib: u64,
}

impl HardwareInfo {
    pub fn primary_backend(&self) -> LocalBackend {
        self.dedicated_gpu
            .as_ref()
            .map(|g| g.backend)
            .unwrap_or(LocalBackend::Cpu)
    }

    pub fn memory_for_backend_mib(&self, backend: LocalBackend) -> u64 {
        if backend.is_gpu() {
            if let Some(gpu) = &self.dedicated_gpu {
                if gpu.vram_avail_mib > 0 {
                    return gpu.vram_avail_mib;
                }
                if gpu.vram_total_mib > 0 {
                    return gpu.vram_total_mib.saturating_sub(256);
                }
            }
            // Never silently fall back to system RAM when GPU VRAM is unknown
            return 0;
        }
        self.ram_avail_mib
    }

    pub fn summary_line(&self) -> String {
        let ram_gb = self.ram_avail_mib as f64 / 1024.0;
        let ram_tot = self.ram_total_mib as f64 / 1024.0;
        match &self.dedicated_gpu {
            Some(gpu) if gpu.backend == LocalBackend::Metal => format!(
                "GPU: {} (Metal, {:.1}/{:.1} GiB unified GPU mem) · RAM: {:.1}/{:.1} GiB avail",
                gpu.name,
                gpu.vram_avail_mib as f64 / 1024.0,
                gpu.vram_total_mib as f64 / 1024.0,
                ram_gb,
                ram_tot
            ),
            Some(gpu) if gpu.vram_total_mib > 0 => format!(
                "Dedicated GPU: {} ({}, {:.1}/{:.1} GiB VRAM avail) · RAM: {:.1}/{:.1} GiB avail",
                gpu.name,
                gpu.backend.display(),
                gpu.vram_avail_mib as f64 / 1024.0,
                gpu.vram_total_mib as f64 / 1024.0,
                ram_gb,
                ram_tot
            ),
            Some(gpu) => format!(
                "Dedicated GPU: {} ({}, VRAM unknown) · RAM: {:.1}/{:.1} GiB avail",
                gpu.name,
                gpu.backend.display(),
                ram_gb,
                ram_tot
            ),
            None => format!(
                "No dedicated GPU detected (CPU mode) · RAM: {:.1}/{:.1} GiB avail",
                ram_gb, ram_tot
            ),
        }
    }
}

/// Default directory for installing `llama.cpp` binaries for a given backend.
pub fn default_llama_dir(backend: LocalBackend) -> PathBuf {
    let base = dirs::data_local_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("plutochat")
        .join(format!("llama-cpp-{}", backend.as_config_str()))
}

/// Default directory for storing local `.gguf` models.
pub fn default_models_dir() -> PathBuf {
    let base = dirs::data_local_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join(".local").join("share")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("plutochat").join("models")
}

/// Expand leading `~/` in user-entered directory paths.
pub fn expand_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(trimmed));
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Detect GPU hardware and available system RAM.
/// - Linux/Windows: Dedicated GPUs only (NVIDIA -> CUDA; AMD or Intel discrete -> Vulkan; iGPUs excluded).
/// - macOS exception: Uses the macOS GPU over Metal `llama.cpp` even on unified iGPU/Apple Silicon.
pub fn detect_hardware() -> HardwareInfo {
    let (ram_avail_mib, ram_total_mib) = detect_ram_mib();
    let dedicated_gpu = detect_gpu(ram_avail_mib, ram_total_mib);
    HardwareInfo {
        dedicated_gpu,
        ram_total_mib,
        ram_avail_mib,
    }
}

/// Vendor classification by PCI Vendor ID or adapter name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Other,
}

impl GpuVendor {
    pub fn from_pci_id(hex: &str) -> Self {
        match hex.trim().to_ascii_lowercase().as_str() {
            "0x10de" | "10de" => Self::Nvidia,
            "0x1002" | "1002" => Self::Amd,
            "0x8086" | "8086" => Self::Intel,
            _ => Self::Other,
        }
    }

    pub fn from_name(name: &str) -> Self {
        let n = name.to_ascii_lowercase();
        if n.contains("nvidia")
            || n.contains("geforce")
            || n.contains("rtx")
            || n.contains("gtx")
            || n.contains("quadro")
            || n.contains("tesla")
        {
            Self::Nvidia
        } else if n.contains("amd") || n.contains("ati") || n.contains("radeon") {
            Self::Amd
        } else if n.contains("intel") {
            Self::Intel
        } else {
            Self::Other
        }
    }

    pub fn discrete_backend(self) -> Option<LocalBackend> {
        match self {
            Self::Nvidia => Some(LocalBackend::Cuda),
            Self::Amd | Self::Intel => Some(LocalBackend::Vulkan),
            Self::Other => None,
        }
    }
}

/// Classify whether a non-macOS GPU is integrated/virtual vs. dedicated using hardware signals
/// (PCI bus topology + dedicated VRAM size) first, with vendor-generic name checks only as fallback.
/// Never hardcodes specific GPU model numbers so ALL NVIDIA, AMD, and Intel discrete GPUs work.
pub fn is_virtual_gpu_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    [
        "llvmpipe",
        "microsoft basic",
        "vmware",
        "virtualbox",
        "virtio",
        "qxl",
        "cirrus",
        "hyper-v",
        "paravirtual",
        "bochs",
        "remote display",
        "software rasterizer",
        "lavapipe",
    ]
    .iter()
    .any(|pat| n.contains(pat))
}

/// Hardware-first check for whether a PCI GPU is integrated (iGPU) rather than discrete (dGPU).
/// - `pci_bus`: PCI bus number (e.g. `Some(0)` for CPU root bus `0000:00:...`, `Some(3)` for PCIe dGPU).
/// - `vram_total_mib`: Dedicated VRAM reported by driver/OS (`0` if unknown).
/// - `gtt_total_mib`: Shared system-memory GTT aperture if known (`0` if unknown).
pub fn is_likely_igpu(
    vendor: GpuVendor,
    name: &str,
    pci_bus: Option<u32>,
    vram_total_mib: u64,
    gtt_total_mib: u64,
) -> bool {
    if is_virtual_gpu_name(name) {
        return true;
    }

    let lower = name.to_ascii_lowercase();
    if lower.contains("integrated") || lower.contains("apu") {
        return true;
    }

    match vendor {
        GpuVendor::Nvidia => {
            // NVIDIA GPUs on desktop/laptop/server are dedicated GPUs (except ultra-low/virtual)
            vram_total_mib > 0 && vram_total_mib < 1500
        }
        GpuVendor::Intel => {
            // Every Intel iGPU sits on PCI root bus 0 (0000:00:02.0).
            // Every discrete Intel GPU (Arc, Flex, Max, future discrete lines) sits on a PCIe bus > 0!
            if let Some(bus) = pci_bus {
                return bus == 0;
            }
            // Fallback when PCI bus is unavailable: exclude standard Intel integrated branding
            lower.contains("uhd")
                || lower.contains("hd graphics")
                || lower.contains("iris")
                || lower.ends_with("arc(tm) graphics")
                || lower.ends_with("arc graphics")
        }
        GpuVendor::Amd => {
            // On AMD Linux sysfs / Windows: APUs carve out small UMA (<= 2 GiB) with huge GTT,
            // while discrete AMD GPUs have dedicated VRAM (>= 3 GiB) or non-APU branding.
            if vram_total_mib > 0 && vram_total_mib < 2500 {
                return true;
            }
            if vram_total_mib >= 3500 {
                // Dedicated VRAM >= 3.5 GiB (unless explicitly an APU with tiny VRAM ratio)
                if gtt_total_mib > 0 && vram_total_mib * 4 < gtt_total_mib && lower.contains("radeon(tm) graphics") {
                    return true;
                }
                return false;
            }
            // Fallback when VRAM couldn't be queried: reject generic APU names
            lower == "amd radeon graphics"
                || lower == "amd radeon(tm) graphics"
                || lower.contains("radeon(tm) graphics")
                || lower.contains("vega ")
                || lower.contains("rembrandt")
                || lower.contains("raphael")
                || lower.contains("phoenix")
                || lower.contains("renoir")
                || lower.contains("cezanne")
                || lower.contains("barcelo")
                || lower.contains("picasso")
                || lower.contains("raven")
        }
        GpuVendor::Other => true,
    }
}

fn detect_gpu(ram_avail_mib: u64, ram_total_mib: u64) -> Option<DedicatedGpu> {
    // macOS exception: always use the macOS GPU over Metal llama.cpp even though it's unified/iGPU
    #[cfg(target_os = "macos")]
    {
        return detect_macos_metal_gpu(ram_avail_mib, ram_total_mib);
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (ram_avail_mib, ram_total_mib);

        // 1. NVIDIA via nvidia-smi (exact free & total VRAM, works on Linux & Windows)
        if let Some(nv) = detect_nvidia_smi() {
            return Some(nv);
        }

        // 2. Vulkan physical device enumeration (vendor-agnostic driver-reported DISCRETE_GPU
        //    for ANY NVIDIA, AMD, or Intel discrete GPU without model-name hardcoding!)
        if let Some(vk) = detect_vulkan_discrete_gpu() {
            return Some(vk);
        }

        // 3. Linux sysfs + PCI bus topology (catches any discrete NVIDIA/AMD/Intel even without vulkaninfo)
        #[cfg(target_os = "linux")]
        if let Some(gpu) = detect_linux_drm_dedicated_gpu() {
            return Some(gpu);
        }

        // 4. Windows CIM + PCI BusNumber + 64-bit VRAM registry fallback
        #[cfg(target_os = "windows")]
        if let Some(gpu) = detect_windows_dedicated_gpu() {
            return Some(gpu);
        }

        None
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_metal_gpu(ram_avail_mib: u64, ram_total_mib: u64) -> Option<DedicatedGpu> {
    let chip_name = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Apple Metal GPU".to_string());

    // macOS Metal unified memory wired limit is ~75% of total RAM; cap usable GPU memory by available RAM
    let metal_max_mib = (ram_total_mib * 3) / 4;
    let metal_avail_mib = ram_avail_mib.min(metal_max_mib);

    Some(DedicatedGpu {
        name: chip_name,
        backend: LocalBackend::Metal,
        vram_total_mib: metal_max_mib,
        vram_avail_mib: metal_avail_mib,
    })
}

fn detect_nvidia_smi() -> Option<DedicatedGpu> {
    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.free,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut best: Option<DedicatedGpu> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0].to_string();
        if is_virtual_gpu_name(&name) {
            continue;
        }
        let free_mib = parts[1].parse::<u64>().unwrap_or(0);
        let total_mib = parts[2].parse::<u64>().unwrap_or(0);
        if total_mib < 1500 {
            continue;
        }
        let cand = DedicatedGpu {
            name,
            backend: LocalBackend::Cuda,
            vram_total_mib: total_mib,
            vram_avail_mib: free_mib,
        };
        if best
            .as_ref()
            .map(|b| cand.vram_avail_mib > b.vram_avail_mib)
            .unwrap_or(true)
        {
            best = Some(cand);
        }
    }
    best
}

/// Uses `vulkaninfo --summary` if present to detect ANY driver-reported discrete GPU
/// (`PHYSICAL_DEVICE_TYPE_DISCRETE_GPU`) from NVIDIA (0x10de), AMD (0x1002), or Intel (0x8086).
fn detect_vulkan_discrete_gpu() -> Option<DedicatedGpu> {
    let out = Command::new("vulkaninfo")
        .arg("--summary")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_vulkaninfo_summary(&text)
}

fn parse_vulkaninfo_summary(text: &str) -> Option<DedicatedGpu> {
    let mut best: Option<DedicatedGpu> = None;

    let mut cur_vendor: Option<GpuVendor> = None;
    let mut cur_is_discrete = false;
    let mut cur_name: Option<String> = None;

    let flush = |vendor: Option<GpuVendor>,
                 is_discrete: bool,
                 name: Option<String>,
                 best: &mut Option<DedicatedGpu>| {
        if !is_discrete {
            return;
        }
        let Some(name) = name else {
            return;
        };
        if is_virtual_gpu_name(&name) {
            return;
        }
        let v = vendor.unwrap_or_else(|| GpuVendor::from_name(&name));
        let Some(backend) = v.discrete_backend() else {
            return;
        };
        // Try to enrich VRAM from Linux sysfs if available
        let (vram_total_mib, vram_avail_mib) = lookup_vram_for_vendor(v);
        let cand = DedicatedGpu {
            name,
            backend,
            vram_total_mib,
            vram_avail_mib,
        };
        // Prefer CUDA over Vulkan if both discrete GPUs exist, otherwise larger VRAM
        let replace = match best {
            None => true,
            Some(prev) => {
                (cand.backend == LocalBackend::Cuda && prev.backend != LocalBackend::Cuda)
                    || cand.vram_total_mib > prev.vram_total_mib
            }
        };
        if replace {
            *best = Some(cand);
        }
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("GPU") && line.ends_with(':') {
            flush(cur_vendor, cur_is_discrete, cur_name.take(), &mut best);
            cur_vendor = None;
            cur_is_discrete = false;
            continue;
        }
        if let Some((_, val)) = line.split_once('=') {
            let key = line.split('=').next().unwrap_or("").trim();
            let val = val.trim();
            match key {
                "vendorID" => cur_vendor = Some(GpuVendor::from_pci_id(val)),
                "deviceType" => {
                    cur_is_discrete = val.contains("PHYSICAL_DEVICE_TYPE_DISCRETE_GPU");
                }
                "deviceName" => cur_name = Some(val.to_string()),
                _ => {}
            }
        }
    }
    flush(cur_vendor, cur_is_discrete, cur_name, &mut best);
    best
}

fn lookup_vram_for_vendor(vendor: GpuVendor) -> (u64, u64) {
    // 1. Linux DRM sysfs matched strictly to `vendor`
    #[cfg(target_os = "linux")]
    if let Some((tot, avail)) = lookup_linux_drm_vram_for_vendor(vendor) {
        if tot > 0 {
            return (tot, if avail > 0 { avail } else { tot.saturating_sub(256) });
        }
    }

    // 2. Vendor-specific CLI fallbacks (AMD `rocm-smi`, Intel `xpu-smi`)
    match vendor {
        GpuVendor::Amd => {
            if let Some((tot, avail)) = detect_amd_rocm_smi_vram() {
                return (tot, avail);
            }
        }
        GpuVendor::Intel => {
            if let Some((tot, avail)) = detect_intel_xpu_smi_vram() {
                return (tot, avail);
            }
        }
        _ => {}
    }

    // 3. Vulkan device-local heap fallback (works across Linux & Windows for AMD/Intel)
    if let Some((tot, avail)) = detect_vulkan_heap_vram_for_vendor(vendor) {
        return (tot, avail);
    }

    (0, 0)
}

#[cfg(target_os = "linux")]
fn lookup_linux_drm_vram_for_vendor(target_vendor: GpuVendor) -> Option<(u64, u64)> {
    let entries = fs::read_dir("/sys/class/drm").ok()?;
    let mut best_tot = 0u64;
    let mut best_avail = 0u64;

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if !fname_str.starts_with("card") || fname_str.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let vendor_hex = fs::read_to_string(dev.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let vendor = GpuVendor::from_pci_id(&vendor_hex);
        if vendor != target_vendor {
            continue;
        }

        let slot = fs::read_link(&dev)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()));
        let pci_bus = slot.as_deref().and_then(parse_pci_bus_number);

        // Skip Intel root-bus iGPUs (bus 0) so we never attribute iGPU info to a discrete GPU
        if vendor == GpuVendor::Intel && pci_bus == Some(0) {
            continue;
        }

        let (tot_bytes, used_bytes) = match vendor {
            GpuVendor::Amd => {
                let tot = fs::read_to_string(dev.join("mem_info_vram_total"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let used = fs::read_to_string(dev.join("mem_info_vram_used"))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                (tot, used)
            }
            GpuVendor::Intel => {
                let tot = fs::read_to_string(dev.join("lmem_total_bytes"))
                    .or_else(|_| fs::read_to_string(dev.join("gt/gt0/lmem_total_bytes")))
                    .or_else(|_| fs::read_to_string(entry.path().join("gt/gt0/lmem_total_bytes")))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                let used = fs::read_to_string(dev.join("lmem_used_bytes"))
                    .or_else(|_| fs::read_to_string(dev.join("gt/gt0/lmem_used_bytes")))
                    .or_else(|_| fs::read_to_string(entry.path().join("gt/gt0/lmem_used_bytes")))
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .unwrap_or(0);
                (tot, used)
            }
            _ => (0, 0),
        };

        let mut tot_mib = tot_bytes / (1024 * 1024);
        if tot_mib == 0 && pci_bus.map(|b| b > 0).unwrap_or(false) {
            tot_mib = largest_pci_bar_mib(&dev.join("resource"));
        }
        // Ignore small carved-out AMD APU UMA regions
        if vendor == GpuVendor::Amd && tot_mib > 0 && tot_mib < 2500 {
            continue;
        }
        let avail_mib = if tot_bytes > 0 {
            tot_bytes.saturating_sub(used_bytes) / (1024 * 1024)
        } else {
            tot_mib.saturating_sub(256)
        };

        if tot_mib > best_tot {
            best_tot = tot_mib;
            best_avail = avail_mib;
        }
    }

    (best_tot > 0).then_some((best_tot, best_avail))
}

/// AMD-specific VRAM fallback via `rocm-smi --showmeminfo vram --json`.
fn detect_amd_rocm_smi_vram() -> Option<(u64, u64)> {
    let out = Command::new("rocm-smi")
        .args(["--showmeminfo", "vram", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_rocm_smi_vram(&String::from_utf8_lossy(&out.stdout))
}

fn parse_rocm_smi_vram(text: &str) -> Option<(u64, u64)> {
    let val: serde_json::Value = serde_json::from_str(text).ok()?;
    let obj = val.as_object()?;
    let mut best_tot = 0u64;
    let mut best_avail = 0u64;

    for (_card, info) in obj {
        let Some(m) = info.as_object() else {
            continue;
        };
        let tot_b = m
            .get("VRAM Total Memory (B)")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| v.as_u64()))
            .unwrap_or(0);
        let used_b = m
            .get("VRAM Total Used Memory (B)")
            .and_then(|v| v.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| v.as_u64()))
            .unwrap_or(0);
        let tot_mib = tot_b / (1024 * 1024);
        if tot_mib >= 2500 && tot_mib > best_tot {
            best_tot = tot_mib;
            best_avail = tot_b.saturating_sub(used_b) / (1024 * 1024);
        }
    }

    (best_tot > 0).then_some((best_tot, best_avail))
}

/// Intel-specific VRAM fallback via `xpu-smi discovery --json`.
fn detect_intel_xpu_smi_vram() -> Option<(u64, u64)> {
    let out = Command::new("xpu-smi")
        .args(["discovery", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_xpu_smi_vram(&String::from_utf8_lossy(&out.stdout))
}

fn parse_xpu_smi_vram(text: &str) -> Option<(u64, u64)> {
    let val: serde_json::Value = serde_json::from_str(text).ok()?;
    let list = val.get("device_list")?.as_array()?;
    let mut best_tot = 0u64;
    let mut best_avail = 0u64;

    for dev in list {
        let tot_bytes = dev
            .get("max_mem_alloc_size_byte")
            .or_else(|| dev.get("memory_physical_size_byte"))
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())))
            .unwrap_or(0);
        let phys_bytes = dev
            .get("memory_physical_size_byte")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())))
            .unwrap_or(tot_bytes);
        let tot_mib = phys_bytes / (1024 * 1024);
        if tot_mib >= 1500 && tot_mib > best_tot {
            best_tot = tot_mib;
            let free_mib = dev
                .get("memory_free_size_byte")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok())))
                .map(|b| b / (1024 * 1024))
                .unwrap_or_else(|| tot_mib.saturating_sub(256));
            best_avail = free_mib;
        }
    }

    (best_tot > 0).then_some((best_tot, best_avail))
}

/// Vendor-agnostic Vulkan heap fallback parsing full `vulkaninfo` output for
/// `MEMORY_HEAP_DEVICE_LOCAL_BIT` on the matching discrete GPU vendor.
fn detect_vulkan_heap_vram_for_vendor(vendor: GpuVendor) -> Option<(u64, u64)> {
    let out = Command::new("vulkaninfo")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_vulkaninfo_heap_vram(&String::from_utf8_lossy(&out.stdout), vendor)
}

fn parse_vulkaninfo_heap_vram(text: &str, target_vendor: GpuVendor) -> Option<(u64, u64)> {
    let mut cur_vendor: Option<GpuVendor> = None;
    let mut cur_is_discrete = false;
    let mut in_heaps = false;
    let mut cur_heap_size_bytes: u64 = 0;
    let mut cur_heap_device_local = false;
    let mut best_for_gpu: u64 = 0;
    let mut best_tot_mib: u64 = 0;

    let flush_heap = |size_b: u64,
                      is_dev_local: bool,
                      vendor: Option<GpuVendor>,
                      is_discrete: bool,
                      best_for_gpu: &mut u64| {
        if is_discrete && vendor == Some(target_vendor) && is_dev_local && size_b > *best_for_gpu {
            *best_for_gpu = size_b;
        }
    };

    let flush_gpu = |best_for_gpu: &mut u64, best_tot_mib: &mut u64| {
        let mib = *best_for_gpu / (1024 * 1024);
        if mib >= 1500 && mib > *best_tot_mib {
            *best_tot_mib = mib;
        }
        *best_for_gpu = 0;
    };

    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("GPU") && line.ends_with(':') {
            flush_heap(
                cur_heap_size_bytes,
                cur_heap_device_local,
                cur_vendor,
                cur_is_discrete,
                &mut best_for_gpu,
            );
            flush_gpu(&mut best_for_gpu, &mut best_tot_mib);
            cur_vendor = None;
            cur_is_discrete = false;
            in_heaps = false;
            cur_heap_size_bytes = 0;
            cur_heap_device_local = false;
            continue;
        }
        if line.starts_with("memoryHeaps:") {
            in_heaps = true;
            continue;
        }
        if in_heaps && line.starts_with("memoryTypes:") {
            flush_heap(
                cur_heap_size_bytes,
                cur_heap_device_local,
                cur_vendor,
                cur_is_discrete,
                &mut best_for_gpu,
            );
            in_heaps = false;
            cur_heap_size_bytes = 0;
            cur_heap_device_local = false;
            continue;
        }
        if in_heaps && line.starts_with("memoryHeaps[") {
            flush_heap(
                cur_heap_size_bytes,
                cur_heap_device_local,
                cur_vendor,
                cur_is_discrete,
                &mut best_for_gpu,
            );
            cur_heap_size_bytes = 0;
            cur_heap_device_local = false;
            continue;
        }
        if in_heaps && line.contains("MEMORY_HEAP_DEVICE_LOCAL_BIT") {
            cur_heap_device_local = true;
            continue;
        }
        if let Some((key, val)) = line.split_once('=') {
            let key = key.trim();
            let val = val.trim();
            match key {
                "vendorID" => cur_vendor = Some(GpuVendor::from_pci_id(val)),
                "deviceType" => {
                    cur_is_discrete = val.contains("PHYSICAL_DEVICE_TYPE_DISCRETE_GPU");
                }
                "size" if in_heaps => {
                    cur_heap_size_bytes = parse_first_u64(val);
                }
                "flags" if in_heaps => {
                    if val.contains("MEMORY_HEAP_DEVICE_LOCAL_BIT") {
                        cur_heap_device_local = true;
                    }
                }
                _ => {}
            }
        }
    }
    flush_heap(
        cur_heap_size_bytes,
        cur_heap_device_local,
        cur_vendor,
        cur_is_discrete,
        &mut best_for_gpu,
    );
    flush_gpu(&mut best_for_gpu, &mut best_tot_mib);

    (best_tot_mib > 0).then_some((best_tot_mib, best_tot_mib.saturating_sub(256)))
}

#[cfg(target_os = "linux")]
fn detect_linux_drm_dedicated_gpu() -> Option<DedicatedGpu> {
    let entries = fs::read_dir("/sys/class/drm").ok()?;
    let mut best: Option<DedicatedGpu> = None;

    for entry in entries.flatten() {
        let fname = entry.file_name();
        let fname_str = fname.to_string_lossy();
        if !fname_str.starts_with("card") || fname_str.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let vendor_hex = fs::read_to_string(dev.join("vendor"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let vendor = GpuVendor::from_pci_id(&vendor_hex);
        let Some(backend) = vendor.discrete_backend() else {
            continue;
        };

        // Resolve PCI slot (e.g. "0000:03:00.0") and parse PCI bus number
        let slot = fs::read_link(&dev)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_string()));
        let pci_bus = slot.as_deref().and_then(parse_pci_bus_number);

        let name = slot
            .as_deref()
            .and_then(lspci_device_name)
            .unwrap_or_else(|| match vendor {
                GpuVendor::Amd => "AMD Radeon GPU".to_string(),
                GpuVendor::Intel => "Intel Discrete GPU".to_string(),
                GpuVendor::Nvidia => "NVIDIA GPU".to_string(),
                GpuVendor::Other => "Discrete GPU".to_string(),
            });

        // Read dedicated VRAM from sysfs when exposed (amdgpu: mem_info_vram_total, xe/i915: lmem_total_bytes)
        let vram_total_bytes = fs::read_to_string(dev.join("mem_info_vram_total"))
            .or_else(|_| fs::read_to_string(dev.join("lmem_total_bytes")))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let vram_used_bytes = fs::read_to_string(dev.join("mem_info_vram_used"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let gtt_total_bytes = fs::read_to_string(dev.join("mem_info_gtt_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);

        let mut vram_total_mib = vram_total_bytes / (1024 * 1024);
        // Fallback: on discrete Intel/AMD PCIe GPUs where driver doesn't expose mem_info_vram_total,
        // inspect PCI BAR2 (resizable/VRAM BAR) in `device/resource`!
        if vram_total_mib == 0 && pci_bus.map(|b| b > 0).unwrap_or(false) {
            vram_total_mib = largest_pci_bar_mib(&dev.join("resource"));
        }

        let vram_avail_mib = if vram_total_bytes > 0 {
            vram_total_bytes.saturating_sub(vram_used_bytes) / (1024 * 1024)
        } else {
            vram_total_mib.saturating_sub(256)
        };
        let gtt_total_mib = gtt_total_bytes / (1024 * 1024);

        if is_likely_igpu(vendor, &name, pci_bus, vram_total_mib, gtt_total_mib) {
            continue;
        }

        let cand = DedicatedGpu {
            name,
            backend,
            vram_total_mib,
            vram_avail_mib: if vram_avail_mib > 0 {
                vram_avail_mib
            } else {
                vram_total_mib
            },
        };
        let replace = match &best {
            None => true,
            Some(prev) => {
                (cand.backend == LocalBackend::Cuda && prev.backend != LocalBackend::Cuda)
                    || cand.vram_total_mib > prev.vram_total_mib
            }
        };
        if replace {
            best = Some(cand);
        }
    }

    best
}

/// Parse PCI bus number from a slot string like `0000:03:00.0` -> `Some(3)`.
pub fn parse_pci_bus_number(slot: &str) -> Option<u32> {
    let mut parts = slot.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    if parts.next().is_some() {
        // Format: domain:bus:dev.fn -> second is bus
        u32::from_str_radix(second, 16).ok()
    } else {
        // Format: bus:dev.fn -> first is bus
        u32::from_str_radix(first, 16).ok()
    }
}

#[cfg(target_os = "linux")]
fn largest_pci_bar_mib(resource_path: &Path) -> u64 {
    let Ok(content) = fs::read_to_string(resource_path) else {
        return 0;
    };
    let mut max_bytes = 0u64;
    for line in content.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let start = u64::from_str_radix(cols[0].trim_start_matches("0x"), 16).unwrap_or(0);
        let end = u64::from_str_radix(cols[1].trim_start_matches("0x"), 16).unwrap_or(0);
        if end > start {
            let size = (end - start).saturating_add(1);
            if size > max_bytes {
                max_bytes = size;
            }
        }
    }
    let mib = max_bytes / (1024 * 1024);
    // Only trust PCI BAR as VRAM size if Resizable BAR / large VRAM aperture (>= 1 GiB)
    if mib >= 1024 { mib } else { 0 }
}

#[cfg(target_os = "linux")]
fn lspci_device_name(slot: &str) -> Option<String> {
    let out = Command::new("lspci")
        .args(["-s", slot])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let first = line.lines().next()?.trim();
    // Strip leading "01:00.0 VGA compatible controller: "
    let after_colon = first.split_once(": ").map(|(_, r)| r).unwrap_or(first);
    Some(after_colon.trim().to_string())
}

#[cfg(target_os = "windows")]
fn detect_windows_dedicated_gpu() -> Option<DedicatedGpu> {
    // Query Win32_VideoController + PCI BusNumber + 64-bit qwMemorySize from Display class registry
    let script = r#"
$memMap = @{}
Get-ItemProperty -Path 'HKLM:\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\0*' -ErrorAction SilentlyContinue | ForEach-Object {
    if ($_.DriverDesc -and $_.'HardwareInformation.qwMemorySize') {
        $memMap[$_.DriverDesc] = [uint64]$_.'HardwareInformation.qwMemorySize'
    }
}
Get-CimInstance Win32_VideoController | ForEach-Object {
    $name = $_.Name
    $pnp = $_.PNPDeviceID
    $bus = -1
    if ($pnp) {
        $prop = Get-PnpDeviceProperty -InstanceId $pnp -KeyName 'DEVPKEY_Device_BusNumber' -ErrorAction SilentlyContinue
        if ($prop -and $null -ne $prop.Data) { $bus = [int]$prop.Data }
    }
    $bytes = if ($memMap.ContainsKey($name)) { $memMap[$name] } else { [uint64]$_.AdapterRAM }
    "$name|$pnp|$bus|$bytes"
}
"#;
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut best: Option<DedicatedGpu> = None;
    for line in text.lines() {
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 4 {
            continue;
        }
        let name = parts[0].trim().to_string();
        if name.is_empty() {
            continue;
        }
        let pnp = parts[1].to_ascii_uppercase();
        let vendor = if pnp.contains("VEN_10DE") {
            GpuVendor::Nvidia
        } else if pnp.contains("VEN_1002") {
            GpuVendor::Amd
        } else if pnp.contains("VEN_8086") {
            GpuVendor::Intel
        } else {
            GpuVendor::from_name(&name)
        };
        let Some(backend) = vendor.discrete_backend() else {
            continue;
        };
        let pci_bus = parts[2]
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|&b| b >= 0)
            .map(|b| b as u32);
        let ram_bytes = parts[3].trim().parse::<u64>().unwrap_or(0);
        let vram_mib = ram_bytes / (1024 * 1024);

        if is_likely_igpu(vendor, &name, pci_bus, vram_mib, 0) {
            continue;
        }

        let cand = DedicatedGpu {
            name,
            backend,
            vram_total_mib: vram_mib,
            vram_avail_mib: vram_mib.saturating_sub(256),
        };
        let replace = match &best {
            None => true,
            Some(prev) => {
                (cand.backend == LocalBackend::Cuda && prev.backend != LocalBackend::Cuda)
                    || cand.vram_total_mib > prev.vram_total_mib
            }
        };
        if replace {
            best = Some(cand);
        }
    }
    best
}

pub fn detect_ram_mib() -> (u64, u64) {
    #[cfg(target_os = "linux")]
    {
        if let Ok(content) = fs::read_to_string("/proc/meminfo") {
            let mut total_kib = 0u64;
            let mut avail_kib = 0u64;
            let mut free_kib = 0u64;
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("MemTotal:") {
                    total_kib = parse_first_u64(rest);
                } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                    avail_kib = parse_first_u64(rest);
                } else if let Some(rest) = line.strip_prefix("MemFree:") {
                    free_kib = parse_first_u64(rest);
                }
            }
            if avail_kib == 0 {
                avail_kib = free_kib;
            }
            return (avail_kib / 1024, total_kib / 1024);
        }
    }

    #[cfg(target_os = "macos")]
    {
        let total_bytes = Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .map(|o| parse_first_u64(&String::from_utf8_lossy(&o.stdout)))
            .unwrap_or(0);
        let total_mib = total_bytes / (1024 * 1024);
        let avail_mib = Command::new("vm_stat")
            .output()
            .ok()
            .map(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                let mut page_size = 16384u64;
                let mut pages = 0u64;
                for line in text.lines() {
                    if line.contains("page size of") {
                        if let Some(idx) = line.find("page size of") {
                            let ps = parse_first_u64(&line[idx + 12..]);
                            if ps > 0 {
                                page_size = ps;
                            }
                        }
                    } else if line.starts_with("Pages free:")
                        || line.starts_with("Pages inactive:")
                        || line.starts_with("Pages speculative:")
                    {
                        if let Some((_, rhs)) = line.split_once(':') {
                            pages += parse_first_u64(rhs);
                        }
                    }
                }
                (pages * page_size) / (1024 * 1024)
            })
            .unwrap_or(total_mib / 2);
        return (avail_mib, total_mib);
    }

    #[cfg(target_os = "windows")]
    {
        let script = r#"$os = Get-CimInstance Win32_OperatingSystem; "$($os.FreePhysicalMemory)|$($os.TotalVisibleMemorySize)""#;
        if let Ok(out) = Command::new("powershell")
            .args(["-NoProfile", "-Command", script])
            .output()
        {
            let s = String::from_utf8_lossy(&out.stdout);
            if let Some((a, t)) = s.trim().split_once('|') {
                let avail_kib = a.trim().parse::<u64>().unwrap_or(0);
                let total_kib = t.trim().parse::<u64>().unwrap_or(0);
                return (avail_kib / 1024, total_kib / 1024);
            }
        }
    }

    (0, 0)
}

fn parse_first_u64(s: &str) -> u64 {
    s.split(|c: char| !c.is_ascii_digit())
        .find(|tok| !tok.is_empty())
        .and_then(|tok| tok.parse::<u64>().ok())
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub enum LocalSetupEvent {
    Progress {
        phase: String,
        downloaded: u64,
        total: Option<u64>,
        speed_bps: f64,
    },
    LlamaInstalled {
        backend: LocalBackend,
        install_dir: PathBuf,
    },
    ModelDownloaded {
        model_id: String,
        model_path: PathBuf,
    },
    Error(String),
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Find `llama-server` (or `llama-server.exe`) inside an install directory (up to depth 3).
pub fn find_llama_server(install_dir: &Path) -> Option<PathBuf> {
    let target = if cfg!(target_os = "windows") {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    find_binary_recursive(install_dir, target, 3)
}

fn find_binary_recursive(dir: &Path, target: &str, depth: usize) -> Option<PathBuf> {
    let direct = dir.join(target);
    if direct.is_file() {
        return Some(direct);
    }
    if depth == 0 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_binary_recursive(&p, target, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

fn pick_llama_assets<'a>(
    assets: &'a [GhAsset],
    os: &str,
    arch: &str,
    backend: LocalBackend,
) -> Result<Vec<&'a GhAsset>, String> {
    let find_name = |pred: &dyn Fn(&str) -> bool| -> Option<&'a GhAsset> {
        assets.iter().find(|a| pred(&a.name))
    };

    match (os, arch, backend) {
        ("linux", "x86_64", LocalBackend::Cuda) => {
            let main = find_name(&|n| {
                n.starts_with("llama-")
                    && n.contains("bin-ubuntu-cuda-12.")
                    && n.ends_with("-x64.tar.gz")
            })
            .or_else(|| {
                find_name(&|n| {
                    n.starts_with("llama-")
                        && n.contains("bin-ubuntu-cuda-")
                        && n.ends_with("-x64.tar.gz")
                })
            })
            .ok_or_else(|| "No Linux x86_64 CUDA llama.cpp release asset found.".to_string())?;

            let mut list = vec![main];
            if let Some(cuda_ver) = extract_cuda_ver(&main.name) {
                if let Some(rt) = find_name(&|n| {
                    n.starts_with("cudart-llama-")
                        && n.contains(&format!("bin-ubuntu-cuda-{cuda_ver}"))
                        && n.ends_with("-x64.tar.gz")
                }) {
                    list.push(rt);
                }
            }
            Ok(list)
        }
        ("linux", "x86_64", LocalBackend::Vulkan) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-ubuntu-vulkan-x64.tar.gz")
            })
            .ok_or_else(|| "No Linux x86_64 Vulkan llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("linux", "x86_64", LocalBackend::Cpu) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-ubuntu-x64.tar.gz")
            })
            .ok_or_else(|| "No Linux x86_64 CPU llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("linux", "aarch64", LocalBackend::Cuda) => {
            let main = find_name(&|n| {
                n.starts_with("llama-")
                    && n.contains("bin-ubuntu-cuda-")
                    && n.ends_with("-arm64.tar.gz")
            })
            .ok_or_else(|| "No Linux ARM64 CUDA llama.cpp release asset found.".to_string())?;
            let mut list = vec![main];
            if let Some(cuda_ver) = extract_cuda_ver(&main.name) {
                if let Some(rt) = find_name(&|n| {
                    n.starts_with("cudart-llama-")
                        && n.contains(&format!("bin-ubuntu-cuda-{cuda_ver}"))
                        && n.ends_with("-arm64.tar.gz")
                }) {
                    list.push(rt);
                }
            }
            Ok(list)
        }
        ("linux", "aarch64", LocalBackend::Vulkan) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-ubuntu-vulkan-arm64.tar.gz")
            })
            .ok_or_else(|| "No Linux ARM64 Vulkan llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("linux", "aarch64", LocalBackend::Cpu) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-ubuntu-arm64.tar.gz")
            })
            .ok_or_else(|| "No Linux ARM64 CPU llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("windows", "x86_64", LocalBackend::Cuda) => {
            let main = find_name(&|n| {
                n.starts_with("llama-")
                    && n.contains("bin-win-cuda-12.")
                    && n.ends_with("-x64.zip")
            })
            .or_else(|| {
                find_name(&|n| {
                    n.starts_with("llama-")
                        && n.contains("bin-win-cuda-")
                        && n.ends_with("-x64.zip")
                })
            })
            .ok_or_else(|| "No Windows x64 CUDA llama.cpp release asset found.".to_string())?;
            let mut list = vec![main];
            if let Some(cuda_ver) = extract_cuda_ver(&main.name) {
                if let Some(rt) = find_name(&|n| {
                    n.starts_with("cudart-llama-")
                        && n.contains(&format!("cuda-{cuda_ver}"))
                        && n.ends_with("-x64.zip")
                }) {
                    list.push(rt);
                }
            }
            Ok(list)
        }
        ("windows", "x86_64", LocalBackend::Vulkan) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-win-vulkan-x64.zip")
            })
            .ok_or_else(|| "No Windows x64 Vulkan llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("windows", "x86_64", LocalBackend::Cpu) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-win-cpu-x64.zip")
            })
            .ok_or_else(|| "No Windows x64 CPU llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("macos", "aarch64", LocalBackend::Metal | LocalBackend::Cpu) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-macos-arm64.tar.gz")
            })
            .ok_or_else(|| "No macOS ARM64 Metal llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        ("macos", "x86_64", LocalBackend::Metal | LocalBackend::Cpu) => {
            let main = find_name(&|n| {
                n.starts_with("llama-") && n.ends_with("bin-macos-x64.tar.gz")
            })
            .ok_or_else(|| "No macOS x64 Metal llama.cpp release asset found.".to_string())?;
            Ok(vec![main])
        }
        _ => Err(format!(
            "No prebuilt llama.cpp binary for {os}/{arch} ({})",
            backend.display()
        )),
    }
}

fn extract_cuda_ver(asset_name: &str) -> Option<&str> {
    let idx = asset_name.find("cuda-")?;
    let rest = &asset_name[idx + 5..];
    let end = rest.find('-')?;
    Some(&rest[..end])
}

/// Download and extract the latest `b*` `ggml-org/llama.cpp` release for `backend` into `install_dir`.
pub async fn install_llama_cpp(
    client: reqwest::Client,
    backend: LocalBackend,
    install_dir: PathBuf,
    tx: mpsc::UnboundedSender<LocalSetupEvent>,
) {
    let res = install_llama_cpp_inner(client, backend, &install_dir, &tx).await;
    match res {
        Ok(_server_bin) => {
            let _ = tx.send(LocalSetupEvent::LlamaInstalled {
                backend,
                install_dir,
            });
        }
        Err(err) => {
            let _ = tx.send(LocalSetupEvent::Error(err));
        }
    }
}

async fn install_llama_cpp_inner(
    client: reqwest::Client,
    backend: LocalBackend,
    install_dir: &Path,
    tx: &mpsc::UnboundedSender<LocalSetupEvent>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(install_dir)
        .map_err(|e| format!("Failed to create {}: {e}", install_dir.display()))?;

    let _ = tx.send(LocalSetupEvent::Progress {
        phase: format!("Fetching latest llama.cpp ({}) release...", backend.display()),
        downloaded: 0,
        total: None,
        speed_bps: 0.0,
    });

    // IMPORTANT: Do NOT use /releases/latest because ggml-org/llama.cpp sometimes tags
    // non-binary releases (like v1.2.0 with 0 assets). Pick the newest `b*` release with assets.
    let resp = client
        .get("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=10")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("GitHub API error: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Failed to query llama.cpp releases (HTTP {})",
            resp.status().as_u16()
        ));
    }

    let releases: Vec<GhRelease> = resp
        .json()
        .await
        .map_err(|e| format!("Failed to parse llama.cpp releases: {e}"))?;

    let release = releases
        .iter()
        .find(|r| !r.draft && r.tag_name.starts_with('b') && !r.assets.is_empty())
        .ok_or_else(|| "Could not find a llama.cpp binary release on GitHub.".to_string())?;

    let assets = pick_llama_assets(
        &release.assets,
        std::env::consts::OS,
        std::env::consts::ARCH,
        backend,
    )?;

    let total_all: u64 = assets.iter().map(|a| a.size).sum();
    let mut completed_before: u64 = 0;

    for (idx, asset) in assets.iter().enumerate() {
        let archive_path = install_dir.join(format!(".tmp_{}", asset.name));
        let phase = format!(
            "Downloading {} ({}/{}) [{}]",
            asset.name,
            idx + 1,
            assets.len(),
            release.tag_name
        );

        download_file_with_progress(
            &client,
            &asset.browser_download_url,
            &archive_path,
            &phase,
            completed_before,
            if total_all > 0 { Some(total_all) } else { None },
            tx,
        )
        .await?;

        completed_before = completed_before.saturating_add(asset.size);

        let _ = tx.send(LocalSetupEvent::Progress {
            phase: format!("Extracting {}...", asset.name),
            downloaded: completed_before,
            total: if total_all > 0 { Some(total_all) } else { None },
            speed_bps: 0.0,
        });

        extract_archive(&archive_path, install_dir)?;
        let _ = fs::remove_file(&archive_path);
    }

    let server_bin = find_llama_server(install_dir).ok_or_else(|| {
        format!(
            "Extracted llama.cpp into {}, but llama-server executable was not found.",
            install_dir.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&server_bin, fs::Permissions::from_mode(0o755));
    }

    Ok(server_bin)
}

fn extract_archive(archive: &Path, dest: &Path) -> Result<(), String> {
    let name = archive
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let out = Command::new("tar")
            .args([
                "-xzf",
                &archive.to_string_lossy(),
                "-C",
                &dest.to_string_lossy(),
            ])
            .output()
            .map_err(|e| format!("Failed to run tar: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "tar extraction failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        return Ok(());
    }

    if name.ends_with(".zip") {
        let tar_try = Command::new("tar")
            .args([
                "-xf",
                &archive.to_string_lossy(),
                "-C",
                &dest.to_string_lossy(),
            ])
            .output();
        if let Ok(out) = tar_try {
            if out.status.success() {
                return Ok(());
            }
        }

        #[cfg(target_os = "windows")]
        {
            let ps_cmd = format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                archive.display().to_string().replace('\'', "''"),
                dest.display().to_string().replace('\'', "''")
            );
            let out = Command::new("powershell")
                .args(["-NoProfile", "-Command", &ps_cmd])
                .output()
                .map_err(|e| format!("Failed to extract zip: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "zip extraction failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            return Ok(());
        }

        #[cfg(not(target_os = "windows"))]
        {
            let out = Command::new("unzip")
                .args([
                    "-o",
                    &archive.to_string_lossy(),
                    "-d",
                    &dest.to_string_lossy(),
                ])
                .output()
                .map_err(|e| format!("Failed to run unzip: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "unzip failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            return Ok(());
        }
    }

    Err(format!("Unsupported archive format: {}", archive.display()))
}

/// Download a GGUF model with live progress reporting to `models_dir`.
pub async fn download_local_model(
    client: reqwest::Client,
    spec: &'static LocalModelSpec,
    models_dir: PathBuf,
    tx: mpsc::UnboundedSender<LocalSetupEvent>,
) {
    match download_local_model_inner(client, spec, &models_dir, &tx).await {
        Ok(model_path) => {
            let _ = tx.send(LocalSetupEvent::ModelDownloaded {
                model_id: spec.id.to_string(),
                model_path,
            });
        }
        Err(err) => {
            let _ = tx.send(LocalSetupEvent::Error(err));
        }
    }
}

async fn download_local_model_inner(
    client: reqwest::Client,
    spec: &'static LocalModelSpec,
    models_dir: &Path,
    tx: &mpsc::UnboundedSender<LocalSetupEvent>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(models_dir)
        .map_err(|e| format!("Failed to create {}: {e}", models_dir.display()))?;

    let final_path = models_dir.join(spec.filename);
    if let Ok(meta) = fs::metadata(&final_path) {
        let diff = meta.len().abs_diff(spec.size_bytes);
        if meta.is_file() && diff <= (spec.size_bytes / 100).max(1024 * 1024) {
            return Ok(final_path);
        }
    }

    let part_path = models_dir.join(format!("{}.part", spec.filename));
    let url = spec.download_url();
    let phase = format!("Downloading {} (Q4_K_M)...", spec.display);

    download_file_with_progress(
        &client,
        &url,
        &part_path,
        &phase,
        0,
        Some(spec.size_bytes),
        tx,
    )
    .await?;

    fs::rename(&part_path, &final_path).map_err(|e| {
        let _ = fs::remove_file(&part_path);
        format!("Failed to finalize model file: {e}")
    })?;

    Ok(final_path)
}

async fn download_file_with_progress(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    phase: &str,
    offset_bytes: u64,
    total_override: Option<u64>,
    tx: &mpsc::UnboundedSender<LocalSetupEvent>,
) -> Result<(), String> {
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Download failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Download returned HTTP {} for {url}",
            resp.status().as_u16()
        ));
    }

    let total = total_override.or_else(|| resp.content_length().map(|n| offset_bytes + n));
    let mut file = File::create(dest)
        .map_err(|e| format!("Failed to create {}: {e}", dest.display()))?;

    let mut stream = resp.bytes_stream();
    let mut downloaded_this = 0u64;
    let started = Instant::now();
    let mut last_report = Instant::now() - Duration::from_secs(1);

    let _ = tx.send(LocalSetupEvent::Progress {
        phase: phase.to_string(),
        downloaded: offset_bytes,
        total,
        speed_bps: 0.0,
    });

    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => {
                let _ = fs::remove_file(dest);
                return Err(format!("Download interrupted: {e}"));
            }
        };
        if let Err(e) = file.write_all(&bytes) {
            let _ = fs::remove_file(dest);
            return Err(format!("Disk write error: {e}"));
        }
        downloaded_this = downloaded_this.saturating_add(bytes.len() as u64);

        if last_report.elapsed() >= Duration::from_millis(120) {
            let elapsed = started.elapsed().as_secs_f64().max(0.05);
            let _ = tx.send(LocalSetupEvent::Progress {
                phase: phase.to_string(),
                downloaded: offset_bytes.saturating_add(downloaded_this),
                total,
                speed_bps: downloaded_this as f64 / elapsed,
            });
            last_report = Instant::now();
        }
    }

    let _ = file.flush();
    let elapsed = started.elapsed().as_secs_f64().max(0.05);
    let _ = tx.send(LocalSetupEvent::Progress {
        phase: phase.to_string(),
        downloaded: offset_bytes.saturating_add(downloaded_this),
        total,
        speed_bps: downloaded_this as f64 / elapsed,
    });
    Ok(())
}

/// Manages the local `llama-server` child process with 60s idle auto-unload and
/// guaranteed cleanup even on crash or abnormal termination.
pub struct LlamaServerManager {
    child: Option<Child>,
    pub port: Option<u16>,
    pub loaded_model_path: Option<PathBuf>,
    pub loaded_backend: Option<LocalBackend>,
    pub ready: bool,
    last_used: Instant,
}

impl Default for LlamaServerManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LlamaServerManager {
    pub fn new() -> Self {
        Self {
            child: None,
            port: None,
            loaded_model_path: None,
            loaded_backend: None,
            ready: false,
            last_used: Instant::now(),
        }
    }

    pub fn is_running(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    self.clear_dead();
                    return false;
                }
            }
        }
        false
    }

    pub fn touch(&mut self) {
        self.last_used = Instant::now();
    }

    pub fn should_idle_unload(&mut self, is_busy: bool) -> bool {
        if is_busy || !self.is_running() {
            return false;
        }
        self.last_used.elapsed() >= LOCAL_IDLE_TIMEOUT
    }

    pub fn matches(&mut self, model_path: &Path, backend: LocalBackend) -> bool {
        self.is_running()
            && self.ready
            && self.loaded_model_path.as_deref() == Some(model_path)
            && self.loaded_backend == Some(backend)
    }

    /// Spawn `llama-server` for `model_path` using `server_bin` and `backend`.
    /// Returns the bound localhost port to poll `/health` on.
    pub fn spawn(
        &mut self,
        server_bin: &Path,
        install_dir: &Path,
        model_path: &Path,
        backend: LocalBackend,
    ) -> Result<u16, String> {
        self.unload();

        if !server_bin.is_file() {
            return Err(format!(
                "llama-server binary not found at {}",
                server_bin.display()
            ));
        }
        if !model_path.is_file() {
            return Err(format!(
                "Local model file not found at {}",
                model_path.display()
            ));
        }

        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| format!("Failed to allocate local port: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("Failed to read local port: {e}"))?
            .port();
        drop(listener);

        let mut cmd = tokio::process::Command::new(server_bin);
        let ngl = if backend.is_gpu() { "99" } else { "0" };
        cmd.args([
            "-m",
            &model_path.to_string_lossy(),
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
            "-c",
            &LOCAL_CONTEXT_SIZE.to_string(),
            "-ctk",
            "q8_0",
            "-ctv",
            "q8_0",
            "-fa",
            "on",
            "-ngl",
            ngl,
            "--jinja",
            "--reasoning-format",
            "auto",
        ]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);

        #[cfg(target_os = "linux")]
        {
            let mut lib_dirs = collect_lib_dirs(server_bin, install_dir);
            if let Ok(existing) = std::env::var("LD_LIBRARY_PATH") {
                if !existing.is_empty() {
                    lib_dirs.push(existing);
                }
            }
            cmd.env("LD_LIBRARY_PATH", lib_dirs.join(":"));
        }

        #[cfg(target_os = "macos")]
        {
            let mut lib_dirs = collect_lib_dirs(server_bin, install_dir);
            if let Ok(existing) = std::env::var("DYLD_LIBRARY_PATH") {
                if !existing.is_empty() {
                    lib_dirs.push(existing);
                }
            }
            cmd.env("DYLD_LIBRARY_PATH", lib_dirs.join(":"));
        }

        #[cfg(target_os = "windows")]
        {
            let mut lib_dirs = collect_lib_dirs(server_bin, install_dir);
            if let Ok(existing) = std::env::var("PATH") {
                if !existing.is_empty() {
                    lib_dirs.push(existing);
                }
            }
            cmd.env("PATH", lib_dirs.join(";"));
        }

        #[cfg(target_os = "linux")]
        unsafe {
            const PR_SET_PDEATHSIG: i32 = 1;
            const SIGKILL: usize = 9;
            unsafe extern "C" {
                fn prctl(
                    option: i32,
                    arg2: usize,
                    arg3: usize,
                    arg4: usize,
                    arg5: usize,
                ) -> i32;
            }
            cmd.pre_exec(|| {
                prctl(PR_SET_PDEATHSIG, SIGKILL, 0, 0, 0);
                Ok(())
            });
        }

        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start llama-server: {e}"))?;

        if let Some(pid) = child.id() {
            ACTIVE_LLAMA_PID.store(pid, Ordering::SeqCst);
        }

        self.child = Some(child);
        self.port = Some(port);
        self.loaded_model_path = Some(model_path.to_path_buf());
        self.loaded_backend = Some(backend);
        self.ready = false;
        self.last_used = Instant::now();
        Ok(port)
    }

    pub fn mark_ready(&mut self) {
        self.ready = true;
        self.last_used = Instant::now();
    }

    /// Cleanly stop `llama-server` and release VRAM/RAM immediately.
    pub fn unload(&mut self) {
        if let Some(mut child) = self.child.take() {
            // If already exited, just clear state without signalling any possibly-reused PID
            if matches!(child.try_wait(), Ok(Some(_))) {
                self.clear_dead();
                return;
            }

            #[cfg(unix)]
            {
                if let Some(pid) = child.id() {
                    send_unix_signal(pid, 15); // SIGTERM first for graceful VRAM release
                }
                let mut exited = false;
                for _ in 0..40 {
                    if matches!(child.try_wait(), Ok(Some(_))) {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if !exited {
                    let _ = child.start_kill(); // SIGKILL fallback only if still running
                    let _ = child.try_wait();
                }
            }

            #[cfg(windows)]
            {
                let _ = child.start_kill();
                let _ = child.try_wait();
            }
        }
        self.clear_dead();
    }

    fn clear_dead(&mut self) {
        ACTIVE_LLAMA_PID.store(0, Ordering::SeqCst);
        self.child = None;
        self.port = None;
        self.loaded_model_path = None;
        self.loaded_backend = None;
        self.ready = false;
    }
}

impl Drop for LlamaServerManager {
    fn drop(&mut self) {
        self.unload();
    }
}

/// Emergency cleanup called from panic hook or exit handler so `llama-server` never leaks.
pub fn emergency_kill_llama_server() {
    let pid = ACTIVE_LLAMA_PID.swap(0, Ordering::SeqCst);
    if pid > 0 {
        force_kill_pid(pid);
    }
}

#[cfg(unix)]
fn send_unix_signal(pid: u32, sig: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    unsafe {
        let _ = kill(pid as i32, sig);
    }
}

fn force_kill_pid(pid: u32) {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        unsafe {
            let _ = kill(pid as i32, 15);
            for _ in 0..10 {
                if kill(pid as i32, 0) != 0 {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            if kill(pid as i32, 0) == 0 {
                let _ = kill(pid as i32, 9);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Collect `server_bin`'s directory, `install_dir`, and subdirectories of `install_dir`
/// (up to depth 2) so sibling runtime folders like `cudart-*` are always found.
pub fn collect_lib_dirs(server_bin: &Path, install_dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push_unique = |p: &Path| {
        let s = p.to_string_lossy().to_string();
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };
    if let Some(parent) = server_bin.parent() {
        push_unique(parent);
    }
    push_unique(install_dir);
    collect_subdirs(install_dir, 2, &mut push_unique);
    out
}

fn collect_subdirs(dir: &Path, depth: usize, push: &mut impl FnMut(&Path)) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            push(&p);
            collect_subdirs(&p, depth - 1, push);
        }
    }
}

/// Wait for `llama-server` on `127.0.0.1:<port>/health` to return HTTP 200 OK.
pub async fn wait_for_server_health(
    client: reqwest::Client,
    port: u16,
    timeout: Duration,
) -> Result<(), String> {
    let url = format!("http://127.0.0.1:{port}/health");
    let deadline = Instant::now() + timeout;

    loop {
        if let Ok(resp) = client
            .get(&url)
            .timeout(Duration::from_secs(2))
            .send()
            .await
        {
            if resp.status().is_success() {
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(
                "Timed out waiting for local llama-server to finish loading model.".to_string(),
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.0} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generic_vendor_and_pci_bus_detection_works_for_any_model() {
        // Intel iGPU is always on PCI bus 0 -> excluded
        assert!(is_likely_igpu(
            GpuVendor::Intel,
            "Intel Corporation Meteor Lake-P [Intel Arc Graphics]",
            Some(0),
            0,
            0
        ));
        // ANY discrete Intel GPU (Arc A/B, Flex, Max, or unannounced future C/D-series) sits on PCI bus > 0 -> accepted!
        assert!(!is_likely_igpu(
            GpuVendor::Intel,
            "Intel Corporation Future Unannounced GPU",
            Some(3),
            12288,
            0
        ));

        // AMD APU has small carved-out UMA (512 MiB - 2 GiB) -> excluded
        assert!(is_likely_igpu(
            GpuVendor::Amd,
            "AMD Radeon Graphics",
            Some(12),
            512,
            16384
        ));
        // ANY discrete AMD GPU has real dedicated VRAM (>= 3.5 GiB) -> accepted regardless of model name!
        assert!(!is_likely_igpu(
            GpuVendor::Amd,
            "AMD Future UDNA Accelerator",
            Some(3),
            16384,
            16384
        ));

        // Virtual adapter -> excluded
        assert!(is_likely_igpu(
            GpuVendor::Other,
            "llvmpipe (LLVM 17)",
            None,
            0,
            0
        ));
    }

    #[test]
    fn vulkaninfo_summary_recognizes_any_discrete_intel_or_amd_gpu() {
        let sample = r#"
GPU0:
    vendorID = 0x8086
    deviceType = PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU
    deviceName = Intel(R) UHD Graphics 770
GPU1:
    vendorID = 0x8086
    deviceType = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
    deviceName = Intel(R) Future Discrete GPU
"#;
        let gpu = parse_vulkaninfo_summary(sample).expect("should detect discrete Intel GPU");
        assert_eq!(gpu.backend, LocalBackend::Vulkan);
        assert_eq!(gpu.name, "Intel(R) Future Discrete GPU");

        let amd_sample = r#"
GPU0:
    vendorID = 0x1002
    deviceType = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
    deviceName = AMD Unannounced Discrete Card
"#;
        let gpu2 = parse_vulkaninfo_summary(amd_sample).expect("should detect discrete AMD GPU");
        assert_eq!(gpu2.backend, LocalBackend::Vulkan);
        assert_eq!(gpu2.name, "AMD Unannounced Discrete Card");
    }

    #[test]
    fn model_recommendation_respects_64k_q8_kv_and_1gib_headroom() {
        assert_eq!(
            recommend_model(12 * 1024).map(|m| m.id),
            Some("nanbeige-4.3-3b")
        );
        assert_eq!(
            recommend_model(8 * 1024).map(|m| m.id),
            Some("spark-x2.6-4b")
        );
        assert_eq!(recommend_model(4 * 1024).map(|m| m.id), Some("lfm3-1.7b"));
        assert_eq!(recommend_model(2 * 1024).map(|m| m.id), None);
    }

    #[test]
    fn model_kv_cache_and_headroom_math() {
        let nb = find_local_model("nanbeige-4.3-3b").unwrap();
        assert!((nb.kv_cache_64k_q8_gib - 5.84).abs() < 0.01);
        assert!(nb.min_avail_gib() >= nb.total_runtime_gib() + 1.0 - 1e-6);

        let sp = find_local_model("spark-x2.6-4b").unwrap();
        assert!(sp.supports_effort());
        assert_eq!(sp.effort, LocalEffortSupport::NativeEffort);

        let lf = find_local_model("lfm3-1.7b").unwrap();
        assert!(!lf.supports_effort());
    }

    #[test]
    fn unknown_gpu_vram_does_not_fallback_to_system_ram() {
        let hw = HardwareInfo {
            dedicated_gpu: Some(DedicatedGpu {
                name: "AMD Discrete GPU".to_string(),
                backend: LocalBackend::Vulkan,
                vram_total_mib: 0,
                vram_avail_mib: 0,
            }),
            ram_total_mib: 32 * 1024,
            ram_avail_mib: 24 * 1024,
        };
        assert_eq!(hw.memory_for_backend_mib(LocalBackend::Vulkan), 0);
        assert_eq!(hw.memory_for_backend_mib(LocalBackend::Cpu), 24 * 1024);
        assert!(hw.summary_line().contains("VRAM unknown"));
    }

    #[test]
    fn vendor_specific_vram_parsers_work() {
        let rocm = r#"{ "card0": { "VRAM Total Memory (B)": "17163091968", "VRAM Total Used Memory (B)": "1073741824" } }"#;
        let (tot, avail) = parse_rocm_smi_vram(rocm).expect("rocm-smi VRAM");
        assert!(tot > 16000 && avail > 14000 && avail < tot);

        let xpu = r#"{ "device_list": [ { "memory_physical_size_byte": 12884901888, "memory_free_size_byte": 11811160064 } ] }"#;
        let (tot, avail) = parse_xpu_smi_vram(xpu).expect("xpu-smi VRAM");
        assert_eq!(tot, 12288);
        assert_eq!(avail, 11264);

        let vk = r#"
GPU0:
    vendorID = 0x1002
    deviceType = PHYSICAL_DEVICE_TYPE_DISCRETE_GPU
    memoryHeaps: count = 2
        memoryHeaps[0]:
            size = 8589934592 (0x200000000) (8.00 GiB)
            flags = count = 1
                MEMORY_HEAP_DEVICE_LOCAL_BIT
        memoryHeaps[1]:
            size = 16777216000 (15.62 GiB)
            flags = count = 0
    memoryTypes: count = 4
"#;
        let (tot, _) =
            parse_vulkaninfo_heap_vram(vk, GpuVendor::Amd).expect("vulkaninfo heap VRAM");
        assert_eq!(tot, 8192);
        assert!(parse_vulkaninfo_heap_vram(vk, GpuVendor::Intel).is_none());
    }

    #[test]
    fn collect_lib_dirs_includes_sibling_cudart_subdir() {
        let base = std::env::temp_dir().join(format!("pluto_libdirs_{}", std::process::id()));
        let bin_dir = base.join("llama-b13710");
        let cudart_dir = base.join("cudart-llama-b13710-bin-ubuntu-cuda-12.8-x64");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&cudart_dir).unwrap();
        let server_bin = bin_dir.join("llama-server");
        fs::write(&server_bin, b"").unwrap();

        let dirs = collect_lib_dirs(&server_bin, &base);
        assert!(dirs.contains(&bin_dir.to_string_lossy().to_string()));
        assert!(dirs.contains(&base.to_string_lossy().to_string()));
        assert!(dirs.contains(&cudart_dir.to_string_lossy().to_string()));

        let _ = fs::remove_dir_all(&base);
    }
}
