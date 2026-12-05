//! Model inventory, admission, residency, and fail-closed dispatch.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::manifest::{ModelManifest, RuntimeKind};
use crate::protocol::{
    Health, ModelSummary, Request, RequestEnvelope, Response, ResponseEnvelope, ResultBody,
};
use crate::worker::{ProcessWorker, Worker};
use crate::{Error, Result};

/// Floor of the default resident-memory budget for `NativeCpu` model packs
/// (4 GiB). [`Broker::discover`] raises it to the largest installed
/// `NativeCpu` pack, so every installed pack can run, if need be alone.
pub const DEFAULT_CPU_RAM_BUDGET: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
struct InstalledModel {
    root: PathBuf,
    manifest: ModelManifest,
}

struct ResidentModel {
    worker: Box<dyn Worker>,
    last_used: u64,
}

/// Local inference broker with separate GPU VRAM and CPU RAM residency budgets.
pub struct Broker {
    health: Health,
    vram_budget: u64,
    cpu_ram_budget: u64,
    installed: HashMap<String, InstalledModel>,
    resident: HashMap<String, ResidentModel>,
    clock: u64,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Broker")
            .field("health", &self.health)
            .field("vram_budget", &self.vram_budget)
            .field("cpu_ram_budget", &self.cpu_ram_budget)
            .field("installed", &self.installed.keys())
            .field("resident", &self.resident.keys())
            .field("clock", &self.clock)
            .finish_non_exhaustive()
    }
}

impl Broker {
    /// Build a broker from verified model-pack directories. The CPU RAM budget
    /// is [`DEFAULT_CPU_RAM_BUDGET`], or the largest installed `NativeCpu`
    /// pack's estimate when that is larger: a pack is never refused merely for
    /// being installed; others are evicted to make room for it.
    pub fn discover(
        model_root: &Path,
        vram_budget: u64,
        gpu: impl Into<String>,
        tensorrt_version: impl Into<String>,
        tensorrt_llm_version: Option<String>,
    ) -> Result<Self> {
        let mut broker = Self::discover_with_cpu_budget(
            model_root,
            vram_budget,
            DEFAULT_CPU_RAM_BUDGET,
            gpu,
            tensorrt_version,
            tensorrt_llm_version,
        )?;
        let largest_cpu_pack = broker
            .installed
            .values()
            .filter(|model| model.manifest.runtime == RuntimeKind::NativeCpu)
            .map(|model| model.manifest.estimated_vram_bytes)
            .max()
            .unwrap_or(0);
        broker.cpu_ram_budget = broker.cpu_ram_budget.max(largest_cpu_pack);
        Ok(broker)
    }

    /// Build a broker from verified model-pack directories with explicit GPU
    /// VRAM and CPU RAM residency budgets.
    pub fn discover_with_cpu_budget(
        model_root: &Path,
        vram_budget: u64,
        cpu_ram_budget: u64,
        gpu: impl Into<String>,
        tensorrt_version: impl Into<String>,
        tensorrt_llm_version: Option<String>,
    ) -> Result<Self> {
        let mut installed = HashMap::new();
        if model_root.is_dir() {
            for entry in std::fs::read_dir(model_root)? {
                let root = entry?.path();
                if !root.is_dir() || !root.join("manifest.json").is_file() {
                    continue;
                }
                let manifest = ModelManifest::read(&root)?;
                if installed.contains_key(&manifest.id) {
                    return Err(Error::InvalidManifest(format!(
                        "duplicate installed model id {}",
                        manifest.id
                    )));
                }
                installed.insert(manifest.id.clone(), InstalledModel { root, manifest });
            }
        }
        Ok(Self {
            health: Health {
                ready: true,
                gpu: gpu.into(),
                tensorrt_version: tensorrt_version.into(),
                tensorrt_llm_version,
            },
            vram_budget,
            cpu_ram_budget,
            installed,
            resident: HashMap::new(),
            clock: 0,
        })
    }

    /// Dispatch one validated request. Errors become explicit responses and are never retried.
    pub fn handle(&mut self, envelope: &RequestEnvelope, payload: &[u8]) -> ResponseEnvelope {
        let id = envelope.id;
        let response = envelope
            .validate()
            .and_then(|()| self.dispatch(envelope, payload));
        match response {
            Ok(result) => ResponseEnvelope::new(id, Response::Ok { result }),
            Err(error) => ResponseEnvelope::new(
                id,
                Response::Error {
                    code: error_code(&error).to_owned(),
                    message: error.to_string(),
                },
            ),
        }
    }

