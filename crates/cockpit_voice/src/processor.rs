use std::fmt;

/// What the speech model may run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Processor {
    Cpu,
    /// A dedicated GPU, through Vulkan, when the computer has one, and the CPU otherwise.
    /// Integrated graphics are left out: on a laptop they may be slower than its CPU, and no
    /// bench has measured them yet (docs/voice/investigation.md, "Open questions").
    #[default]
    Gpu,
}

/// Whether this build has the GPU's module: the `gpu` feature.
pub const fn gpu_built() -> bool {
    cfg!(feature = "gpu")
}

/// Where the speech model runs, once loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Runs {
    /// On the CPU, as asked.
    Cpu,
    /// On a dedicated GPU, by the name its driver gives.
    Gpu(String),
    /// On the CPU, though the GPU was asked for.
    CpuInstead(NoGpu),
}

/// Why the speech model runs on the CPU though the GPU was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoGpu {
    /// This build has no GPU module.
    NotBuilt,
    /// No dedicated GPU has a Vulkan driver here.
    NoneFound,
    /// The first recording of this run of the app asked for the CPU, so the GPU's driver was
    /// left out, and it loads only at the app's next start.
    Restart,
    /// The model failed to load or to run on this GPU, by its name.
    Failed { gpu: String, error: String },
}

impl fmt::Display for Runs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cpu => f.write_str("on the CPU"),
            Self::Gpu(name) => write!(f, "on {name}"),
            Self::CpuInstead(why) => write!(f, "on the CPU, since {why}"),
        }
    }
}

impl fmt::Display for NoGpu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotBuilt => f.write_str("this build has no GPU support"),
            Self::NoneFound => f.write_str("no dedicated GPU was found"),
            Self::Restart => f.write_str("the GPU needs a restart of the app"),
            Self::Failed { gpu, error } => write!(f, "{gpu} failed: {error}"),
        }
    }
}
