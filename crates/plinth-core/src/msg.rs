//! Message codes: the one list of every error and user-facing message that can reach the UI.
//!
//! The backend never builds a Chinese or English sentence for a person. It returns a stable code (snake_case) and named
//! parameters (numbers as numbers, sizes in bytes, paths as strings); the UI picks the sentence for the language the
//! user chose from its catalogs (`crates/plinth-desktop/ui/i18n/<lang>.json`). The English `Display` text of the error
//! types stays as it is, for logs, the CLI and the HTTP gateway's error bodies.
//!
//! A code has a [`Shape`]: `Text` is one sentence (catalog key `msg.<code>`), `WhatWhy` is a headline plus a reason
//! (`msg.<code>.what`, `msg.<code>.why`). `plinth-desktop`'s `tests/i18n_catalogs.rs` checks that every code has an
//! entry in every catalog and that every `{param}` in a template is a parameter of the code.
//!
//! To add a message: add a line to [`codes!`] below, build it with [`Coded::new`] and [`Coded::with`], and add the
//! sentence to `zh-CN.json` and `en.json`.

use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

/// How a code is written in the catalogs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// One sentence: `msg.<code>`.
    Text,
    /// A headline and the reason: `msg.<code>.what` and `msg.<code>.why`.
    WhatWhy,
}

macro_rules! codes {
    ($($var:ident = $s:literal [$($p:literal),*] $shape:ident;)*) => {
        /// Every code. The string form is the stable wire name.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Code { $($var),* }

        impl Code {
            /// All codes, in the order of the table.
            pub const ALL: &'static [Code] = &[$(Code::$var),*];

            /// The wire name, snake_case.
            pub const fn as_str(self) -> &'static str {
                match self { $(Code::$var => $s),* }
            }

            /// The parameter names this code carries.
            pub const fn params(self) -> &'static [&'static str] {
                match self { $(Code::$var => &[$($p),*]),* }
            }

            /// Which catalog keys the code needs.
            pub const fn shape(self) -> Shape {
                match self { $(Code::$var => Shape::$shape),* }
            }
        }
    };
}