    fn dispatch(&mut self, envelope: &RequestEnvelope, payload: &[u8]) -> Result<ResultBody> {
        match &envelope.request {
            Request::Health => Ok(ResultBody::Health(self.health.clone())),
            Request::Models => Ok(ResultBody::Models {
                models: self.model_summaries(),
            }),
            Request::Load { model } => {
                self.ensure_resident(model, envelope.id)?;
                Ok(ResultBody::Loaded {
                    model: model.clone(),
                })
            }
            Request::Unload { model } => {
                self.resident.remove(model);
                Ok(ResultBody::Unloaded {
                    model: model.clone(),
                })
            }
            Request::Infer {
                model,
                revision,
                operation,
                ..
            } => {
                let installed = self
                    .installed
                    .get(model)
                    .ok_or_else(|| Error::ModelNotFound(model.clone()))?;
                if installed.manifest.revision != *revision {
                    return Err(Error::RevisionMismatch {
                        model: model.clone(),
                        requested: revision.clone(),
                        installed: installed.manifest.revision.clone(),
                    });
                }
                if !installed.manifest.operations.contains(operation) {
                    return Err(Error::UnsupportedOperation {
                        model: model.clone(),
                        operation: operation.to_string(),
                    });
                }
                self.ensure_resident(model, envelope.id)?;
                self.clock = self.clock.wrapping_add(1);
                let resident = self
                    .resident
                    .get_mut(model)
                    .ok_or_else(|| Error::Worker("model disappeared after load".to_owned()))?;
                resident.last_used = self.clock;
                let response = resident.worker.request(envelope, payload)?;
                match response.response {
                    Response::Ok { result } => Ok(result),
                    Response::Error { code, message } => {
                        Err(Error::Worker(format!("{code}: {message}")))
                    }
                }
            }
        }
    }

    fn ensure_resident(&mut self, model: &str, request_id: u64) -> Result<()> {
        if self.resident.contains_key(model) {
            return Ok(());
        }
        let installed = self
            .installed
            .get(model)
            .cloned()
            .ok_or_else(|| Error::ModelNotFound(model.to_owned()))?;
        let is_cpu = installed.manifest.runtime == RuntimeKind::NativeCpu;
        let budget = if is_cpu {
            self.cpu_ram_budget
        } else {
            self.vram_budget
        };
        let required = installed.manifest.estimated_vram_bytes;
        if required > budget {
            return Err(Error::VramBudget {
                model: model.to_owned(),
                required,
                budget,
            });
        }
        while self.resident_bytes(is_cpu) + required > budget {
            let candidate = self
                .resident
                .iter()
                .filter(|(id, _)| {
                    self.installed.get(*id).is_some_and(|item| {
                        (item.manifest.runtime == RuntimeKind::NativeCpu) == is_cpu
                    })
                })
                .min_by_key(|(_, resident)| resident.last_used)
                .map(|(id, _)| id.clone())
                .ok_or_else(|| Error::VramBudget {
                    model: model.to_owned(),
                    required,
                    budget,
                })?;
            self.resident.remove(&candidate);
        }
        let worker = ProcessWorker::start(&installed.root, &installed.manifest, request_id)?;
        self.clock = self.clock.wrapping_add(1);
        self.resident.insert(
            model.to_owned(),
            ResidentModel {
                worker: Box::new(worker),
                last_used: self.clock,
            },
        );
        Ok(())
    }

    fn resident_bytes(&self, is_cpu: bool) -> u64 {
        self.resident
            .keys()
            .filter_map(|id| self.installed.get(id))
            .filter(|model| (model.manifest.runtime == RuntimeKind::NativeCpu) == is_cpu)
            .map(|model| model.manifest.estimated_vram_bytes)
            .sum()
    }

    fn model_summaries(&self) -> Vec<ModelSummary> {
        let mut models = self
            .installed
            .values()
            .map(|model| ModelSummary {
                id: model.manifest.id.clone(),
                revision: model.manifest.revision.clone(),
                operations: model.manifest.operations.clone(),
                resident: self.resident.contains_key(&model.manifest.id),
            })
            .collect::<Vec<_>>();
        models.sort_by(|left, right| left.id.cmp(&right.id));
        models
    }
}

fn error_code(error: &Error) -> &'static str {
    match error {
        Error::IncompatibleProtocol(_) => "incompatible_protocol",
        Error::ModelNotFound(_) => "model_not_found",
        Error::RevisionMismatch { .. } => "revision_mismatch",
        Error::UnsupportedOperation { .. } => "unsupported_operation",
        Error::VramBudget { .. } => "vram_budget",
        Error::InvalidManifest(_) => "invalid_manifest",
        Error::Worker(_) => "worker_failure",
        Error::Request(_) => "request_failure",
        Error::Io(_) | Error::Json(_) | Error::FrameTooLarge => "broker_failure",
    }
}
