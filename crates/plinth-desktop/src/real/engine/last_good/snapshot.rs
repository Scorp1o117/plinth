//! Keep only typed values emitted by the final adapter (including a successful retry).
//! Never serialize a RunReport, a LaunchOptions, or any part of an arbitrary argument list.
use super::{digest, EngineId, LaunchOptions};
use plinth_engines::{
    modelmeta::{LaunchProfile, ModelMeta},
    CacheType, LaunchSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Experts {
    None,
    All,
    First(u32),
}

#[derive(Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Values {
    pub context: Option<u32>,
    gpu_layers: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_experts: Option<Experts>,
    batch: Option<u32>,
    threads: Option<u32>,
    parallel: Option<u32>,
    cache_type: Option<CacheType>,
    flash_attn: Option<bool>,
    vram_reserve_mib: Option<u32>,
}

impl Values {
    pub fn current(o: &LaunchOptions) -> Self {
        let t = &o.tuning;
        Self {
            context: o.context,
            gpu_layers: o.gpu_layers,
            cpu_experts: if o.cpu_moe_all {
                Some(Experts::All)
            } else {
                o.n_cpu_moe
                    .map(Experts::First)
                    .or_else(|| o.gpu_layers.map(|_| Experts::None))
            },
            batch: t.batch,
            threads: t.threads,
            parallel: t.parallel,
            cache_type: t.cache_type,
            flash_attn: t.flash_attn,
            vram_reserve_mib: t.vram_reserve_mib,
        }
    }

    pub fn effective(spec: &LaunchSpec, extras: &[String]) -> Option<Self> {
        let config = |name| {
            spec.files
                .iter()
                .find(|f| f.name == name)
                .and_then(|f| serde_json::from_str::<Value>(&f.contents).ok())
        };
        let mut v = Self::default();
        let control;
        let (args, ctx): (&[String], _) = match spec.engine {
            EngineId::Basalt => {
                let c = config("basalt_config.json")?;
                v.context = Some(c["engine"]["max-context"].as_u64()?.try_into().ok()?);
                return Some(v);
            }
            EngineId::LlamaCpp => (&spec.args, "-c"),
            EngineId::Ninfer => (&spec.args, "--max-context"),
            EngineId::Kvmem => (&spec.args, "--context"),
            EngineId::Strata | EngineId::Polystrata => {
                control = serde_json::from_value::<Vec<String>>(
                    config("strata-run.json")?["args"].take(),
                )
                .ok()?;
                let flag = if control.iter().any(|s| s == "--max-ctx") {
                    "--max-ctx"
                } else {
                    "--max-context"
                };
                (&control, flag)
            }
        };
        // Raw options can override otherwise valid controls. With extras, only take the
        // adapter-owned context before the extras, and refuse ambiguous duplicates.
        let word = |flag: &str| {
            let mut hits = args.windows(2).filter(|a| a[0] == flag);
            let first = hits.next()?;
            hits.next().is_none().then_some(first[1].as_str())
        };
        let number = |flag| word(flag)?.parse::<u32>().ok();
        if extras.iter().any(|arg| {
            matches!(
                arg.split('=').next(),
                Some("-c" | "--ctx-size" | "--max-ctx" | "--max-context")
            )
        }) {
            return None;
        }
        v.context = Some(number(ctx)?);
        if !extras.is_empty() {
            return Some(v);
        }
        if spec.engine == EngineId::LlamaCpp {
            v.batch = number("-b");
            v.parallel = number("-np");
            v.threads = number("-t");
            v.gpu_layers = number("-ngl");
            if v.gpu_layers.is_some() {
                let count = |flag| args.iter().filter(|a| *a == flag).count();
                v.cpu_experts = Some(match (count("--cpu-moe"), count("--n-cpu-moe")) {
                    (0, 0) => Experts::None,
                    (1, 0) => Experts::All,
                    (0, 1) => Experts::First(number("--n-cpu-moe")?),
                    _ => return None,
                });
            }
            v.flash_attn = match word("-fa") {
                Some("on") => Some(true),
                Some("off") => Some(false),
                _ => None,
            };
            if word("--cache-type-k") == word("--cache-type-v") {
                v.cache_type = word("--cache-type-k").and_then(|s| s.parse().ok());
            }
        } else {
            v.cache_type = word("--kv").and_then(|s| s.parse().ok());
            v.vram_reserve_mib = number("--vram-reserve-mib").or_else(|| number("--vram-reserve"));
            if spec.engine == EngineId::Polystrata {
                v.threads = number("--threads");
            }
        }
        Some(v)
    }