codes! {
    // ---- plinth-core: asset store, manifests, fingerprints
    IoError = "io_error" ["path", "detail"] WhatWhy;
    InvalidHash = "invalid_hash" ["value"] WhatWhy;
    NotAFile = "not_a_file" ["path"] WhatWhy;
    SourceChanged = "source_changed" ["path"] WhatWhy;
    CoreHashMismatch = "core_hash_mismatch" ["path", "expected", "actual"] WhatWhy;
    BlobMissing = "blob_missing" ["hash"] WhatWhy;
    CorruptBlob = "corrupt_blob" ["hash", "problem"] WhatWhy;
    LinkFailed = "link_failed" ["src", "dst", "reason", "size", "cross_volume"] WhatWhy;
    CopyNoSpace = "copy_no_space" ["dir", "needed", "available", "reserve"] WhatWhy;
    DestinationExists = "destination_exists" ["path"] WhatWhy;
    OutsideRoot = "outside_root" ["path", "root"] WhatWhy;
    BadIndex = "bad_index" ["path", "reason"] WhatWhy;
    InvalidManifest = "invalid_manifest" ["detail"] WhatWhy;
    SizeConflict = "size_conflict" ["path", "hash", "manifest_size", "store_size"] WhatWhy;
    InvalidInputs = "invalid_inputs" ["detail"] WhatWhy;
    JsonUnreadable = "json_unreadable" ["path", "detail"] WhatWhy;

    // ---- plinth-hub: searching and reading Hugging Face
    HubNotFound = "hub_not_found" ["what"] Text;
    HubAuthRequired = "hub_auth_required" ["what"] Text;
    HubUnreachable = "hub_unreachable" ["what", "attempts"] Text;
    HubTimeout = "hub_timeout" [] Text;
    HubHttp = "hub_http" ["endpoint", "status", "what"] Text;
    HubBadResponse = "hub_bad_response" ["endpoint", "what", "detail"] Text;
    HubBadHeader = "hub_bad_header" ["kind", "detail"] Text;
    HubHeaderTooLarge = "hub_header_too_large" ["cap", "needed"] Text;
    HubInput = "hub_input" ["detail"] Text;
    HubIo = "hub_io" ["detail"] Text;
    // ---- plinth-engines: engines, models, the start of a model, the gateway, fit checks, updates
    NotGguf = "not_gguf" ["path", "reason"] WhatWhy;
    ShardMissing = "shard_missing" ["expected", "missing", "renamed", "ple_reason"] WhatWhy;
    AdapterFile = "adapter_file" ["path"] WhatWhy;
    NoBuild = "no_build" ["engine"] WhatWhy;
    Unsupported = "unsupported" ["detail"] WhatWhy;
    EngineDownloadFailed = "engine_download_failed" ["url", "reason"] WhatWhy;
    EnginePackageUnknownRadeon = "engine_package_unknown_radeon" ["engine", "gpu"] WhatWhy;
    EnginePackageUnavailable = "engine_package_unavailable" ["engine", "reason"] WhatWhy;
    EngineHashMismatch = "engine_hash_mismatch" ["path", "expected", "actual"] WhatWhy;
    ArchiveUnreadable = "archive_unreadable" ["archive", "reason"] WhatWhy;
    AlreadyRunning = "already_running" ["id"] WhatWhy;
    NotRunning = "not_running" [] Text;
    StepCancelled = "step_cancelled" [] WhatWhy;
    GatewayFailed = "gateway_failed" ["detail"] WhatWhy;
    StartOutOfMemory = "start_out_of_memory" ["detail"] WhatWhy;
    StartPortInUse = "start_port_in_use" ["detail"] WhatWhy;
    StartUnknownArch = "start_unknown_arch" ["detail"] WhatWhy;
    StartModelUnreadable = "start_model_unreadable" ["detail"] WhatWhy;
    StartPackTooOld = "start_pack_too_old" [] WhatWhy;
    BasaltLayersNotGroups = "basalt_layers_not_groups" ["version", "layers", "group"] WhatWhy;
    BasaltGgufCompat = "basalt_gguf_compat" [] Text;
    BasaltNativePackSoon = "basalt_native_pack_soon" [] Text;
    BasaltNativePackLink = "basalt_native_pack_link" ["repo", "file", "size", "sha256"] Text;
    BasaltServePythonUnready = "basalt_serve_python_unready" ["version", "detail", "mode"] WhatWhy;
    BasaltPackUnverified = "basalt_pack_unverified" ["file", "size", "sha256"] Text;
    // An official Basalt release folder Plinth has never installed on this machine, checked against the official package
    // through the update chain's own sources and checksums (no engine package is downloaded and nothing is imported
    // before the person confirms it; the release and its checksum may be looked up online for the offer). `source` is
    // where the checksum came from, `size` the traffic the operation would cause, `files` how many files of the folder were
    // compared with the package.
    BasaltOfficialOffer = "basalt_official_offer" ["release", "source", "size"] Text;
    BasaltOfficialNoSource = "basalt_official_no_source" ["release", "sources"] WhatWhy;
    BasaltOfficialPackageMismatch = "basalt_official_package_mismatch" ["name", "expected", "actual"] WhatWhy;
    BasaltOfficialFolderDiffers = "basalt_official_folder_differs" ["path", "detail"] WhatWhy;
    BasaltOfficialVerified = "basalt_official_verified" ["release", "folder", "files"] Text;
    // The explicit check was started with a confirmation that does not belong to what it would do now (or with none at
    // all): the folder, the release, the package, its checksum or the traffic changed since the window showed them, so
    // no engine package was downloaded and nothing was imported and the check has to be confirmed again. `detail` says
    // what changed.
    BasaltOfficialConfirmChanged = "basalt_official_confirm_changed" ["detail"] WhatWhy;
    StrataNoPleSource = "strata_no_ple_source" ["model", "tensor", "file", "renamed"] WhatWhy;
    // A PLE file chosen in the desktop is saved as a library file id; a file outside the library was not copied or renamed.
    StrataPleOutsideLibrary = "strata_ple_outside_library" ["file", "root"] WhatWhy;
    // A native Strata package whose companions are not where Plinth looked (issues #75 and #94): the file that is
    // missing, every place it was looked for, and the fix. `pack_dir` is the folder the files belong in, so the error
    // can offer to open it.
    StrataPleMissing = "strata_ple_missing" ["pack", "pack_dir", "file", "searched", "repo"] WhatWhy;
    StrataTokenizerMissing = "strata_tokenizer_missing" ["pack", "pack_dir", "tokenizer_dir", "files", "searched", "repo"] WhatWhy;
    // A missing Qwen4 companion on a pack whose path/name hints another shape: names only improve the existing missing-part message.
    StrataShapeUnsupported = "strata_shape_unsupported" ["shape", "file", "missing"] WhatWhy;
    // A companion pack (the Vision picture file or an MTP draft layer) was chosen as the model: name the main pack.
    StrataSidecarChosen = "strata_sidecar_chosen" ["file", "kind", "pack", "pack_dir"] Text;
    StrataSidecarOnly = "strata_sidecar_only" ["file", "kind", "dir"] WhatWhy;
    // The import preview: a Strata folder that will import, but cannot run until its companions are added.
    ImportStrataCompanions = "import_strata_companions" ["folder", "files"] Text;
    ImportStrataSidecarOnly = "import_strata_sidecar_only" ["folder", "files"] Text;
    PlanInputChanged = "plan_input_changed" ["model"] WhatWhy;
    PlanInputsUnresolved = "plan_inputs_unresolved" ["model"] WhatWhy;
    ConvertMemoryLimitUnavailable = "convert_memory_limit_unavailable" ["detail"] WhatWhy;
    ConvertMemoryExceeded = "convert_memory_exceeded" ["limit"] WhatWhy;
    ConvertFreeRamLow = "convert_free_ram_low" ["available", "floor"] WhatWhy;
    ConvertWriteCapReached = "convert_write_cap_reached" ["written", "cap"] WhatWhy;
    ConvertSpaceReserveReached = "convert_space_reserve_reached" ["written", "free", "reserve"] WhatWhy;
    ConvertFreeSpaceUnreadable = "convert_free_space_unreadable" ["dir"] WhatWhy;
    StartFailed = "start_failed" ["reason", "detail", "engine_error", "run_dir"] WhatWhy;
    // Windows' security policy refused the unsigned engine binary (issue #172): Smart App Control on or in evaluation mode,
    // WDAC or AppLocker, or an antivirus that quarantined the download. `path` is the executable Windows would not start; the
    // sentence says what blocked it and what the person can do, never the numeric status.
    StartBlockedByAppControl = "start_blocked_by_app_control" ["path"] WhatWhy;
    // The same policy, said before a start: the prepare page and the engine card carry one quiet line when this PC would
    // refuse an unsigned engine. Never a refusal, and never shown when the probe cannot tell.
    AppControlBlocksEngines = "app_control_blocks_engines" [] Text;
    NotEnoughVram = "not_enough_vram" ["needed", "available"] WhatWhy;
    NotEnoughRam = "not_enough_ram" ["needed", "available"] WhatWhy;
    RamFloor = "ram_floor" ["needed", "available"] WhatWhy;
    MemoryUnreadable = "memory_unreadable" [] WhatWhy;
    VramUnreadable = "vram_unreadable" [] WhatWhy;
    NeedsPreparation = "needs_preparation" [] WhatWhy;
    EstimateUnavailable = "estimate_unavailable" ["detail"] WhatWhy;
    EngineUnavailable = "engine_unavailable" ["detail"] WhatWhy;

    // ---- engine updates: the result of an update or rollback, and why the start-up test failed
    UpdateUpdated = "update_updated" ["engine", "from", "to", "with_model", "removed", "reclaimed", "unverified"] Text;
    UpdateSwitched = "update_switched" ["engine", "to", "from", "removed", "reclaimed"] Text;
    UpdateAlreadyLatest = "update_already_latest" ["engine", "from", "tag"] Text;
    UpdateNewerThanRelease = "update_newer_than_release" ["engine", "from", "tag", "build"] Text;
    // The installed version and the newest build cannot be compared at all (an `unknown` build, a version of another
    // kind): the update is neither an update nor a downgrade, so nothing is downloaded and nothing is switched.
    UpdateVersionUncomparable = "update_version_uncomparable" ["engine", "from", "build"] Text;
    UpdateLookupFailed = "update_lookup_failed" ["detail"] Text;
    UpdateLibraryUnusable = "update_library_unusable" ["detail"] Text;
    UpdateNoSpace = "update_no_space" ["needed", "free"] Text;
    UpdateCleanupFailed = "update_cleanup_failed" ["detail"] Text;
    UpdateStagingFailed = "update_staging_failed" ["path", "detail"] Text;
    UpdateDownloadFailed = "update_download_failed" ["name", "detail"] Text;
    UpdateDownloadDamaged = "update_download_damaged" ["name"] Text;
    UpdateVerifyFailed = "update_verify_failed" ["name"] Text;
    UpdateUnpackFailed = "update_unpack_failed" ["name", "detail"] Text;
    UpdateNoServer = "update_no_server" ["file"] Text;
    UpdateSmokeFailed = "update_smoke_failed" ["build", "detail"] Text;
    UpdateSwitchFailed = "update_switch_failed" ["detail"] Text;
    UpdateChecksumConflict = "update_checksum_conflict" ["detail"] Text;
    UpdateMirrorMismatch = "update_mirror_mismatch" ["name"] Text;
    UpdateNoChecksum = "update_no_checksum" [] Text;
    UpdateUnverified = "update_unverified" ["build", "via", "has_token"] Text;
    UpdateNoSource = "update_no_source" ["build", "sources"] Text;
    UpdateManifestRejected = "update_manifest_rejected" ["detail"] Text;
    UpdateStillActive = "update_still_active" ["engine", "old"] Text;
    RollbackDone = "rollback_done" ["to", "from"] Text;
    UpdateRolledBack = "update_rolled_back" ["engine", "from", "to"] Text;
    RollbackBuildUntrusted = "rollback_build_untrusted" ["build", "why"] Text;
    // ---- the desktop's engine update screen
    EngineUpdateBusy = "engine_update_busy" [] Text;
    EngineUpdateNeedsStop = "engine_update_needs_stop" ["model"] WhatWhy;
    SmokeNoServer = "smoke_no_server" [] Text;
    SmokeNoVersion = "smoke_no_version" [] Text;
    SmokeWrongVersion = "smoke_wrong_version" ["found", "expected"] Text;
    SmokeNoPort = "smoke_no_port" [] Text;
    SmokeLogFiles = "smoke_log_files" [] Text;
    SmokeSpawnFailed = "smoke_spawn_failed" ["detail"] Text;
    SmokeExited = "smoke_exited" ["code", "log"] Text;
    SmokeNotReady = "smoke_not_ready" ["seconds", "log"] Text;
    SmokeChatHttp = "smoke_chat_http" ["status"] Text;
    SmokeChatSilent = "smoke_chat_silent" [] Text;

    // ---- the management API and the gateway (also `error.code` of their HTTP error bodies)
    Unavailable = "unavailable" [] Text;
    Internal = "internal" ["detail"] Text;
    ModelUnreadable = "model_unreadable" ["detail"] Text;
    AnotherModelRunning = "another_model_running" ["model"] Text;
    LoadFailed = "load_failed" ["detail"] Text;
    NoModelRunning = "no_model_running" [] Text;
    BenchRunning = "bench_running" ["step"] Text;
    NoBenchRunning = "no_bench_running" [] Text;
    InvalidModel = "invalid_model" [] Text;
    ModelNotFound = "model_not_found" ["id", "known"] Text;
    InvalidAutoloadSettings = "invalid_autoload_settings" ["detail"] Text;
    SettingsNotSaved = "settings_not_saved" ["detail"] Text;
    InvalidEngine = "invalid_engine" ["detail"] Text;
    InvalidPreset = "invalid_preset" ["detail"] Text;
    AlreadyLoading = "already_loading" ["model"] Text;
    StopFailed = "stop_failed" ["detail"] Text;
    InvalidModelSettings = "invalid_model_settings" ["detail"] Text;
    // ---- the per-model launch file (issue #219): `params_file_invalid` is a file that is there but cannot be
    // used (newer schemaVersion, unknown field, out-of-range value, another model's id); `params_file_conflict`
    // is a save refused because the file changed outside Plinth (`path`, and the file as it is now in `disk`,
    // data-only); `params_file_unwritable` is a path that cannot be read or written.
    ParamsFileInvalid = "params_file_invalid" ["detail"] Text;
    ParamsFileConflict = "params_file_conflict" ["path"] Text;
    ParamsFileUnwritable = "params_file_unwritable" ["detail"] Text;
    // ---- instance definitions (docs/instances-v1.md section 1, 6): the store's own refusals. `instance_invalid`
    // is the bad-definition answer (bad alias, unresolvable model id, unknown field, out-of-range value);
    // `instance_unreadable` is a file that cannot be used at all (including a newer `schema`);
    // `instance_alias_conflict` names the id claimed twice; `instance_unknown` is no such alias;
    // `instance_migration_skipped` is a normal migration outcome with its reason in `detail`.
    InstanceUnknown = "instance_unknown" ["alias"] Text;
    InstanceUnreadable = "instance_unreadable" ["detail"] Text;
    InstanceInvalid = "instance_invalid" ["detail"] Text;
    InstanceAliasConflict = "instance_alias_conflict" ["alias", "other"] Text;
    InstanceMigrationSkipped = "instance_migration_skipped" ["detail"] Text;
    // ---- instance runner (docs/instances-v1.md sections 2.2-2.4, 3): the publish gate's own answer and
    // the restart policy's give-up line. `instance_port_unowned` names the instance that could not publish,
    // the assigned port and the pid the kernel says owns it (`-1` when no owner could be read);
    // `instance_restart_exhausted` carries the crashed engine's own last line verbatim in `detail`, never a
    // Plinth reading of it.
    InstancePortUnowned = "instance_port_unowned" ["alias", "port", "pid"] Text;
    InstanceRestartExhausted = "instance_restart_exhausted" ["detail"] Text;
    // ---- one gateway per library (docs/instances-v1.md section 8): the library-level lock's refusal. A
    // process that wanted to be the gateway for a library another process already serves answers this and
    // starts nothing. `pid` and `gateway_port` are the *holder's*, read from `<library>/instances/.gateway.lock`
    // (0 when its text could not be read yet); the lock itself, never that text, is the proof.
    GatewayLocked = "gateway_locked" ["pid", "gateway_port"] Text;
    // ---- gateway routing and queueing (docs/instances-v1.md sections 4, 5): the answer a request
    // gets when the instance it names is stopped, failed, starting, stopping or busy. `model_not_found`
    // above also carries `known` (every routed id) from the gateway's 404; `known` is display-only here
    // and is not named by the library template's sentence, so it is listed as data-only in the catalog
    // test. `instance_running` is the `DELETE` refusal: an instance is never stopped to be removed.
    InstanceNotRunning = "instance_not_running" ["alias"] Text;
    InstanceFailed = "instance_failed" ["alias", "detail"] Text;
    InstanceStarting = "instance_starting" ["alias"] Text;
    InstanceStopping = "instance_stopping" ["alias"] Text;
    InstanceBusy = "instance_busy" ["alias"] Text;
    InstanceRunning = "instance_running" ["alias", "state"] Text;
    // ---- the model reference is a hash, not a path (docs/instances-v1.md section 1.3): the file a
    // definition resolves does not hold the content its `model.sha256` records, so nothing is started
    // and nothing is rewritten. Both digests are shown, so a person can see which file changed.
    InstanceModelMismatch = "instance_model_mismatch" ["path", "expected", "found"] Text;
    // A saved instance of an engine that has no instance launch bridge in this release (for
    // example Strata or NInfer): the saved record is kept and the model can still start normally
    // from the workbench's direct path.
    InstanceEngineUnavailable = "instance_engine_unavailable" ["engine"] Text;
    MmprojNotFound = "mmproj_not_found" ["detail"] Text;
    ProfileNotFound = "profile_not_found" ["name"] Text;
    DraftNotFound = "draft_not_found" ["detail"] Text;
    LocalOnly = "local_only" [] Text;
    OriginNotAllowed = "origin_not_allowed" [] Text;
    KeyRequired = "key_required" [] Text;
    LocalTokenRequired = "local_token_required" [] Text;
    LocalPeerUnverified = "local_peer_unverified" [] Text;
    TooManyAttempts = "too_many_attempts" [] Text;
    RequestTooLarge = "request_too_large" [] Text;
    RouteNotFound = "route_not_found" ["method", "path"] Text;
    InvalidJson = "invalid_json" ["detail"] Text;
    EngineBadJson = "engine_bad_json" [] Text;
    NotImplementedHere = "not_implemented" ["what"] Text;
    InvalidLoadRequest = "invalid_load_request" ["detail"] Text;
    InvalidSince = "invalid_since" [] Text;
    RemoteAutoLoadDisabled = "remote_auto_load_disabled" [] Text;
    AnotherModelLoading = "another_model_loading" ["model"] Text;
    SwitchBusy = "switch_busy" ["model", "other"] Text;
    RemoteDisabled = "remote_disabled" [] Text;
    ManagementRemoteDisabled = "management_remote_disabled" [] Text;
    EngineError = "engine_error" ["detail"] Text;
    LoadTimeout = "load_timeout" ["seconds"] Text;

    // ---- plinth-runtime: settings, library, downloads, disk budget, hardware
    DiskFull = "disk_full" ["path"] WhatWhy;
    PermissionDenied = "permission_denied" ["path"] WhatWhy;
    InvalidRequest = "invalid_request" ["detail"] WhatWhy;
    SettingsInvalid = "settings_invalid" ["detail"] WhatWhy;
    DiskSpaceLow = "disk_space_low" ["dir", "needed", "available"] WhatWhy;
    DownloadHashMismatch = "download_hash_mismatch" ["expected", "actual", "quarantined", "source"] WhatWhy;
    DownloadSizeMismatch = "download_size_mismatch" ["expected", "actual"] WhatWhy;
    AllEndpointsFailed = "all_endpoints_failed" ["attempts", "last"] WhatWhy;
    RemoteChanged = "remote_changed" ["detail"] WhatWhy;
    HttpError = "http_error" ["detail"] WhatWhy;
    InternalError = "internal_error" ["detail"] WhatWhy;
    DownloadCancelled = "download_cancelled" [] WhatWhy;
    BudgetBadValue = "budget_bad_value" ["value"] WhatWhy;
    BudgetExceeded = "budget_exceeded" ["what", "needed", "used", "limit", "remaining", "ledger"] WhatWhy;
    BudgetOverrun = "budget_overrun" ["what", "used", "limit", "ledger"] WhatWhy;
    BudgetLedger = "budget_ledger" ["path", "reason"] WhatWhy;
    SmartSourceFaster = "smart_source_faster" [] Text;
    SmartSourceOrder = "smart_source_order" [] Text;
    SmartSourceFallback = "smart_source_fallback" [] Text;
    SmartSourceCached = "smart_source_cached" [] Text;
    SmartSourceSlow = "smart_source_slow" [] Text;
    ProgressResumed = "progress_resumed" ["bytes"] Text;
    ProgressPaused = "progress_paused" [] Text;
    ProgressSwitching = "progress_switching" ["from", "reason", "to"] Text;
    ProgressVerifying = "progress_verifying" [] Text;
    ProgressStoring = "progress_storing" [] Text;
    ProgressAlreadyStored = "progress_already_stored" [] Text;
    ImportHashing = "import_hashing" ["file"] Text;
    ImportNoHardlink = "import_no_hardlink" ["reason"] Text;
    ImportDone = "import_done" ["count"] Text;
    ImportTooBig = "import_too_big" ["path", "files"] Text;
    // An import over a model the library already holds, made from other files (issue #145): the person is told which
    // model is there and can replace it or cancel. The older version's import recorded no source folder, so its own
    // message says why that name is missing.
    ImportConflict = "import_conflict" ["id", "source", "files"] WhatWhy;
    ImportConflictLegacy = "import_conflict_legacy" ["id", "files"] WhatWhy;
    HwHeadlineGpu = "hw_headline_gpu" ["name", "ram", "class"] Text;
    HwHeadlineRam = "hw_headline_ram" ["ram", "class"] Text;
    HwHeadlineClass = "hw_headline_class" ["class"] Text;
    HwCpu = "hw_cpu" ["name", "cores", "threads"] Text;
    HwCpuThreads = "hw_cpu_threads" ["name", "threads"] Text;
    HwCpuUnknown = "hw_cpu_unknown" [] Text;
    HwMemory = "hw_memory" ["total", "free"] Text;
    HwMemoryUnknown = "hw_memory_unknown" [] Text;
    HwGpu = "hw_gpu" ["name", "vram", "free", "cc", "class"] Text;
    HwGpuNoVram = "hw_gpu_no_vram" ["name"] Text;
    HwGpuIntegrated = "hw_gpu_integrated" ["name"] Text;
    HwGpuNone = "hw_gpu_none" [] Text;
    HwSuits = "hw_suits" ["class"] Text;
    HwDrive = "hw_drive" ["mount", "media", "free", "total"] Text;
    // A Unix volume: its mount point is a `/`-style path, not a drive letter.
    HwVolume = "hw_volume" ["mount", "media", "free", "total"] Text;
    HwStorageUnknown = "hw_storage_unknown" [] Text;
    HwTipNotNvidia = "hw_tip_not_nvidia" [] Text;
    HwTipNoCuda = "hw_tip_no_cuda" [] Text;
    HwTipRamBig = "hw_tip_ram_big" ["ram"] Text;
    HwTipRamSmall = "hw_tip_ram_small" [] Text;
    HwTipDiskLow = "hw_tip_disk_low" ["free"] Text;
    HwTipHdd = "hw_tip_hdd" [] Text;
    PrepDownloadPreparing = "prep_download_preparing" [] Text;

    DemoSummary = "demo_summary" ["id"] Text;

    QengRamShortfall = "qeng_ram_shortfall" ["engine", "needed", "free"] WhatWhy;
    QengUnsupported = "qeng_unsupported" ["engine", "reason"] WhatWhy;
    QengModelUnverified = "qeng_model_unverified" ["engine"] WhatWhy;
    EngineNoteStrata = "engine_note_strata" [] Text;
    EngineNotePolystrata = "engine_note_polystrata" [] Text;
    EngineNoteBasalt = "engine_note_basalt" [] Text;
    EngineNoteNinfer = "engine_note_ninfer" [] Text;
    EngineNoteKvmem = "engine_note_kvmem" [] Text;
    EngineScanNotAFolder = "engine_scan_not_a_folder" ["path"] Text;
    EngineFoundNone = "engine_found_none" ["engine", "path"] Text;
    // A llama.cpp build the person already has that the catalog would not pick for this card (the CUDA 12.4 build on a
    // Blackwell card runs only through the driver's JIT of its PTX): the start says so and goes on.
    EngineBuildPtxJit = "engine_build_ptx_jit" ["version"] Text;
    // A manually imported CUDA build whose kernels were compiled for another card (its `archs`, or its own fatbin): the start
    // says which targets the build has and what this card reports, and goes on — the engine's own error stays the last word.
    EngineBuildCudaArchMismatch = "engine_build_cuda_arch_mismatch" ["engine", "version", "archs", "compute_capability", "gpu", "source"] Text;
    // A CUDA llama.cpp build that lists no CUDA device: advisory only, at import/enable, never a refusal.
    EngineCudaNoDevice = "engine_cuda_no_device" ["version", "cuda", "files"] Text;
    // A CUDA llama.cpp start that was asked to use CUDA but loaded no layers on the GPU and ran on the CPU: a notice only.
    EngineCudaCpuFallback = "engine_cuda_cpu_fallback" ["version", "cuda", "files"] Text;
    // A CUDA llama.cpp build that reports no CUDA device although all expected runtime files are beside the llama-server executable.
    EngineCudaNoDeviceRuntimePresent = "engine_cuda_no_device_runtime_present" ["version", "cuda"] Text;
    // Why an engine is in the recommendation order (see plinth_engines::recommend), and the retry a failed start offers.
    // One code per (engine, card class): the row has to say why it is there *on this PC*, not in general.
    EngineChoiceBasalt = "engine_choice_basalt" [] Text;
    EngineChoiceBasaltConverted = "engine_choice_basalt_converted" [] Text;
    EngineChoicePolystrata = "engine_choice_polystrata" [] Text;
    EngineChoicePolystrataAmd = "engine_choice_polystrata_amd" [] Text;
    EngineChoiceStrata = "engine_choice_strata" [] Text;
    EngineChoiceStrataAmd = "engine_choice_strata_amd" [] Text;
    EngineChoiceStrataCuda12 = "engine_choice_strata_cuda12" [] Text;
    EngineChoiceStrataIntel = "engine_choice_strata_intel" [] Text;
    EngineChoiceNoPackage = "engine_choice_no_package" ["engine"] Text;
    EngineChoiceUnlisted = "engine_choice_unlisted" ["engine"] Text;
    EngineChoiceFallback = "engine_choice_fallback" [] Text;
    EngineChoiceNinfer = "engine_choice_ninfer" [] Text;
    EngineTryNextOffer = "engine_try_next_offer" ["engine"] Text;
    QengStepInstallLink = "qeng_step_install_link" ["engine"] Text;
    QengStepInstallDl = "qeng_step_install_dl" ["engine", "size"] Text;
    QengStepSizesApprox = "qeng_step_sizes_approx" [] Text;
    QengChecking = "qeng_checking" ["name"] Text;
    QengInstalling = "qeng_installing" ["name", "detail"] Text;
    QengReady = "qeng_ready" ["name"] Text;
    QengConvertPreparing = "qeng_convert_preparing" [] Text;
    QengConvertDone = "qeng_convert_done" [] Text;
    QengConvertReuse = "qeng_convert_reuse" [] Text;
    QengModelMissing = "qeng_model_missing" [] WhatWhy;
    QengWriteChanged = "qeng_write_changed" ["confirmed", "now"] WhatWhy;
    QengNotInstalled = "qeng_not_installed" ["engine"] WhatWhy;
    // NInfer is never downloaded: a start without an imported NInfer build points at the Engines page.
    QengNinferMissing = "qeng_ninfer_missing" ["engine"] WhatWhy;
    // KVMem is never downloaded: a start without an imported build points at the Engines page.
    QengKvmemMissing = "qeng_kvmem_missing" ["engine"] WhatWhy;
    // A staging folder could not be moved to its final name while installing an engine. `path` is the destination,
    // `operation` names the step, `os_error` is the OS error number of the last attempt (empty when there is none) and
    // `detail` keeps the OS error and any explanation of what held the folder. It is not `permission_denied`: another
    // program having a file in the folder open makes Windows refuse the move with access denied, and telling the
    // person to choose another folder would be wrong.
    EngineInstallMoveFailed = "engine_install_move_failed" ["path", "operation", "os_error", "detail"] WhatWhy;
    // A file in an install staging folder could not be created or written while unpacking an archive. `path` is the target
    // file, `operation` names the unpack step, `os_error` is the OS error number (empty when there is none) and `detail`
    // keeps the OS error and any explanation of the bounded wait. It is not `permission_denied`: an in-use file or
    // security software can refuse the write with access denied on Windows, and choosing another folder would be wrong.
    EngineInstallWriteFailed = "engine_install_write_failed" ["path", "operation", "os_error", "detail"] WhatWhy;
    QengNeedsConvert = "qeng_needs_convert" ["engine", "size", "drive", "free"] WhatWhy;
    ProgressInstallCancelled = "progress_install_cancelled" [] Text;

    GuardStopped = "guard_stopped" ["written", "ledger"] WhatWhy;
    PlanUnknownEngine = "plan_unknown_engine" ["engine"] Text;
    PlanNoComplete = "plan_no_complete" [] Text;
    PlanUnsupported = "plan_unsupported" [] Text;
    PlanExpired = "plan_expired" [] Text;
    DownloadTargetBusy = "download_target_busy" [] Text;
    PlanEngineChanged = "plan_engine_changed" ["engine"] Text;
    PlanRootGone = "plan_root_gone" ["path"] Text;
    PlanNeedsFiles = "plan_needs_files" ["engine"] Text;
    PlanDiskLow = "plan_disk_low" ["drive", "free", "needed"] Text;
    PlanStepCheck = "plan_step_check" [] Text;
    PlanStepCheckQ4 = "plan_step_check_q4" [] Text;
    PlanStepDlReuse = "plan_step_dl_reuse" [] Text;
    PlanStepDownload = "plan_step_download" ["size"] Text;
    PlanStepNoConvert = "plan_step_no_convert" [] Text;
    PlanStepLaunch = "plan_step_launch" [] Text;
    PlanStepEngineReady = "plan_step_engine_ready" [] Text;
    PlanStepEngineDownload = "plan_step_engine_download" ["size"] Text;
    PlanStepConvertReuse = "plan_step_convert_reuse" [] Text;
    PlanStepConvertRecheck = "plan_step_convert_recheck" ["path"] Text;
    PlanStepConvertWrite = "plan_step_convert_write" ["approx", "size", "path"] Text;
    PrepChecking = "prep_checking" [] Text;
    PrepCheckDone = "prep_check_done" [] Text;
    PrepCheckingEngine = "prep_checking_engine" [] Text;
    PrepInstallingEngine = "prep_installing_engine" ["detail"] Text;
    PrepCancelled = "prep_cancelled" [] Text;
    PrepCancelledCleaned = "prep_cancelled_cleaned" [] Text;
    PrepVerifyingFile = "prep_verifying_file" ["file"] Text;
    PrepImporting = "prep_importing" ["file"] Text;
    PrepPaused = "prep_paused" [] Text;
    PrepQueued = "prep_queued" ["file"] Text;
    PrepDownloading = "prep_downloading" ["file"] Text;
    PrepResuming = "prep_resuming" [] Text;
    PrepDone = "prep_done" [] Text;
    PrepAllReused = "prep_all_reused" [] Text;
    PrepFilesReady = "prep_files_ready" [] Text;
    PrepNoConvert = "prep_no_convert" [] Text;
    PrepStarting = "prep_starting" ["name"] Text;
    PrepReady = "prep_ready" [] Text;
    PrepReadyAnytime = "prep_ready_anytime" [] Text;

    RemoteNeedsConfirm = "remote_needs_confirm" [] Text;
    RemoteRevokeUnwritten = "remote_revoke_unwritten" [] Text;
    RemoteGatewayDown = "remote_gateway_down" [] Text;
    RemoteModelBusy = "remote_model_busy" [] Text;
    RemoteEngineBusy = "remote_engine_busy" [] Text;
    RemotePortTaken = "remote_port_taken" ["port"] Text;
    RemoteOpenFailed = "remote_open_failed" ["detail"] Text;
    RemoteGatewayNotOpen = "remote_gateway_not_open" [] Text;
    RemoteModelKept = "remote_model_kept" [] Text;
    RemoteTurnOnFirst = "remote_turn_on_first" [] Text;
    RemoteMgmtTurnOnFirst = "remote_mgmt_turn_on_first" [] Text;
    RemoteUnknownKey = "remote_unknown_key" [] Text;
    FirewallNoAdmin = "firewall_no_admin" [] Text;
    FirewallNetshFailed = "firewall_netsh_failed" ["code"] Text;
    FirewallRunFailed = "firewall_run_failed" ["detail"] Text;

    FbCredWriteFailed = "fb_cred_write_failed" ["detail"] Text;
    FbNoCredStore = "fb_no_cred_store" [] Text;
    FbNotWebUrl = "fb_not_web_url" [] Text;
    FbOpenBrowserFailed = "fb_open_browser_failed" ["detail"] Text;
    FbOpenFolderFailed = "fb_open_folder_failed" ["detail"] Text;
    FbProxyBad = "fb_proxy_bad" ["detail"] Text;
    FbGithubUnreachable = "fb_github_unreachable" ["detail"] Text;
    FbGithubBadAnswer = "fb_github_bad_answer" ["status"] Text;
    FbNoClientId = "fb_no_client_id" [] Text;
    FbRepoNotPublished = "fb_repo_not_published" [] Text;
    FbNoDeviceCode = "fb_no_device_code" ["detail"] Text;
    FbCancelled = "fb_cancelled" [] Text;
    FbExpired = "fb_expired" [] Text;
    FbDenied = "fb_denied" [] Text;
    FbLoginFailed = "fb_login_failed" ["detail"] Text;
    FbNoToken = "fb_no_token" [] Text;
    FbSignedIn = "fb_signed_in" [] Text;
    FbNotSignedIn = "fb_not_signed_in" [] Text;
    FbStarred = "fb_starred" [] Text;
    FbTokenRevoked = "fb_token_revoked" [] Text;
    FbStarFailed = "fb_star_failed" ["status"] Text;

    DiagCreateFolderFailed = "diag_create_folder_failed" ["path", "detail"] Text;
    DiagCreateFailed = "diag_create_failed" ["detail"] Text;

    NoSuchTask = "no_such_task" [] Text;
    NoSuchEngine = "no_such_engine" ["engine"] WhatWhy;
    NoModelChosen = "no_model_chosen" [] Text;
    RevealNotAllowed = "reveal_not_allowed" [] Text;
    ProgressCheckingEngine = "progress_checking_engine" [] Text;
    ProgressInstallingEngine = "progress_installing_engine" ["detail"] Text;
    ProgressInstallDone = "progress_install_done" [] Text;

    AutostartWriteFailed = "autostart_write_failed" ["detail"] Text;
    AutostartRemoveFailed = "autostart_remove_failed" ["detail"] Text;
    AutostartUnsupported = "autostart_unsupported" [] Text;
    CliPathFailed = "cli_path_failed" ["detail"] Text;
    CliNotInstalled = "cli_not_installed" [] Text;

    HubRouteNotAllowed = "hub_route_not_allowed" [] Text;
    GatewayNotOpen = "gateway_not_open" [] Text;
    GatewayUnreachable = "gateway_unreachable" ["detail"] Text;
    GatewayReadFailed = "gateway_read_failed" ["detail"] Text;

    ChatNoModel = "chat_no_model" [] WhatWhy;
    ChatGatewayDown = "chat_gateway_down" [] WhatWhy;
    ChatNotReady = "chat_not_ready" [] WhatWhy;
    ChatFailed = "chat_failed" ["status"] WhatWhy;
    ChatInterrupted = "chat_interrupted" [] WhatWhy;
    ChatNoLocalToken = "chat_no_local_token" [] WhatWhy;
    // Attachments in the in-app chat (0.1.7): the composer refuses these before a request is sent, and the
    // backend refuses them again, because the file bytes reach the request builder from the page.
    ChatAttachmentCount = "chat_attachment_count" ["limit"] WhatWhy;
    ChatAttachmentType = "chat_attachment_type" ["name"] WhatWhy;
    ChatAttachmentSize = "chat_attachment_size" ["name", "size", "limit"] WhatWhy;
    ChatVisionRequired = "chat_vision_required" ["model"] WhatWhy;

    MonitorBadRange = "monitor_bad_range" [] Text;
    MonitorNoRecords = "monitor_no_records" [] Text;
    MonitorNothingToExport = "monitor_nothing_to_export" [] Text;
    MonitorNoSavePath = "monitor_no_save_path" ["detail"] Text;
    MonitorWriteFailed = "monitor_write_failed" ["path", "detail"] Text;

    NetworkSettingsBad = "network_settings_bad" ["detail"] Text;

    LibMoveBlockedRunning = "lib_move_blocked_running" [] WhatWhy;
    LibMoveBlockedBusy = "lib_move_blocked_busy" [] WhatWhy;
    // Moving the model library to another folder (issue #125): each refusal names what the person must change.
    LibMoveSourceMissing = "lib_move_source_missing" ["path"] Text;
    LibMoveTargetNotEmpty = "lib_move_target_not_empty" ["path"] Text;
    LibMoveInside = "lib_move_inside" ["source", "target"] Text;
    LibMoveVerifyFailed = "lib_move_verify_failed" ["path"] Text;
    LibMoveBadTarget = "lib_move_bad_target" ["path"] Text;
    LibMoveLink = "lib_move_link" ["path"] Text;
    // A folder that cannot be resolved at all (a symlink that points at itself, a path the system cannot follow).
    LibFolderUnusable = "lib_folder_unusable" ["path"] WhatWhy;
    // The folder in use cannot be taken out of the known folders (issue #292): the library is there now, so the person
    // switches to another folder first. Nothing on the disk is touched either way.
    LibRootInUse = "lib_root_in_use" [] WhatWhy;
    // A move refused because something is still writing into the library, a download was left unfinished, or a model
    // depends on files outside the root (issue #125, follow-up).
    LibMoveWriting = "lib_move_writing" ["tasks"] WhatWhy;
    LibMoveInProgress = "lib_move_in_progress" [] WhatWhy;
    LibMoveWritingOther = "lib_move_writing_other" [] WhatWhy;
    LibMoveUnfinished = "lib_move_unfinished" ["files"] WhatWhy;
    LibMoveExternal = "lib_move_external" ["models"] WhatWhy;
    GatewayPortTaken = "gateway_port_taken" ["port"] WhatWhy;
    GatewayOpenFailed = "gateway_open_failed" ["detail"] WhatWhy;
    InternalState = "internal_state" [] WhatWhy;
    EngineUnknown = "engine_unknown" ["engine"] WhatWhy;
    ModelFilesMissing = "model_files_missing" ["path", "repo"] WhatWhy;
    EngineDownloadNeeded = "engine_download_needed" ["size"] WhatWhy;
    ProfileUnusable = "profile_unusable" ["detail"] WhatWhy;
    ProfileEngineMismatch = "profile_engine_mismatch" ["profile", "profile_engine", "current_engine"] WhatWhy;
    ProfileNotInLibrary = "profile_not_in_library" ["profile", "file"] WhatWhy;
    EngineCrashed = "engine_crashed" ["exit_code", "engine_error", "run_dir"] WhatWhy;
    InstPreparing = "inst_preparing" [] Text;
    InstLoading = "inst_loading" [] Text;
    InstRunning = "inst_running" [] Text;
    InstStopping = "inst_stopping" [] Text;
    InstExternalLoading = "inst_external_loading" [] Text;
    InstAutoRunning = "inst_auto_running" [] Text;
    InstRemoteRunning = "inst_remote_running" [] Text;
    EngineNoteLlama = "engine_note_llama" [] Text;

    LibFolderMissing = "lib_folder_missing" ["path"] Text;
    LibImportInside = "lib_import_inside" [] Text;
    LibNoWeights = "lib_no_weights" [] Text;
    LibNoGguf = "lib_no_gguf" [] Text;
    LibNotInLibrary = "lib_not_in_library" ["repo"] Text;
    LibStrataRefused = "lib_strata_refused" [] Text;
    LibImportPanic = "lib_import_panic" ["detail"] Text;
    LibNoteSameDisk = "lib_note_same_disk" [] Text;
    LibNoteOtherDisk = "lib_note_other_disk" [] Text;
    LibNoteImported = "lib_note_imported" ["hard"] Text;
    LibNoteRefreshed = "lib_note_refreshed" [] Text;
    LibRemoveRunning = "lib_remove_running" ["path"] Text;
    LibRecycleFailed = "lib_recycle_failed" ["path", "reason"] Text;
    LocalVerdictSmooth = "local_verdict_smooth" [] Text;
    LocalVerdictSlow = "local_verdict_slow" [] Text;
    LocalVerdictInsufficient = "local_verdict_insufficient" [] Text;
    LocalVerdictNative = "local_verdict_native" ["engine"] Text;
    LocalEngineNote = "local_engine_note" [] Text;
    LocalEngineVerified = "local_engine_verified" [] Text;
    LocalSummary = "local_summary" [] Text;
    ProbeSupportLocal = "probe_support_local" ["tag"] Text;

    LegacyNote = "legacy_note" [] Text;
    LegacyNotListed = "legacy_not_listed" [] Text;

    CacheScanFailed = "cache_scan_failed" ["detail"] Text;
    CacheNeedsConfirm = "cache_needs_confirm" [] Text;
    CacheBusy = "cache_busy" [] Text;
    CacheStarting = "cache_starting" [] Text;
    CacheCleanFailed = "cache_clean_failed" ["detail"] Text;

    AppUpdateSignature = "app_update_signature" ["detail"] Text;
    // A build with the release key embedded asked for a signed manifest and no source served a signature.
    AppUpdateSignatureMissing = "app_update_signature_missing" [] Text;
    // A signed manifest older than the accepted one, or older than the channel's age bound.
    AppUpdateStale = "app_update_stale" ["detail"] Text;
    // A source offered a version below the installed one.
    AppUpdateDowngrade = "app_update_downgrade" ["detail"] Text;
    AppUpdateUnreachable = "app_update_unreachable" ["detail"] Text;
    AppUpdateInsecure = "app_update_insecure" [] Text;
    AppUpdateOther = "app_update_other" ["detail"] Text;
    AppUpdateNoKey = "app_update_no_key" [] Text;
    AppUpdateNoSource = "app_update_no_source" [] Text;
    AppUpdateBadUrl = "app_update_bad_url" ["url"] Text;
    AppUpdateLatest = "app_update_latest" [] Text;
    AppUpdateNone = "app_update_none" [] Text;
    AppUpdateSaveFailed = "app_update_save_failed" ["detail"] Text;
    AppUpdateReady = "app_update_ready" [] Text;
    AppUpdateEndpointHttps = "app_update_endpoint_https" [] Text;
    AppUpdateProxyBad = "app_update_proxy_bad" ["detail"] Text;

    GuardRefused = "guard_refused" ["size", "limit", "used", "remaining", "ledger"] WhatWhy;
    GuardConfirmNeeded = "guard_confirm_needed" ["download", "write", "path"] WhatWhy;
    GuardReasonDownload = "guard_reason_download" ["size"] Text;
    GuardReasonWrite = "guard_reason_write" ["size"] Text;
    SettingsBadFormat = "settings_bad_format" [] Text;
    SettingsNoLocation = "settings_no_location" [] Text;
    SettingsBadSources = "settings_bad_sources" [] Text;
    SettingsBadPort = "settings_bad_port" [] Text;
    SettingsBadUpdateMode = "settings_bad_update_mode" [] Text;
    SettingsBadGithubUrl = "settings_bad_github_url" [] Text;
    SettingsBadRepo = "settings_bad_repo" [] Text;
    SettingsBadLanguage = "settings_bad_language" [] Text;

    // ---- plinth-desktop: model cards, verdicts, the catalog
    VerdictEngineVerified = "verdict_engine_verified" ["tag"] Text;
    VerdictEngineEstimated = "verdict_engine_estimated" ["tag"] Text;
    VerdictArchUnsupported = "verdict_arch_unsupported" ["arch", "tag"] Text;
    VerdictEmbedding = "verdict_embedding" [] Text;
    VerdictAudio = "verdict_audio" [] Text;
    VerdictDiffusion = "verdict_diffusion" [] Text;
    VerdictDraftHead = "verdict_draft_head" [] Text;
    VerdictOtherKind = "verdict_other_kind" [] Text;
    VerdictNoEstimate = "verdict_no_estimate" [] Text;
    VerdictNotFit = "verdict_not_fit" ["vram", "ram", "have_vram", "have_ram"] Text;
    VerdictFullGpu = "verdict_full_gpu" [] Text;
    VerdictMoe = "verdict_moe" ["cpu_moe_layers", "total_layers"] Text;
    VerdictPartial = "verdict_partial" ["gpu_layers", "total_layers"] Text;
    VerdictCpuOnly = "verdict_cpu_only" [] Text;
    ModelSummary = "model_summary" ["params", "moe", "quant", "size", "level"] Text;
    CardSafetensors = "card_safetensors" ["repo"] Text;
    CardSafetensorsAlts = "card_safetensors_alts" ["repo", "alts"] Text;
    CardNativePacks = "card_native_packs" ["repo"] Text;
    HubPackUnavailable = "hub_pack_unavailable" ["file", "engine", "detail"] Text;
    HubPackUnverified = "hub_pack_unverified" ["engine"] Text;
    CardNoGguf = "card_no_gguf" ["repo"] Text;
    CardNoInfo = "card_no_info" ["repo"] Text;
    CardIncomplete = "card_incomplete" ["repo"] Text;
    ProbeSupportSource = "probe_support_source" ["tag", "count"] Text;
    FileNotFound = "file_not_found" ["file"] Text;
    CatalogTimeout = "catalog_timeout" [] Text;
    CatalogEmpty = "catalog_empty" [] Text;
    CatalogSaveFailed = "catalog_save_failed" ["detail"] Text;
}

impl Code {
    /// The code for a wire name.
    pub fn parse(s: &str) -> Option<Code> {
        Code::ALL.iter().copied().find(|c| c.as_str() == s)
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A code with its parameters. Serialises as `{ "code": "...", "params": { ... } }`.
#[derive(Clone, Debug, PartialEq)]
pub struct Coded {
    pub code: Code,
    pub params: Map<String, Value>,
}

impl Coded {
    pub fn new(code: Code) -> Coded {
        Coded { code, params: Map::new() }
    }

    /// Adds a parameter. In debug builds (and so in every test) a name the code does not declare is a bug.
    pub fn with(mut self, name: &str, value: impl Into<Value>) -> Coded {
        debug_assert!(self.code.params().contains(&name), "code {} has no parameter {name:?}", self.code);
        self.params.insert(name.to_string(), value.into());
        self
    }

    /// A path parameter as a string (lossy, for display).
    pub fn path(self, name: &str, p: &Path) -> Coded {
        self.with(name, p.to_string_lossy().into_owned())
    }

    /// Declared parameters that were not given. Empty for a complete message.
    pub fn missing(&self) -> Vec<&'static str> {
        self.code.params().iter().copied().filter(|p| !self.params.contains_key(*p)).collect()
    }

    /// `{ "code": ..., "params": { ... } }`
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "code": self.code.as_str(), "params": Value::Object(self.params.clone()) })
    }
}