    pub fn overlay(&self, o: &mut LaunchOptions) {
        o.context = self.context.or(o.context);
        if let Some(placement) = &self.cpu_experts {
            o.gpu_layers = self.gpu_layers;
            o.cpu_moe_all = matches!(placement, Experts::All);
            o.n_cpu_moe = match placement {
                Experts::First(n) => Some(*n),
                _ => None,
            };
        }
        let t = &mut o.tuning;
        t.batch = self.batch.or(t.batch);
        t.threads = self.threads.or(t.threads);
        t.parallel = self.parallel.or(t.parallel);
        t.cache_type = self.cache_type.or(t.cache_type);
        t.flash_attn = self.flash_attn.or(t.flash_attn);
        t.vram_reserve_mib = self.vram_reserve_mib.or(t.vram_reserve_mib);
    }

    fn valid(&self, engine: EngineId) -> bool {
        let mut o = LaunchOptions::default();
        self.overlay(&mut o);
        // Reuse the same range checks as a saved profile. This is validation only.
        let mut p = LaunchProfile::new("snapshot");
        p.engine = engine;
        p.context = self.context;
        p.gpu_layers = self.gpu_layers;
        p.n_cpu_moe = o.n_cpu_moe;
        p.tuning = o.tuning;
        self.context.is_some()
            && (self.gpu_layers.is_none() || engine == EngineId::LlamaCpp)
            && self.cache_type.is_none_or(|c| c.check_for(engine).is_ok())
            && p.tuning.ignored_by(engine, false).is_empty()
            && ModelMeta {
                profiles: vec![p],
                ..Default::default()
            }
            .validate()
            .is_ok()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Snapshot {
    pub schema: u8,
    pub scope: String,
    pub engine: EngineId,
    pub ready_ms: u64,
    pub values: Values,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    record: Snapshot,
    checksum: String,
}

pub(super) fn read(path: &Path, scope: &str, engine: EngineId) -> io::Result<Snapshot> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(4097).read_to_end(&mut bytes)?;
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    if bytes.len() > 4096 {
        return Err(invalid());
    }
    let Envelope {
        mut record,
        checksum,
    } = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if !matches!(record.schema, 1 | 2)
        || (record.schema == 1 && record.values.cpu_experts.is_some())
        || (record.schema == 2
            && record.values.cpu_experts.is_some() != record.values.gpu_layers.is_some())
        || record.scope != scope
        || record.engine != engine
        || !record.values.valid(engine)
        || digest(&record) != checksum
    {
        return Err(invalid());
    }
    // v1 did not distinguish GPU-only launches from RAM experts. Verify the
    // original checksum first, then drop the ambiguous override.
    if record.schema == 1 {
        record.values.gpu_layers = None;
    }
    Ok(record)
}

impl Snapshot {
    pub fn save(self, path: &Path) -> io::Result<()> {
        if !self.values.valid(self.engine) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        fs::create_dir_all(dir)?;
        // Serialize writers across processes. A delayed writer cannot replace a newer ready run.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("write.lock"))?;
        fs4::FileExt::lock(&lock)?;
        if read(path, &self.scope, self.engine).is_ok_and(|s| s.ready_ms > self.ready_ms) {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(
            &mut tmp,
            &Envelope {
                checksum: digest(&self),
                record: self,
            },
        )?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }
}