impl Serialize for Coded {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.to_json().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Coded {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Coded, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            code: String,
            #[serde(default)]
            params: Map<String, Value>,
        }
        let raw = Raw::deserialize(d)?;
        let code = Code::parse(&raw.code).ok_or_else(|| serde::de::Error::custom(format!("unknown message code {:?}", raw.code)))?;
        Ok(Coded { code, params: raw.params })
    }
}

/// The English catalog, compiled in. The CLI and logs print messages from it; the UI reads the same file.
pub fn english_catalog() -> &'static crate::tmpl::Catalog {
    static EN: std::sync::OnceLock<crate::tmpl::Catalog> = std::sync::OnceLock::new();
    EN.get_or_init(|| crate::tmpl::Catalog::from_json(include_str!("../../plinth-desktop/ui/i18n/en.json")).expect("ui/i18n/en.json is valid"))
}

impl Coded {
    /// The message in English, for logs and the CLI.
    pub fn english(&self) -> String {
        english_catalog().msg(self.code.as_str(), &self.params)
    }
}

impl std::fmt::Display for Coded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.english())
    }
}
/// An I/O failure on `path` as a message: a full disk and a refused write get their own codes, the rest is `io_error`.
pub fn io_coded(path: &Path, e: &std::io::Error) -> Coded {
    if e.raw_os_error() == Some(112) {
        Coded::new(Code::DiskFull).path("path", path)
    } else if e.kind() == std::io::ErrorKind::PermissionDenied {
        Coded::new(Code::PermissionDenied).path("path", path)
    } else {
        Coded::new(Code::IoError).path("path", path).with("detail", e.to_string())
    }
}

/// Implemented by the error types of every crate: the code and parameters for the UI. `Display` stays English.
pub trait HasCode {
    fn coded(&self) -> Coded;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_names_are_unique_snake_case() {
        let mut seen = std::collections::HashSet::new();
        for c in Code::ALL {
            let s = c.as_str();
            assert!(!s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'), "{s}");
            assert!(seen.insert(s), "duplicate code {s}");
            assert_eq!(Code::parse(s), Some(*c));
            let mut p = std::collections::HashSet::new();
            for n in c.params() {
                assert!(p.insert(*n), "{s}: duplicate parameter {n}");
            }
        }
    }

    #[test]
    fn a_message_serialises_as_code_and_params() {
        let m = Coded::new(Code::NotAFile).path("path", Path::new("C:\\x\\y.gguf"));
        assert_eq!(m.to_json(), serde_json::json!({ "code": "not_a_file", "params": { "path": "C:\\x\\y.gguf" } }));
        assert!(m.missing().is_empty());
        assert_eq!(Coded::new(Code::CopyNoSpace).missing(), vec!["dir", "needed", "available", "reserve"]);
    }
}
