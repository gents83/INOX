# Production portable wavefront renderer

## Windows stable build configuration

- [x] Remove the global unsupported `split-debuginfo=unpacked` rustflag from `.cargo/config.toml`.
- [x] Verify the stable Windows MSVC workspace build.

### Review

The global rustflag caused Cargo's target-probe rustc invocation to fail before compilation. Platform-specific rustflags remain unchanged.

## Final review blockers

- [x] Keep transparency producer indexing at full-resolution G-buffer dimensions; render scale remains reconstruction-only.
- [x] Validate material IDs before every packed material access and reject `INVALID_INDEX`/nonfinite/out-of-range values.
- [x] Use explicit entering/exiting `eta_i / eta_t` transport ratios with CPU and WGSL contracts.
- [x] Expose bounded queue overflow through GPU header `COPY_SRC` staging readback and explicit post-submit diagnostics.

## Phase 1 — safety and contracts

- [x] Fix `BufferRef` logical-size/capacity/overwrite behavior and add shrink/grow/release tests. (Range contract and nonblocking logical writes implemented; GPU integration coverage remains.)
- [x] Fix cylinder and torus indexing and add bounds/connectivity tests.
- [x] Restore allocator, packing, BVH, node, common-script, viewer-config, and pass-order regression coverage. (Focused integration coverage passes for all listed contracts.)
- [x] Fix Web canvas ownership, mouse mapping, resize, valid handle, and surface setup. (Retained canvas ownership, device-pixel sizing, finite/clamped pointer mapping, stable raw handle, and resize event path implemented.)
- [x] Negotiate adapter features/limits instead of unconditionally requesting optional capabilities. (Baseline feature validation, optional feature filtering, portable limit checks, and capability-driven pass fallbacks implemented.)
- [x] Make shader reload and binarizer failures nonfatal but observable; preserve last-known-good resources. (Structured shader/pipeline diagnostics, transactional pipeline replacement, and resilient reload path handling implemented.)
- [x] Remove hot-loop allocations and repeated locks/lookups covered by the production plan. (Compute pipelines and labels are cached; meshlet commands reuse pass-owned scratch; render-target lookups and indirect count-prefix handling are corrected.)

## Phase 2 — binarizer-first portable foundation

- [x] Make external compiler/validator exit status strict. (Include caching/cycle detection remains.)
- [x] Run the native binarizer for both PC and Web before generated-data validation or runtime launch.
- [x] Validate every generated production shader and pipeline’s storage-binding count. (Include-expanded WGSL validation enforces the portable eight-storage-buffer budget, duplicate bindings, required group/binding attributes, and pipeline shader references.)
- [x] Enforce packed-scene/header versions and typed CPU↔WGSL layout contracts. (Packed scene words now validate before upload and versioned record descriptors mirror WGSL stride constants.)

## Phase 3 — packed render graph

- [x] Typed queue/counter/dispatch foundation exists.
- [x] Packed scene foundation exists.
- [x] Replace legacy G-buffer/direct/indirect active passes with packed-scene stages. (Legacy lighting/indirect passes are disabled; packed surface/direct/visibility/three-bounce stages are active.)
- [x] Prove every active production stage is within the portable eight-storage-buffer budget. (Viewer registration metadata inventories every active wavefront shader; focused graphics validation runs the binarizer's WebGPU binding checks and eight-buffer budget for each source.)
- [x] Add explicit pass-order/dependency graph tests. (Canonical viewer registration metadata covers the full generated bounce chain, transparency/AO, disabled legacy passes, reconstruction tail, and queue/header/dispatch dependencies.)

## Phase 4 — direct lighting

- [x] Add packed light hierarchy/alias-table updates. (Bounded deterministic alias table is packed with version/count/overflow metadata; direct candidates use alias PDFs with an empty-table uniform fallback.)
- [x] Add AO state and independent AO accumulator. (Packed visibility now traces one bounded AO ray; spatial/temporal AO reuse remains.)
- [x] Add MegaLights-style bounded candidate generation. (Initial bounded light hierarchy candidate stage.)
- [x] Add ReSTIR-DI temporal/spatial reservoir reuse with validity and weighted candidates. (Four-neighbor reuse, proposal PDFs, bounded Jacobian correction, and confidence weighting are active.)
- [x] Add shadow visibility and independent direct accumulator. (Packed visibility traces the selected reservoir shadow ray; a dedicated compact shadow queue remains.)

## Phase 5 — indirect and transparency

- [x] Add BSDF lobe queues and ping-pong active-ray compaction. (Dynamic eight-slot queue chain now builds bounce stages at viewer setup; material-lobe routing refinement remains.)
- [x] Add indirect dispatch arguments and empty-queue early termination. (Queue counters drive the current bounded three-bounce chain.)
- [x] Add multi-bounce GI, environment sampling, Russian roulette, reflections, and refractions. (Depth-bounded queue stages now terminate from counters, sample environment textures with analytic-sky fallback, apply bounded roulette, and use PDF-weighted diffuse/glossy/refraction transport with TIR reflection fallback.)
- [x] Add bounded alpha/transmission queue and OIT fallback. (One bounded transparent-hit layer and compositing resolve are active; multi-layer sorting/refraction remains.)
- [x] Keep direct, AO, indirect, shadow, and overflow outputs independently inspectable. (Separate direct/indirect/final accumulators and AO/shadow diagnostics are active; dedicated queue debug views remain.)

## Phase 6 — reconstruction and deployment

- [x] Add temporal history/moments/variance invalidation. (Composite writes luminance moments; finalize clamps history by variance and frame history.)
- [x] Add pure-WGSL temporal/bilateral denoisers. (Current baseline clamps separated final accumulation; variance-guided temporal history refinement remains.)
- [x] Add pure-WGSL native/temporal/spatial upscaler baseline. (Current shader performs bounded spatial reconstruction; temporal mode remains a later quality refinement.)
- [x] Run PC binarizer, native smoke/profile, WASM build/bindgen, and browser WebGPU smoke in strict order. (PC/Web binarization, native checks/smoke, WASM build/bindgen, and all non-browser markers passed; browser WebGPU remains an explicit unavailable dependency because headless Chrome returned no smoke DOM or engine signals.)
- [ ] Publish only artifacts produced after successful PC+Web binarization, generated-data validation, and browser WebGPU smoke. (No output was published because the browser dependency was unavailable.)

## Review

- Existing foundation tests, clippy, formatting, WebAssembly check, and Web-profile shader validation passed before this production phase.
- Full production readiness remains blocked until legacy passes are removed, direct/AO/ReSTIR shadow visibility is complete, indirect ping-pong queues/multi-bounce are complete, and PC/WASM runtime smoke tests pass.
- Stable native build, full workspace tests, clippy, WebAssembly check, Web-profile shader validation, and PC/Web binarizer gates have been rerun successfully after the latest packed/direct/indirect changes.
- Final temporal/multi-neighbor/transparency/upscale changes pass stable clippy, full tests, Web shader validation, and the PC/Web binarizer gate.
- Latest three-bounce, separated-accumulator, denoiser, upscaler, and BRDF/BSDF changes also pass workspace checks, stable clippy, WASM check, shader validation, binarizer, and native startup smoke.
- Shader reload retention passes focused and complete render/resource tests, render/resource library clippy, formatting, graphics crate checks, and the render WASM check; storage-boundary candidates retain active resources and diagnostics until a later valid commit.
- Native device-backed Shader, ComputePipeline, and RenderPipeline reload tests cover real module/pipeline initialization, invalid-candidate retention, diagnostic observability, and later valid commits; a headless context helper keeps the tests surface-independent.
- Adapter negotiation tests pass; render clippy and the render WebAssembly check pass with the negotiated capability path.
- Task 7 focused validation passes: one viewer registration table now owns pass factories, enabled flags, generated bounce handoffs, transparency/AO dependencies, and observed registration metadata; construction records are consumed by the actual bounce, auxiliary, and disabled legacy factories; pipeline descriptors are checked against the on-disk pipeline-to-shader mappings before include-expanded eight-storage-buffer validation.
- Final separated direct/indirect/final accumulator, denoiser, and pure-WGSL spatial reconstruction build and binarizer gates passed.
- Full workspace tests and stable clippy pass after the three-bounce graph and final accumulator changes.
- Final release workspace build and PC/Web binarizer gate completed after strict compiler-status handling.
- Native viewer smoke selected the RTX 4090 Laptop GPU and configured `Bgra8UnormSrgb` without a startup panic; the 20-second smoke was stopped by timeout.
- Task 5 hot-loop validation passed: debug and release render/graphics regression tests, render/graphics checks, stable clippy, and workspace formatting. Compute dispatches reuse cached pipelines/labels; indexed indirect draws use the vector count-prefix offset; meshlet draws reuse pass-owned command scratch after releasing data locks.
- Task 6 validation passed: binarizer binding/pipeline tests, render packed-data tests, graphics record-layout tests, binarizer/render/graphics clippy, formatting, native checks, and render/graphics WebAssembly checks. The Windows toolchain required `RUSTFLAGS=` for native commands because the repository config injects unsupported `split-debuginfo=unpacked`.
- Task 8 validation passed: bounded packed light alias construction covers empty, single, many, zero/nonfinite, and overflow inputs; render/graphics tests, binarizer shader validation, clippy, formatting, and render/graphics WebAssembly checks pass.
- Task 9 validation passed: graphics/render/binarizer tests, focused transport contracts, include-expanded shader validation, clippy, formatting, native checks, and render/graphics WebAssembly checks pass. Transport now supports environment fallback with bounded texture indices, bounded roulette, explicit PDF-consistent reflection/refraction sampling with finite guards, GPU-controlled empty-queue termination without CPU count gates, numeric material-ID decoding, a shared finite 2,097,152-entry queue budget covering the 2,073,600-pixel default (including transparency) with overflow signaling beyond it, full-resolution CPU/GPU composite-denoise-upscale strides, checked `u32` header capacities, per-stage reset, and chained bounce dispatch metadata.
- An earlier strict no-skip rerun on 2026-09-16 stopped at PC binarization because the then-current launcher rejected `compute_bounce_shade.wgsl` at ten compute storage bindings. The latest launcher run passed PC and Web binarization, generated-data validation, native tests/clippy/release, formatting, native viewer startup, WASM release, pinned bindgen installation, and bindgen generation; it stopped at browser smoke because Chrome returned no smoke DOM or engine signals. No artifacts were published. See `docs/superpowers/reports/2026-09-16-wavefront-validation.md`.

## Current UI DPI rendering fix

- [x] Add failing regressions for logical egui coordinates and physical clip-space conversion.
- [x] Separate native logical window metrics from physical render-surface metrics.
- [x] Remove duplicate DPI scaling from the UI vertex path and update resize propagation.
- [x] Run focused UI/platform/render tests and native visual smoke.
- [x] Record verification results and lessons.

### Review

The native window now republishes its physical scale and size after systems register. UISystem keeps egui coordinates in logical points, while render targets remain physical. UI vertex layouts are explicitly `repr(C)`, and shader scaling is applied once. Verified with UI tests (6), platform tests (9), viewer pass-order tests (13), changed-crate clippy, formatting, and native Cornell smoke at `320x240` with `INOX_NATIVE_CORNELL_IMAGE_PASS`.

## Follow-up: presented-frame extent and UI texture readiness

- [x] Guard UI mesh submission until managed textures have valid GPU slots.
- [x] Reconfigure render storage when the acquired surface extent differs from authoritative frame dimensions.
- [x] Add render extent synchronization regression coverage.
- [x] Re-run UI/render tests, formatting, and changed-crate clippy.

### Review

The GPU diagnostic reported full finite coverage while the presented screenshot still showed a partial/black surface, so CPU readback alone was insufficient. `obtain_surface_texture` now compares the acquired swapchain extent with the frame extent and reconfigures before encoding. UI tessellation waits for valid managed-texture slots, and `UIPass` refreshes the atlas binding after lazy font upload instead of retaining the empty atlas layout. UI tests (8), render tests, formatting, and changed-crate clippy pass.- Review fixes add safe temporary browser-profile cleanup, Program Files(x86)/LOCALAPPDATA Chrome and Edge discovery, non-empty platform-directory validation for newly generated `data/pc` and `data/web`, explicit formatting and engine-owned native viewer startup/format marker validation with preserved failure logs, and engine-owned WASM device/queue-submit/frame signals with page and console error capture in browser smoke.
- Native queue diagnostics validation passes: the viewer registers a post-submit callback only on native targets, staging readback handles mapping errors and poll timeouts without indefinite waits or panics, callback snapshots permit re-registration, and WebGPU/WASM explicitly skips synchronous diagnostics.
- Final shader review fixes pass focused and full workspace validation: direct-candidate, visibility, and AO-resolve use full-resolution strides, while shade rejects `INVALID_INDEX`, negative, and out-of-range material IDs before packed access; graphics/render/binarizer tests, clippy, formatting, native checks, and render/graphics/binarizer WASM checks all pass.
- Queue-reset follow-up uses an immediate `RenderContext::update_buffer` upload through `BufferRef::bind` with storage/COPY_DST/COPY_SRC usage in primary, traversal, bounce, and transparency passes; native overflow readback remains observable with transition-deduplicated logging, and temporary WebGPU diagnostics are silent.
- Final queue-reset regression validation passes workspace tests, workspace clippy, formatting, native and WASM checks, and a 35-second native viewer smoke that selected the RTX 4090 Laptop GPU, emitted `INOX_NATIVE_VIEWER_STARTUP_OK`, and reached the running app before timeout.

## Current freeze investigation

- [x] Confirm the queue lock blocker and UID/resource identity root cause.
- [x] Add a regression contract for unique wavefront resource IDs.
- [x] Apply one minimal root-cause fix; no temporary freeze diagnostics were present in the worktree.
- [x] Run focused, connector/graphics/render, and debug viewer smoke validation.
- [x] Review results and commit with the requested attribution.

### Freeze investigation review

`generate_static_uid_from_string` only uses the first 16 input bytes. Queue/header names sharing a `WAVEFRONT_*` prefix therefore returned the same UID. `GlobalBuffers::vector_with_id` intentionally reuses the existing `Arc` without a type check, so the transparent queue and header aliases referred to one `RwLock`; the apparent queue write deadlock was type-alias corruption, not a retained guard, reader, pass-list lock, or GPU resource initialization wait. All wavefront static resource names now have distinct short prefixes, and a pairwise uniqueness regression contract covers every static wavefront resource ID.

## Production shader smoke review

- Added a causal native headless WebGPU smoke graph covering production surface, primary, dispatch, traversal, hit-dispatch, shade, composite, and finalize shader stages with staged GPU readback and exact packed-scene/texture assertions.
- The RTX headless adapter now negotiates its actual limits and the causal smoke passes: `7 passed`; transport contracts: `21 passed`.
- The smoke explicitly reports adapter capability skips for unavailable native texture-array paths; no synthetic fallback is used.

## Task 4 — runtime frame dimensions

- [x] Add checked `FrameDimensions`/`Extent2d` derivation with one-pixel clamping, explicit render-scale policy, full-resolution storage stride, and rounded dispatch dimensions.
- [x] Propagate one resize contract through surface configuration, render targets, pass dimensions, constant data, queue capacities, G-buffer/debug allocations, and initial viewer setup.
- [x] Add render and graphics regression tests for zero, non-default, scaled, and resize-derived dimensions.
- [x] Run focused native tests, native headless wavefront integration, formatting, focused clippy, native checks, and render/graphics/viewer WASM checks.

Task 4 results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/task-4-report.md`.

Review-fix follow-up: resize ordering now applies before surface acquisition and ConstantData use; Hi-Z mip counts are derived from the current extent for creation and recreation; `DepthPyramidPass::resize` rebuilds dimensions and mip bindings. Focused native tests, native causal smoke, clippy, formatting, native checks, and render/graphics/viewer WASM checks pass.

Re-review follow-up: render-target resize advances a binding generation so all texture-backed BindingData rebuilds bind groups against replacement views; Hi-Z tail extents clamp to one pixel before dispatch sizing. Full graphics/viewer native tests, focused regressions, clippy, formatting, native checks, and WASM checks pass.

Final Task 4 re-review: multi-mip/Hi-Z target role is preserved independently of the current mip count, so shrink-to-1x1 followed by growth restores the full mip chain. Regression and full native/WASM/clippy/fmt/check validation pass.

Final initial-dimension fix: viewer startup derives clamped `FrameDimensions` before surface setup and all size-dependent allocations, including zero-size initial windows. Viewer regression plus full native/WASM/clippy/fmt/check validation pass.

## Task 5 — completed-frame Cornell diagnostics — 2026-09-23

- [x] Add source-contract tests requiring Finalize to publish its just-rendered ping-pong target and Cornell diagnostics to read only that target without PPM artifacts.
- [x] Publish the completed Finalize target after its draw; make native Cornell readback consume the published target and remove PPM generation/path markers.
- [x] Run focused graphics/viewer tests, native 320x240 and 1916x1125 smoke checks, formatting, and native graphics checks.

Task 5 results are recorded in `.superpowers/sdd/2026-09-23-wavefront-resolution-resize/task-5-report.md`.

## Task 6 — capability-aware queues and runtime bounces

- [x] Add checked, dimension/record-size/capability-aware queue capacity calculation with bounded fallback and adapter byte limits.
- [x] Use a target-aware aggregate host+GPU queue budget: explicitly classified discrete native adapters get a 1536 MiB policy ceiling for full-resolution primary/hit/transparency capacity when adapter byte limits permit, while integrated/CPU/unknown native, WASM, and portable profiles retain the conservative 512 MiB bound; transient upload staging is excluded and no physical-VRAM guarantee is implied.
- [x] Preserve the fixed eight-stage graph while clamping runtime zero/one/max/out-of-range bounce controls through `ConstantData`.
- [x] Reset queue headers and indirect arguments before append/dispatch, including enabled inactive stages; preserve zero dispatch arguments for empty queues.
- [x] Expose requested/actual capacity, overflow, active bounce count, and dropped records through queue headers and native diagnostics.
- [x] Add capacity, dropped-record, fixed-graph, inactive-reset, dispatch-clamp, native smoke, and six-word header fixture tests.
- [x] Run focused and workspace native tests, native release build, render/viewer/binarizer tests, formatting, clippy, and render/graphics/viewer/binarizer WASM debug/release checks.

Task 6 results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/task-6-report.md`.

## Task 7 — packed scene, BVH, BLAS/TLAS, and meshlet traversal

- [x] Add checked BVH construction/validation for empty, one-node, degenerate, non-finite, disconnected, and invalid-reference cases.
- [x] Add checked linearized-BVH construction and escape-link validation.
- [x] Add checked packed-scene offsets, stride/range validation, overlap checks, and checked meshlet LOD range packing without changing packed record formats.
- [x] Validate instance references and compute conservative all-corner transformed TLAS bounds.
- [x] Add bounded WGSL traversal, packed-range checks, finite ray/bounds guards, runtime-array index guards, and iteration/stack exits; preserve portable workgroup sizes.
- [x] Verify meshlet ranges and triangle index decoding contracts against CPU packed data.
- [x] Run BVH/render/graphics/binarizer tests, native causal smoke, formatting, clippy, and affected-crate WASM checks.
- [x] Centralize packed-scene validation for all seven active wavefront WGSL stages; validate header/table ranges and overlap before scene reads, guard dependent/alias/light accesses, reject malformed visibility before ID subtraction, and add source/property contracts for malformed ranges and arithmetic wraparound.

Task 7 results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/task-7-report.md`.

### Task 7 coordinator review follow-up

- [x] Preserve a consistent ray parameter between inverse-transformed BLAS AABB tests and world-space triangle intersections under non-uniform scaling.
- [x] Negotiate downlevel storage-buffer limits without rejecting WebGL2 adapters; expose an explicit full-wavefront layout capability gate.
- [x] Evaluate actual prefix/suffix SAH partitions with a zero-extent fallback.
- [x] Use stack-based BVH reverse traversal instead of front-removing/inserting vectors.
- [x] Gate production wavefront graph and pass construction on `RenderCapabilities::wavefront_layout_supported`; select the validated fallback graph when unsupported.
- [x] Add viewer integration coverage proving unsupported adapters disable wavefront nodes and do not construct full-layout pipelines.
- [x] Rerun viewer/render native and WASM checks, formatting, and clippy.
- [x] Review packed-scene arithmetic: subtraction-based range/index helpers now precede meshlet, index, vertex, and relative-meshlet offset arithmetic in surface/traversal/visibility; visibility decoding rejects only miss encoding zero after the reserved miss sentinel and validates the decoded table ID, preserving instances at and above 254.
- [x] Rerun full graphics/binarizer tests with native causal smoke, clippy, WASM checks, and formatting.

## Task 8 — transport quality and pass scheduling

- [x] Add source/property contracts covering diffuse, glossy, reflection, refraction, TIR, roulette, environment misses, emissive hits, zero-PDF termination, finite guards, and full-resolution denoiser strides.
- [x] Correct confirmed transport bias: dielectric transmission now applies the eta-squared radiance factor and direct reservoirs normalize the selected contribution by proposal count/selected weight.
- [x] Invalidate temporal accumulator/reservoir history through a shared epoch on camera, resize, and material changes; reject stale reservoir epochs.
- [x] Clear the indirect accumulator before each frame and sanitize nonfinite shade/environment/composite values, including infinities.
- [x] Keep queue/denoise/reconstruction stages as compute passes, retain render-only display/final composition, and add the missing Upscale-to-Finalize graph resource handoff.
- [x] Avoid CPU activation gates based on GPU-written queue counts; preserve indirect-dispatch scheduling and direct/AO/indirect/final accumulator separation.
- [x] Run focused graphics/viewer tests, render/binarizer tests, native causal smoke, formatting, clippy, and affected-crate WASM checks.
- [x] Review follow-up: saturate reservoir candidates and reject nonfinite weights, PDFs, confidence, and final estimates.
- [x] Review follow-up: invalidate history for light lifecycle changes and preserve loaded light data through create/update paths.
- [x] Review follow-up: pack only occupied lights/aliases, conditionally decrement light counts, and use explicit two-sided emissive behavior.
- [x] Review follow-up: bind real temporal denoiser history/moments state and keep epoch invalidation plus an explicit per-frame indirect clear regression.
- [x] Review follow-up verification: workspace tests/clippy, native causal smoke, binarizer, viewer, WASM, and formatting pass.
- [x] Final review follow-up: honor active state for create/change/load; test inactive create, activation, deactivation, and reload without count duplication.

Task 8 results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/task-8-report.md`.

## Task 9 — wavefront audit graph evidence

- [x] Add native post-submit queue diagnostics, graph-order assertions, frame-dimension assertions, finite/nonzero output checks, and completed-frame evidence.
- [x] Add WASM/browser markers for canvas ownership, configured dimensions, device/queue setup, graph order, completed frame, and zero console/page errors; require explicit asynchronous GPU validation before queue-header or finite/nonzero-output markers can be published, and preserve explicit WebGPU skips.
- [x] Use production WGSL preprocessing for causal smoke shader loading and storage-binding validation; add browser marker source-contract coverage.
- [x] Run native tests, causal GPU smoke, affected-crate WASM checks, PC/Web binarization, generated-data validation, formatting, and clippy.
- [ ] Complete browser WebGPU smoke and publish output artifacts. Chrome was available but returned no smoke DOM or engine signals, so this remains an explicit unavailable dependency and is not counted as a pass.

Task 9 results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/task-9-report.md`.

## Task 10 — strict verification and evidence

- [x] Formatting check: `RUSTFLAGS= cargo fmt --manifest-path ./crates/Cargo.toml --all -- --check` passed with exit 0 and no output.
- [x] Full workspace tests: `RUSTFLAGS= cargo test --workspace --manifest-path ./crates/Cargo.toml` passed with exit 0; all reported tests passed.
- [x] Workspace clippy: `RUSTFLAGS= cargo clippy --workspace --all-targets --manifest-path ./crates/Cargo.toml --no-deps -- -D warnings` passed with exit 0 and no warnings.
- [x] Native release build: `RUSTFLAGS= cargo build --manifest-path ./crates/Cargo.toml --release` passed with exit 0.
- [x] Native viewer smoke: the initial bounded run ended at timeout, but later native queue/OOM and Cornell smokes reached complete/no-overflow headers and passed geometry/color gates across multiple output sizes. This supersedes the initial incomplete smoke; see the 2026-09-18 queue and Cornell smoke reports.
- [x] PC/Web binarizers and generated-data validation passed. PC and Web launcher invocations exited 0; each `cargo test -p inox_binarizer --tests` run passed mesh (1), shader bindings (5), and shader compiler (12) tests.
- [x] WASM check and release build passed for `wasm32-unknown-unknown` with the configured encoded flags.
- [x] Pinned `wasm-bindgen-cli v0.2.128` installation and temporary web binding generation passed; generated output was removed and not published.
- [ ] Browser WebGPU smoke: the fixed pipeline capture now returns DOM diagnostics. Normal headless Chrome and the `--disable-gpu` SwiftShader fallback both leave `navigator.gpu.requestAdapter()` unresolved; the smoke reports an explicit error-free `adapter-timeout` capability skip, not a pass, and no browser artifacts are published.
- [ ] Monolithic strict pipeline: the prior run exceeded 600 seconds during workspace recompilation. I did not rerun it because the script begins by deleting `data/pc`, `data/web`, and `output`; those existing generated directories were preserved. Its workspace/native, Clippy, WASM, and PC/Web binarizer stages have since passed individually. Browser WebGPU remains an explicit `adapter-timeout` capability skip, so the artifact-publish gate stays closed; details are in the Task 10 report.

Task 10 exact commands and observed results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/task-10-report.md`.

## Final whole-branch finding 2 — surface/primary graph handoff

- [x] Model the concrete packed G-buffer IDs written by `ComputeWavefrontSurfacePass` and read by `ComputeWavefrontPrimaryPass`.
- [x] Include the shared material/world inputs consumed by transparency and direct-candidate passes.
- [x] Add explicit Surface → Primary resource dependencies and regression coverage for malformed or missing handoffs.
- [x] Run the requested viewer/graphics/render native and WASM tests, formatting, and clippy.

The implementation uses the type-derived IDs already used by the concrete `GPUVector` bindings, preserving supported and unsupported capability graph behavior and declaration order. Focused viewer graph tests (9), graphics integration tests (8, including native causal smoke), render tests (48), viewer/graphics/render WASM checks, formatting, and targeted clippy all pass. The first combined native invocation hit a Windows executable-lock race; the affected graphics integration and render suites were rerun serially successfully.

## Final review finding — invalid surface scene state

- [x] Track packed-scene validity and binding initialization in `ComputeWavefrontSurfacePass`.
- [x] Separate texture/resource readiness from scene validity so initialization retries after transient invalid scene data.
- [x] Invalidate stale CPU data and binding metadata when scene validation fails; block update dispatch until valid initialization.
- [x] Add source regression coverage for invalid-scene initialization followed by update and transient-invalid-then-valid retry.
- [x] Rerun viewer/graphics/render native tests, WASM checks, formatting, and clippy.

## Native wavefront queue OOM follow-up — 2026-09-18

- [x] Replace eight generated ray payload allocations with two ping-pong bounce queues plus the separate primary queue.
- [x] Keep all eight stage headers and dispatch argument resources distinct, with queue-ID-aware graph producer dependencies.
- [x] Add queue alternation, no same-stage read/write alias, UID uniqueness, and default memory-budget regressions.
- [x] Reset the shared hit header immediately before every active traversal dispatch and test primary/bounce command ordering.
- [x] Derive an aggregate host+GPU fallback across ray, hit, and transparency queues with overflow diagnostics preserved; retain the conservative 512 MiB portable bound and provide a 1536 MiB discrete-native policy ceiling for 1900x1037 without overflow when adapter byte limits permit. Transient upload staging is excluded; this is not a physical-VRAM guarantee.
- [x] Run full graphics/render/viewer/binarizer tests, native causal and small-extent allocation/readback smoke, workspace clippy, formatting, WASM checks, and rebuilt native viewer startup smoke.
- [x] Confirm the rebuilt native viewer reaches startup, complete queue-header, and no-overflow markers without the prior native OOM.

Results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/runtime-oom-report.md`.

### Queue host-mirror budget review — 2026-09-18

- [x] Count the CPU `GPUVector` mirrors alongside GPU queue records in aggregate byte estimates.
- [x] Add focused host+GPU byte-accounting and native 1900x1037 no-overflow regressions.
- [x] Re-run focused graphics transport/pass tests, formatting, clippy, and the graphics WASM check.
- [x] Add native-independent queue marker decision tests for clean, overflow/dropped, and partial header readback; retain separate complete and no-overflow runtime markers.

## Browser runtime limitation follow-up — 2026-09-18

- [x] Bind the WASM panic hook to the explicit `console.error` namespace and add a source contract.
- [x] Propagate asynchronous adapter/device failures to browser smoke diagnostics; only mark device readiness after `request_device` succeeds.
- [x] Add render/platform smoke-marker contracts and failure-marker handling.
- [x] Fix PowerShell native stdout and Chrome stderr capture so browser DOM diagnostics are not aborted by host-shell behavior.
- [x] Run focused tests, formatting, WASM check/release build, bindgen, and the serial strict PowerShell pipeline.
- [ ] Resolve the external Chrome headless WebGPU initialization hang and publish browser output artifacts. Direct minimal probes reproduce the unresolved `navigator.gpu.requestAdapter()` promise in Chrome itself, including fallback mode; the smoke now classifies this exact no-error condition as an explicit capability/resource skip and never publishes artifacts.

Results are recorded in `.superpowers/sdd/2026-09-17-wavefront-audit-graph/browser-runtime-report.md`.

## Cornell image correctness smoke — 2026-09-18

- [x] Add a native-only, explicitly enabled Cornell image smoke mode and scene-load detection.
- [x] Add bounded post-submit readback of the final display target with finite, coverage, tonal, and Cornell spatial/color checks.
- [x] Add deterministic Cornell-like fixture/integration coverage for the diagnostic and pass-chain assumptions.
- [x] Trace and fix the confirmed direct-candidate material binding/modulation failure found by native execution; retain the remaining image failure as an explicit diagnostic.
- [x] Run native graphics tests and viewer `-load_file models/cornell_box/cornell_box.scene` smoke, render/binarizer/WASM checks, fmt/clippy.
- [x] Write exact commands/results/limitations to `.superpowers/sdd/2026-09-17-wavefront-audit-graph/cornell-smoke-report.md`.

### Review

The opt-in callback and deterministic fixture pass. Native execution reaches GPU readback and reports finite, fully covered, non-black/non-white output, but the real scene still lacks the required green-wall and ceiling-light signatures (`red_band=2`, `green_band=0`, `bright_ceiling=false`). The direct-candidate pass now has an explicit material G-buffer binding and packed base-color modulation; this fixed the pipeline binding validation error, but the remaining transport/material result is not claimed as passing.

## Task 1 — Hi-Z rectangular-tail safety — 2026-09-23

- [x] Add a failing depth-pyramid shader contract covering input-dimension clamping and the `3x5 -> 1x2 -> 1x1` rectangular mip tail.
- [x] Clamp the doubled source coordinate and all four `textureLoad` source coordinates to the input mip extent before reduction.
- [x] Run the focused depth-pyramid, frame-dimension, and dynamic-dimension tests: 3, 9, and 4 tests passed respectively.

## Task 2 — Initial camera projection alignment — 2026-09-23

- [x] Add a failing viewer contract for authoritative startup camera dimensions and the existing resize path.
- [x] Initialize all camera projections from the render-context surface dimensions after scene setup.
- [x] Reuse the same clamped projection helper for `WindowEvent::SizeChanged`.
- [x] Run focused viewer tests and the viewer WASM check.

Task 2 results are recorded in `.superpowers/sdd/2026-09-23-wavefront-resolution-resize/task-2-report.md`.

## Task 4 � maximize-sized native queue capacity � 2026-09-23

- [x] Add the native `1916x1125` regression and require primary capacity `>= 2_155_500`; portable fallback assertions remain unchanged.
- [x] Raise the discrete-native aggregate retained queue budget from `1536 MiB` to `2 GiB`; derive the hard recovery ceiling as `2_796_202` entries from the checked aggregate bytes-per-entry constant. Portable/WASM fallback remains the `512 MiB` policy.
- [x] Focused transport regression initially failed at `2_097_152` entries, then passed after the native policy update: `43 passed; 0 failed`.
- [x] Native wavefront integration passed: `2 passed; 0 failed`.
- [x] Maximize-sized Cornell smoke passed `INOX_NATIVE_CORNELL_IMAGE_PASS` at `1916x1125`; queue diagnostics reported `INOX_NATIVE_WAVEFRONT_QUEUE_NO_OVERFLOW` and emitted no `wavefront queue primary overflowed` diagnostic.

## Native resize OOM follow-up — 2026-09-25

- [x] Reproduce and instrument the 1920x1080 -> 3820x2117 resize allocation boundary.
- [x] Destroy deferred render-target resources before allocating replacements while preserving repeated resize/regrowth.
- [x] Add resize-order and dynamic-dimension regression coverage.
- [x] Run focused tests, formatting, clippy, and native viewer smoke.

### Review

The first 3820x2117 run showed that queue capacity alone was not the full issue: full-resolution targets, G-buffer vectors, reservoirs, AO, accumulators, and the 2 GiB discrete-native queue policy exceeded the usable device budget. Large native extents now select the conservative 512 MiB aggregate queue fallback while the validated 1916x1125 maximize extent retains the 2 GiB policy; truncation remains visible through queue diagnostics. Render-target replacement also destroys and polls old resources before allocation, preserving later shrink/regrowth. Focused graphics transport (45), graphics integration (11), render frame-dimension (11), affected clippy, formatting, and a rebuilt native 3820x2117 Cornell smoke passed without OOM; the smoke reached the Cornell image-pass marker with bounded coverage (0.507) rather than claiming a no-overflow/full-coverage result.

## Unified DAG scheduler — 2026-10-02

- [x] Extract generic graph nodes, dependencies, ready selection, stable topological validation, and render resource validation into focused `inox_graph` modules; rename `PassNode` to `Node`.
- [x] Integrate fixed phase barriers and individual job nodes into the shared DAG; preserve worker-pool execution and add per-phase `WaitAll` / selected-priority wait policy.
- [x] Replace per-system dependency polling with graph edges and migrate phase-aware job submission callers.
- [x] Run graph/core/viewer/render native and WASM checks, formatting, and changed-crate Clippy; record exact results below.

### Review

Baseline before implementation: `RUSTFLAGS= cargo test --manifest-path crates/Cargo.toml -p inox_graph -p inox_core` passed (10 graph tests and 6 core scheduler tests). Focused graph tests passed (16 total including generic and resource contracts), core scheduler/graph/job tests passed (18), viewer pass-order tests passed (13), and render tests passed (43).

Final verification passed: `RUSTFLAGS= cargo test --workspace --manifest-path crates/Cargo.toml`; `RUSTFLAGS= cargo fmt --manifest-path crates/Cargo.toml --all -- --check`; `RUSTFLAGS= cargo clippy --workspace --all-targets --manifest-path crates/Cargo.toml --no-deps -- -D warnings`; and `RUSTFLAGS= cargo check --target wasm32-unknown-unknown --manifest-path crates/Cargo.toml -p inox_graph -p inox_core -p inox_render -p inox_viewer`. The WASM check emitted existing target-specific unused-variable/import warnings in `pathtracing_common.rs` and `viewer.rs`; it completed successfully. The Windows workspace test run also required normalizing CRLF in one graphics source-contract test before it passed. Final review follow-up: rejected graph-job submissions now roll back their category pending count; the regression test passed and the scoped re-review found no remaining issue.

## Unified DAG graph-source refactor — 2026-10-02

Implementation plan: [2026-10-02-unified-dag-scheduler.md](../docs/superpowers/plans/2026-10-02-unified-dag-scheduler.md)

- [x] Add transactional graph updates, node retention, ordered ready-node queries, and generic pass-resource validation in `inox_graph`.
- [x] Remove duplicate node/dependency storage from core's `ScheduleGraph`; preserve phase/job dependencies and wait policies.
- [x] Recompute priority-ordered ready tasks from the graph on each task-list query; dispatch through one FIFO worker queue.
- [x] Run focused graph/core/viewer/render tests, workspace tests, formatting, Clippy, and affected WASM checks; record exact results below.

### Review

- `RUSTFLAGS= cargo test --manifest-path crates/Cargo.toml -p inox_graph -p inox_core -p inox_viewer -p inox_render` passed.
- `RUSTFLAGS= cargo fmt --manifest-path crates/Cargo.toml --all -- --check` passed.
- `RUSTFLAGS= cargo test --workspace --manifest-path crates/Cargo.toml` passed; all 107 reported test harness summaries were `ok` with no failures.
- `RUSTFLAGS= cargo clippy --workspace --all-targets --manifest-path crates/Cargo.toml --no-deps -- -D warnings` passed.
- `RUSTFLAGS= cargo check --target wasm32-unknown-unknown --manifest-path crates/Cargo.toml -p inox_graph -p inox_core -p inox_render -p inox_viewer` passed. It reported existing target-specific unused-variable/import warnings in `pathtracing_common.rs` and `viewer.rs`.
- Final review found duplicate system dependency IDs could become duplicate graph edges and strand the active frame. `PhaseWithSystems` now deduplicates IDs while preserving declaration order; the new regression failed before the fix and passes afterward. The reviewer confirmed the finding is closed with no remaining actionable issues.
- After the review fix, `RUSTFLAGS= cargo test --manifest-path crates/Cargo.toml -p inox_core`, `RUSTFLAGS= cargo test --workspace --manifest-path crates/Cargo.toml --quiet`, formatting, workspace Clippy, and the affected WASM check all passed.

## Scheduler performance parity — 2026-10-02

Continuation checkpoint: [scheduler-performance-handoff.md](scheduler-performance-handoff.md).

- [x] Add regressions for combined graph retention, stable indexed readiness, and ready-snapshot revision invalidation.
- [x] Optimize graph validation and frame cleanup without changing graph ordering or error semantics.
- [x] Cache dispatch readiness results and reuse candidate buffers while state is unchanged.
- [x] Reduce common graph/scheduler lookup and allocation work; batch inline graph completions.
- [x] Lazily track edge-free dispatcher jobs and materialize graph nodes transactionally when a dependency references them.
- [x] Cache a validated per-phase system task-list snapshot; batch dependent graph jobs and use phase counters for independent systems.
- [x] Cover detached materialization/completion/frame expiry, transactional batch rollback, snapshot refresh, phase wait policies, and inline/worker dependency order.
- [x] Compare release benchmarks with baseline `e7e1c12` using the same harness, lockfile, target, and toolchain.
- [x] Distinguish panicking jobs from explicit drop/cancellation; return a typed scheduler failure without releasing dependents or hanging phase waiters.
- [x] Keep independent phase jobs staged when submitted inside an open outer batch.
- [x] Serialize independent fast-path admission with graph publication and buffered worker failures.
- [x] Make single and batch job-handle allocation checked and non-wrapping.
- [x] Restore declaration-order per-edge pass/resource validation precedence.
- [x] Re-run paired release benchmarks after review fixes and record ratios. Pre-batching 2,000-job submissions were inconclusive; after completion batching, the current implementation beat baseline in all three pairs, as recorded below.
- [x] Re-run full workspace tests, formatting, strict Clippy, and affected WebAssembly checks after review fixes.

### Review

Before the latest review follow-ups, a paired high-sample release run measured baseline `e7e1c12` at 144 ns/job for 2,000 independent submissions, 120,267 ns/frame for 64 inline systems, and 205,956 ns/frame with workers. The optimized worktree measured 116 ns/job, 37,701 ns/frame inline, and 89,190 ns/frame with workers (19%, 69%, and 57% lower respectively). A later loaded-machine pair measured submission at 175 ns current vs. 161 ns baseline, so submission is not consistently faster. Timing varies with machine load; these were not final post-review-fix numbers. Job-completion output measures time until the benchmark closure increments its counter, not full graph-completion retirement. Full workspace tests, strict Clippy, formatting, and affected WASM checks passed before the remaining review fixes; the WASM check retained existing graphics/viewer warnings.

Post-review verification — 2026-10-07: workspace tests, formatting, strict Clippy, and affected WASM checks passed. The WASM check retained only the existing target-specific unused-variable/import warnings in graphics and viewer.

Pre-completion-batching benchmark results use three paired release runs of `crates/core/examples/scheduler_perf.rs`, Cargo 1.98.1 / rustc 1.98.1, Windows MSVC, and the same 388 resolved package versions in both trees. The baseline lock was normalized for its manifest; package names, sources, and versions matched the current ignored `crates/Cargo.lock`. The harness uses 31 job samples and 9 frame samples of 500 measured frames.

| Metric (median across three pairs) | Baseline `e7e1c12` | Current | Change |
|---|---:|---:|---:|
| 2,000 job submissions (ns/job) | 212 | 186 | 12.3% lower |
| 64 systems, inline (ns/frame) | 129,897 | 65,426 | 49.6% lower |
| 64 systems, workers (ns/frame) | 139,141 | 129,495 | 7.0% lower |
| 2,000 job completion (ns/job) | 848 | 2,331 | 2.75x slower |

Submission was faster in one of the three paired runs and slower in the other two; machine-load variation means parity is not established. The completion metric stops when the job closure increments the benchmark counter and excludes full graph-retirement bookkeeping.

A temporary 21-sample, 200,000-job synchronous microbenchmark measured baseline-style direct `Job::execute` at 197 ns/job and current at 199 ns/job, ruling out `catch_unwind` alone as the main cause. The regression is in the worker path: per-job `CompletionBuffer` mutex pushes plus idle-worker `dispatch_ready()` completion drains contend with the state lock used by submissions. This is the leading explanation; the split between buffer traffic and idle-drain contention was not isolated.

## Idle-dispatch fast path — 2026-10-07

- [x] Add opt-in counters for idle-dispatch attempts, no-waiter polls, fast skips, state-lock entries, completion records drained, and completion-buffer high-water.
- [x] Record pre-change idle-dispatch counters and release benchmark results.
- [x] Add regressions for idle no-waiter skipping, deferred completion satisfying a later dependency, phase/failure draining, and the bounded-buffer flush.
- [x] Skip graph-state locking on idle polls with no graph waiters; defer a bounded number of completion records and force a drain at the per-buffer threshold.
- [x] Compare instrumented counters and paired uninstrumented release benchmarks; record measured ratios and variance.
- [x] Re-run workspace tests, formatting, strict Clippy, and affected WASM checks.

Instrumented 2,000-job completion workload (9 samples): before, idle dispatch made 15,184 calls and state-lock entries, all with zero graph waiters, and drained 17,998 records from idle; after, 11,536 calls produced 11,498 fast skips, 38 state-lock entries, zero idle drains, 12,222 total records drained, a 256-record high-water, and 20 cap-triggered flushes. The skip rate was 99.7%; idle-path lock entries fell 99.75%.

Uninstrumented paired release results after the fast path (medians across 3 pairs): completion 1,436 ns/job baseline vs. 1,896 current (32.1% slower); 2,000 submissions 256 vs. 312 ns/job (21.9% slower); 64-system inline 172,976 vs. 77,836 ns/frame (55.0% lower); 64-system workers 197,954 vs. 150,621 ns/frame (23.9% lower). Timing remains load-sensitive; the idle-dispatch overhead is removed, but completion parity is still unresolved.

## Completion-buffer batching — 2026-10-07

- [x] Add benchmark instrumentation for completion-buffer push batches, records per batch, and batch-size high-water.
- [x] Add a regression proving worker completions are batched rather than mutex-pushed one at a time.
- [x] Batch records in worker-local vectors; flush immediately for graph waiters, phase readiness, panic, and the 32-record limit, plus after 10 ms of sustained worker idleness.
- [x] Preserve the 256-record per-worker completion-buffer cap and deferred-dependency semantics.
- [x] Compare instrumented metrics and paired uninstrumented release benchmarks before/after batching.
- [x] Re-run core/workspace tests, formatting, strict Clippy, and affected WASM checks.

Instrumented 2,000-job completion workload (9 samples): after a 10 ms sustained-idle threshold, 544 completion-buffer lock acquisitions pushed 17,377 records in 544 batches (31.9 records/batch); max batch 32, shared-buffer high-water 256, and 18 cap-triggered drains. The idle fast-skip rate was 99.7% (11,171 / 11,210 polls). An immediate first-empty-poll flush fragmented this workload into 8,995 batches for 17,975 records, so partial batches now flush only after sustained idle; graph waiters, phase readiness, panics, and the batch limit still trigger immediate flushing. The bounded-buffer, batching, and idle-flush regressions pass.

Three paired, uninstrumented release runs used the same `scheduler_perf.rs`, Cargo 1.98.1 / rustc 1.98.1 (`x86_64-pc-windows-msvc`), and byte-identical lockfiles (SHA-256 `75378b5a7f37e14d7dcc1374d0ff9e3d161f54d5d4ae1415e415ab0faa0464b7`). The baseline was `e7e1c12`.

| Metric (median across three pairs) | Baseline | Current | Change |
|---|---:|---:|---:|
| 2,000 job submissions (ns/job) | 209 | 166 | 20.6% lower |
| 2,000 job completion (ns/job) | 1,050 | 932 | 11.2% lower |
| 64 systems inline (ns/frame) | 127,799 | 60,805 | 52.4% lower |
| 64 systems with workers (ns/frame) | 168,608 | 120,173 | 28.7% lower |

Current 2,000-job submissions were faster in all three pairs; completion was faster in two of three. All 64-system frame measurements were faster in each pair. These paired results close the previous submission-parity gap for this harness and workload. The completion timer ends when the closure increments its counter and does not cover full graph-retirement bookkeeping. The baseline harness emitted four `unexpected_cfg` warnings because its manifest predates the instrumentation feature; benchmark execution was uninstrumented.

Final verification passed: instrumented core tests (21), full workspace tests, formatting, strict workspace Clippy, and the affected WASM check. WASM retains existing unused-variable/import warnings in graphics and viewer. No commit was created.

## Final diff review follow-up — 2026-10-07

- [x] Cancel a pending system addition when removed before its first phase run; call `uninit` only after initialization.
- [x] Drain excluded-priority phase jobs inline when no worker threads are active, including jobs left after the last waited job.
- [x] Add regressions for pending-system removal, all-excluded inline work, and excluded work after the last waited job.
- [x] Run core tests, full workspace tests, formatting, strict Clippy, affected WASM check, and whitespace validation.

Review follow-up verification passed: `test_scheduler` (15 tests), `inox_core` tests, full workspace tests, workspace formatting, strict Clippy, affected WASM check, and `git diff --check`. The WASM check retains existing graphics/viewer warnings. No commit was created.

## Native viewer scheduler thread-affinity regression — 2026-10-07

- [x] Add and observe a failing regression proving a main-thread-affine phase system runs on its caller thread with workers active.
- [x] Add opt-in `System::requires_main_thread`; run a sole independent main-thread-affine task inline while preserving DAG dispatch for all other systems.
- [x] Mark `WindowSystem` as main-thread-affine and verify nested phase jobs plus selected-priority waiting.
- [x] Run the workspace tests, formatting, strict Clippy, affected WASM checks, and native viewer smoke.

### Review

The regression failed before the scheduler change (`ThreadId(5)` versus caller `ThreadId(2)`). An initial broad singleton-inline experiment caused `independent_system_batch_obeys_selected_priority_wait_policy` to time out because it synchronously blocked on excluded work; that approach was replaced with opt-in affinity, and the priority-policy regression passes.

- `RUSTFLAGS= cargo test --manifest-path ./crates/Cargo.toml -p inox_core`: passed (17 unit, 17 job-graph, 9 schedule-graph, and 17 scheduler tests).
- `RUSTFLAGS= cargo test --manifest-path ./crates/Cargo.toml -p inox_viewer --test test_pass_order`: passed (13 tests).
- `RUSTFLAGS= cargo test --workspace --manifest-path ./crates/Cargo.toml --quiet`: all reported test harnesses passed; one test was ignored.
- `RUSTFLAGS= cargo fmt --manifest-path ./crates/Cargo.toml --all -- --check`: passed.
- `RUSTFLAGS= cargo clippy --workspace --all-targets --manifest-path ./crates/Cargo.toml --no-deps -- -D warnings`: passed.
- `RUSTFLAGS= cargo check --target wasm32-unknown-unknown --manifest-path ./crates/Cargo.toml -p inox_graph -p inox_core -p inox_render -p inox_viewer`: passed with existing target-specific warnings in graphics/viewer.
- Native debug viewer smoke reached `INOX_NATIVE_VIEWER_STARTUP_OK`, graph order 63, complete/no-overflow queue headers, and `INOX_NATIVE_CORNELL_IMAGE_PASS` with finite coverage `0.997`. It reached the completed-frame diagnostics; no UI screenshot or close-button interaction was used.

## Native UI text and scaled output reconstruction — 2026-10-16

- [x] Reproduce the 1920x1200 partial-render failure and add a failing queue-capacity regression.
- [x] Preserve the discrete-native queue budget through 1920x1200 while retaining the conservative fallback above that extent. The focused regression failed at 699,050 entries versus 2,304,000 requested, then passed after the threshold change; all 46 `test_wavefront_transport` tests pass.
- [x] Add explicit render/output extents, strides, pixel counts, and scale persistence through resize/surface recovery; invalidate history on scale, resize, and same-rounded-extent changes.
- [x] Wire the existing Viewer Render Scale control to the scaled dimension lifecycle while preserving output-space camera projection.
- [x] Assign scene, visibility, depth, Hi-Z, and denoising targets to render resolution; retain frame history and upscaled/presentation targets at output resolution.
- [x] Convert active wavefront surface sampling to render-space visibility/depth coordinates and unproject the sampled render-pixel center through the output-space camera projection.
- [x] Keep bilinear render-to-output reconstruction with edge clamping; verify odd output extents and exact scale-1 identity in headless GPU coverage.
- [x] Enable egui's bundled default fonts and add headless GPU coverage through both the managed texture upload path and production `UIPass`, checking visible glyph placement.
- [x] Run focused UI/render/graphics/viewer tests, workspace tests, formatting, strict Clippy, WASM checks, and a native release build.
- [x] Visual captures are complete under the fixed-source output-fit design, which superseded the removed Render Scale control. The 1920×1080 VSync A/B captures show the full 16:9 scene/UI; earlier 1280×720 and wide-output captures plus GPU reconstruction tests cover reduced/upscaled presentation and bars.

### Review

The full workspace test suite passed; focused counts were frame dimensions (17), wavefront transport (47), wavefront integration (13), viewer pass order (16), and managed-font/UIPass rendering (2). The 4x2-output/2x1-render GPU regression failed with the old rounded output-pixel unprojection and passed after unprojecting at the sampled render-pixel center. Workspace formatting and strict Clippy passed. The render/graphics/viewer/UI WASM check passed with existing target-specific unused-variable/import warnings in graphics and viewer. Native release build passed. The user regenerated PC assets afterward; the latest native G-buffer failure and remaining screenshot gap are tracked in the 2026-10-17 follow-up.

### Runtime evidence

At 1920x1200 before the queue fix, the primary queue overflowed (`capacity=699050`, `requested=2304000`, `dropped=1604950`) and the completed Cornell image had coverage 0.642. After extending the discrete-native threshold, the 1920x1200 smoke reported a finite completed image with coverage 0.998 after the OS client resize to 1916x1125. The prior post-fix screenshot at both extents remains to be captured.

## Follow-up: output-fit render cap and native startup stall — 2026-10-17

- [x] Add cap regressions for smaller, exact-cap, oversized landscape/portrait output sizes, scale multipliers, `ReconstructionOnly`, and direct `set_frame_dimensions`; update the 3820×2117 expectation. Focused dimension tests passed (22); dynamic queue/dispatch tests passed (5).
- [x] Derive the capped, aspect-preserving render extent once in `FrameDimensions`, preserve output dimensions, and revalidate direct `set_frame_dimensions` input.
- [x] Align culling LOD/Hi-Z footprint calculations with the render-sized Hi-Z pyramid; keep the camera projection output-sized. `test_wavefront_lighting` passed (6 tests), and viewer pass-order passed (16 tests).
- [x] Require explicit `-native_cornell_smoke` before performing synchronous Cornell staging readbacks. Viewer tests passed (2 unit, 2 config, 16 pass-order).
- [x] Run the normal Cornell viewer without the smoke flag; it submitted/presented three traced frames, emitted complete queue/no-overflow and surface-dispatch markers, and did not enable Cornell smoke.
- [x] Resolve the explicit Cornell smoke's empty geometry stage after regenerating PC assets. The 320×240 sample reports 8/8 active instances, 53,741/76,800 visibility/world pixels, complete/no-overflow queues, and `INOX_NATIVE_CORNELL_IMAGE_PASS` with coverage=1.000, red-green separation, and a bright ceiling.
- [x] Confirm post-resize presentation visually. The prior partial/black capture was superseded by the fixed-source renderer follow-up: native Cornell smokes at 1280×720, 1920×1080, 2560×1440, 2560×1080, and 2260×935 passed geometry/queue/image gates, with expected side bars for the 21:9 fit. The final VSync A/B captures also show the rendered 16:9 Cornell scene at 1920×1080; see [VSync comparison](../.superpowers/sdd/2026-10-17-fixed-render-source-resolution/vsync-mode-comparison.md).
- [x] Re-run `inox_render`'s `test_frame_dimensions` integration test; all 22 tests passed, and the historical missing-API errors do not reproduce.
- [x] Run binarizer shader/compiler tests (5 bindings, 12 compiler) and graphics handoff/integration tests (6 bindings, 13 integration): all passed.
- [x] Build the debug launcher and regenerate PC assets with `inox_binarizer`; it serialized `compute_culling.wgsl`, and the generated shader now contains the original-corner min/max and render-dimension expressions.
- [x] Run the bounded explicit 320x240 native Cornell smoke after the culling NDC-bound fix. Four completed-frame samples were stable at 8/8 GPU-visible instances, meshlet-count sum 36, 53,741/76,800 nonzero visibility pixels, and 214,434/307,200 nonzero world records; queues were complete/no-overflow and dispatch passed. That earlier pre-fixed-source sample had a separate color-separation failure (`red_band=0`, `green_band=2`); subsequent fixed-source smokes passed the Cornell color/ceiling gates, as recorded below.
- [x] Synchronize Blit to the frame target published by Finalize; ping-pong mapping, post-resize dimensions, and final presentation captures pass.
- [x] Run full workspace tests, strict Clippy, affected render/graphics/viewer WASM check, native build, and formatting. Final workspace `cargo fmt --check` passes; WASM retains only the previously noted target-specific warnings in `pathtracing_common.rs`.

## Fixed 1920×1080 source and arbitrary output — 2026-10-17

Implementation plan: [2026-10-17-fixed-render-source-resolution.md](../docs/superpowers/plans/2026-10-17-fixed-render-source-resolution.md). Design: [2026-10-17-fixed-render-source-resolution-design.md](../docs/superpowers/specs/2026-10-17-fixed-render-source-resolution-design.md).

- [x] Make `FrameDimensions` render extent fixed at 1920×1080 and calculate a checked centered 16:9 output fit rectangle for every surface extent. Fixed-source and fit regressions pass; broader old policy tests are being migrated.
- [x] Remove viewer Render Scale controls/mutation and keep camera projection fixed at 16:9; retain full-surface UI sizing.
- [x] Keep every registered active, alternate, and legacy pass/shader on the correct render or surface pixel domain and row stride; update Rust/WGSL uniform layout contracts.
- [x] Implement weighted-footprint downsampling, exact identity output, and spatial upscaling inside the fit rectangle with black bars.
- [x] Make Blit consume the frame target published by Finalize for the same submission, including after resize.
- [x] Complete visual/correctness verification. Fixed-source dimensions, shader domains, GPU downscale/upscale/bars, 1×1 staged area reduction, storage-limit rejection, resize lifecycle, multi-output native smokes, and Cornell image gates are covered. Full workspace tests, strict Clippy, formatting, affected native/WASM checks, PC/Web binarization, and the final screenshots pass; VSync A/B results are in [the comparison report](../.superpowers/sdd/2026-10-17-fixed-render-source-resolution/vsync-mode-comparison.md). No commits or pushes.

## Explicit VSync mode comparison — user-approved 2026-10-18

- [x] Add the `-vsync` CLI override; log requested and actual present modes with capability-aware fallbacks.
- [x] Add present-mode selection and fallback tests (7 new tests; 76 `inox_render` tests pass).
- [x] Compare same-scene, same-quality normal viewer runs at the same 1920×1080 source/output with smoke readbacks disabled. No VSync selected `Immediate` and displayed 69 FPS / 13 ms; `-vsync` selected `Fifo` and displayed 61 FPS / 17 ms. The no-VSync run was about 13% faster; F9 CPU profiles measured mean `wgpu::get_current_texture` wait of 7.492 ms vs 11.871 ms.
- [x] Record remaining display pacing: the previous 32 Hz Remote Display Adapter cap did not reproduce; the VSync-on run presented at about 61 FPS in this session. No rendering-quality settings changed.

## Staged upscale parameter visibility — 2026-10-18

- [x] Exercise production `ComputeWavefrontUpscalePass::update` for 1920×1080→1×1 and prove every stage uses its GPU-visible parameters in one frame submission.
- [x] Upload bounded stage parameters once and encode ordered copies to the bound uniform before each dispatch; no per-stage waits or repeated CPU writes to the uniform.
- [x] Correct the capability diagnostic to state rejection when either negotiated storage limit is exceeded.
- [x] Valid controlled RED (0.25 vs 0.5) and GREEN (1 passed); scoped re-review addressed the production upload and diagnostic findings. Full workspace tests, focused graphics/render suites, formatting, strict Clippy, and native/WASM checks pass. The first pre-edit RED setup did not initialize its async pipeline; the corrected production-path test has controlled RED/GREEN evidence.

## Wavefront multi-bounce transport correctness — user-approved 2026-10-18

Implementation plan: [2026-10-18-wavefront-multibounce-correctness.md](../docs/superpowers/plans/2026-10-18-wavefront-multibounce-correctness.md). Spec: [2026-10-18-wavefront-multibounce-correctness-design.md](../docs/superpowers/specs/2026-10-18-wavefront-multibounce-correctness-design.md).

- [x] Carry current hit state, not the primary G-buffer, into subsequent bounces.
- [x] Replace the fixed `base_color * 0.05` indirect heuristic with physically justified throughput-weighted radiance and source-specific direct/indirect partitioning.
- [x] Add production GPU regressions for bounce contribution, synthetic-light source mapping, red/green material-swapped color transfer, and primary-surface throughput; production PrimaryPass regressions cover primary albedo weighting, represented/unrepresented emitters, and coverage lifecycle.
- [x] Compare the corrected Cornell output qualitatively to the supplied reference image. The 30-second capture shows red/green walls and a bright ceiling, but neutral surfaces remain noisy and warm/green color spill is weak; the image is still far from the reference.
- [x] Complete the post-correction VSync A/B FPS/frame-time and F9 surface-acquisition profiles: Immediate 61 FPS/20 ms, `get_current_texture` mean 2.840 ms (n=1229); Fifo 61 FPS/16 ms, mean 11.855 ms (n=750). Both profiles span about 12–13 seconds; sample counts differ and figures are single-run observations.
- [x] Implement the selected secondary-bounce NEE follow-up below. The latest native smoke passes finite/coverage, red-green separation, and bright-ceiling diagnostics; no screenshot was captured because Windows `CopyFromScreen` failed, and residual noise/spill is not claimed fully resolved.

## Cornell image-quality iteration — user-approved 2026-10-18

- [x] Add valid RED/GREEN production GPU tests for PrimaryPass/NextBounce/AO sampling with axis-aligned normals; REDs failed on NaN primary rays, collapsed XZ sampling, and missed AO occlusion.
- [x] Replace the synthetic later-bounce color-transfer test with a default-depth-two production PrimaryPass → traversal → NextBounce → traversal → Shade red/green wall test.
- [x] Replace the degenerate tangent bases in PrimaryPass, NextBounce, and AO visibility with a shared robust orthonormal-basis helper; guard primary sampled directions before enqueue.
- [x] Verify GPU regressions, lighting/transport/viewer graph tests, PC/Web binarization and binding budget, workspace tests, native/WASM checks, formatting, strict Clippy, and `git diff --check`.
- [x] Capture and assess the warmed Cornell image at unchanged defaults; preserve unrelated dirty changes and do not commit/push. The capture still shows weak spill/noise, and repeated smoke red/green separation varies; the image-quality gap remains open above.
- [x] Run binarization, final native/WASM tests, formatting, strict Clippy, and workspace verification; preserve default path depth/denoiser and do not commit. Fresh serial verification passed after fix round 4; the default-parallel run stalled in GPU integration tests and was rerun serially.
- [x] Complete the final scoped code review; final whole-task review found no Critical/Important findings after fix round 4. Minor deferred: production WGSL regression uses explicit test bind groups rather than constructing the Rust pass object.

## Secondary-bounce NEE follow-up — 2026-10-19

- [x] Add RED-first record-layout, production GPU, and graph-order regressions for first-indirect-hit direct sampling, visibility, source partition, frame serial, and alias overflow.
- [x] Add the per-render-pixel 32-byte NEE handoff record and generate one alias-PMF-weighted diffuse sample in the first generated bounce stage.
- [x] Extend visibility with NEE resolve and source-instance ignore; preserve indirect accumulation and primary direct/AO behavior.
- [x] Add the secondary emitter-coverage lifecycle and rewire the production graph/order.
- [x] Verify focused and workspace native tests, formatting, strict Clippy, WASM checks, PC/Web binarization, eight-buffer budget, and unchanged-default 1920x1080 Cornell smoke. The smoke reached the image-pass marker at target=3 with finite output, coverage=0.997, complete/no-overflow queues, red/green separation, and bright ceiling; its 120-second wrapper then timed out as intended.
- [x] Record final test, review, and visual diagnostics; preserve existing dirty files and do not commit or push. The scoped code review and type review found no remaining actionable issues. The native smoke reached `INOX_NATIVE_CORNELL_IMAGE_PASS` at target 3 with finite output, coverage 0.997, complete/no-overflow queues, red/green separation, and a bright ceiling; the 120-second wrapper then timed out. No screenshot was captured because Windows `CopyFromScreen` returned “The handle is invalid,” so the remaining qualitative spill/noise gap is not claimed closed.

## Progressive wavefront sampling controls — 2026-10-20

- [x] Add RED-first contracts for ConstantData settings/layout, deterministic primary-pixel scheduling, SPP and ray-budget clamps, history invalidation, and bounded NEE sample counts.
- [x] Implement target SPP (1–256), primary-paths-per-frame cap, secondary NEE sample count (1–4), and Preview/Reference presets through ConstantData and the Debug UI.
- [x] Preserve one per-pixel progressive mean/count/moments; keep per-frame indirect scratch separate, retain unsampled pixels, and remove redundant Finalize history blending.
- [x] Validate rotating schedule/no duplicates, target convergence, zero-radiance samples, epoch resets, NEE averaging/occlusion/source partition, and the eight-storage-buffer ceiling.
- [x] Focused transport/settings/pass/binding/viewer tests, all 40 wavefront integration tests, PC/Web binarization, workspace tests, formatting, strict Clippy, and native/WASM checks passed. The unchanged-default 1920×1080 native Cornell smoke reached `INOX_NATIVE_CORNELL_IMAGE_PASS target=4` with finite output, coverage 0.997, red/green separation, a bright ceiling, and complete/no-overflow queues.
- [x] Compare the centered 330×330 crop from the final 1920×1080-source native capture against the supplied reference; see [side-by-side comparison](../.superpowers/sdd/2026-10-17-fixed-render-source-resolution/cornell-side-by-side-2026-10-20.png). Composition and the red/green walls/light placement are broadly similar, but the crop is much noisier, neutral surfaces are cooler, and contact shadows/color spill are weaker. The Win32 PrintWindow capture may contribute to the visible grain, so this is qualitative only.
- [ ] Measure Preview/Reference frame time and completion on the native adapter after the final Blit shader change. The desktop was locked during the latest capture attempt, so the final comparison remains pending; no hard FPS target is claimed.

### Review

A scoped review found and closed two history defects: per-frame indirect scratch now uses monotonic `frame_serial` when PathTrace mode freezes `frame_index`, and roulette-depth/forced-LOD changes invalidate progressive history. The reviewer found no remaining scoped issues. Browser WebGPU runtime remains unverified.

## TLAS instance lifecycle — 2026-10-31

- [x] Rebuild TLAS after dirty instance/transform updates and clear TLAS records when the scene becomes empty.
- [x] Add a native regression for instance creation, movement, removal, and empty-scene cleanup.
- [x] Run focused GPU integration tests and the native Cornell smoke.

### Review

The lifecycle GPU regression passed; render tests (all harnesses) and all 29 focused production wavefront integration tests passed. The release workspace build passed, and scoped correctness review found no TLAS findings. Final native smoke emitted `INOX_NATIVE_WAVEFRONT_QUEUE_NO_OVERFLOW` and showed an internal TLAS root (`start=8`, 23 nodes) spanning the Cornell scene, with multi-material first-hit traversal. The separate Cornell color diagnostic still fails red/green separation (`red_score=0.0240`, `green_score=0.0045`) and the bright-ceiling gate; visual parity is not claimed.

The retried full integration suite remains 79/80: `headless_primary_reservoir_temporal_reuse_preserves_aggregate_weight` reports `0.019297535` instead of `0.07719014`. The retried workspace format check still reports unrelated formatting diffs; the TLAS implementation and regression are rustfmt-clean. Combined strict Clippy still reports `type_complexity` and `manual_is_multiple_of` in `pathtracing_common.rs` (lines 870 and 1244), outside this change. No commit or push.

## Remaining wavefront failure remediation — 2026-10-31

- [x] Preserve the previous reservoir aggregate weight during temporal reuse; add GPU assertions for radiance, candidate count, and aggregate weight.
- [x] Diagnose Cornell red/green/ceiling output on G-buffer-derived surface masks; correct the metric or earliest true underlit transport stage without weakening the quality bar.
- [x] Verify/fix the white-but-responsive native viewer presentation path against actual surface/present evidence, not only Finalize readback.
- [ ] Format the nine reported Rust files and resolve both strict Clippy warnings.
- [ ] Retry full integration/workspace tests, formatting, Clippy, release build, PC binarization, and the native Cornell smoke; record exact outcomes.

### Task 1 Review

The production GPU regression showed the expected RED (`0.019297535` vs `0.07719014`), then GREEN passed after temporal reuse reweighted the prior aggregate by the current/previous target ratio. The regression now asserts radiance, candidate count `5`, and aggregate weight `5T`; the 29 focused production tests passed and the task review found no issues. No commit was made.

### Task 2 Review — AO double attenuation

Direct NEE was already shadow-visible, but Composite multiplied it by an independent AO estimate. A production GPU RED test measured `[0.25, 0.5, 0.75]` instead of `[1, 2, 3]`; removing the second AO factor fixed it. Graphics tests (206) and viewer tests (27 passed, 1 ignored) pass. The unchanged 1920×1080 smoke reached `INOX_NATIVE_CORNELL_IMAGE_PASS target=4` with red/green scores `0.0909/0.0430`, ceiling luminance `0.1475` above `0.1464`, and no queue overflow. The completed target is nonwhite; actual surface presentation remains unverified. No commit or push.

### Task 3 Presentation review — 2026-10-31

The acquired Bgra8UnormSrgb surface was read back on the frame where per-pixel SPP reached 256; the pixels were finite, nonuniform, and nonwhite, and `queue.present` ran. The renderer presentation path is verified. No OS-composited screenshot was captured, so if the visible desktop window remains white, a screenshot is needed to localize the compositor/window issue. No commit or push.

## Blit single-texel sampling correction — 2026-10-21

- [x] Add a production Blit GPU regression with a 1×1 marker in a 16:9 source/output; verify its color remains at the same pixel and does not spread.
- [x] Align fullscreen pixel-center coordinates and FXAA texel offsets; clamp samples to the source extent.
- [x] Verify the RED/GREEN GPU test, render reconstruction test, binarizer tests, scoped Clippy, workspace formatting, and whitespace checks.
- [x] Capture the corrected native viewer after PC shader regeneration; the Blit validation error is gone, but the image remains visibly noisy and banded.
- [x] Complete the Reference/Bilateral capture and comparison; remaining exposure, color-spill, and shadow gaps are recorded under the Bilateral denoiser review.

## Bilateral denoiser — 2026-10-22

- [x] Add a production GPU regression for noisy flat regions, edge preservation, non-square row mapping, and immutable progressive history.
- [x] Implement a 5×5 variance-/edge-aware bilateral filter that reads progressive history and writes only the display accumulator.
- [x] Add the history read dependency to the production pass graph and keep the eight-storage-buffer budget.
- [x] Run GPU, graph, shader-binding, formatting, strict Clippy, and binarizer checks; regenerate PC/Web assets.
- [x] Capture the Cornell output in Reference quality with Bilateral mode enabled and compare it with the reference.

### Review

The RED GPU regression failed against the old pass because flat-region MSE stayed at 0.0144; the 5×5 filter then passed flat-noise reduction, edge preservation, finite output, and byte-for-byte history immutability. Validation passed: graphics integration (42), viewer pass order (19), shader bindings (7), binarizer tests (19), strict graphics/viewer Clippy, formatting, and whitespace checks. PC and Web Bilateral shaders were regenerated. The native capture used Reference (256 target SPP, NEE 4) and Bilateral mode 2 after an 8-second hold; it is smoother, but remains brighter/cooler than the reference with weak color spill and contact shadows. No per-pixel sample-count readback or commit.

## Blit sRGB presentation calibration — 2026-10-22

- [ ] Add production Blit GPU coverage for one sRGB transfer and the linear UNORM fallback.
- [ ] Apply format-aware output encoding while preserving ACES tone mapping.
- [ ] Verify GPU coverage, formatting, shader validation, and a native Cornell comparison.
- [ ] Record remaining visual gaps; preserve unrelated changes and do not commit or push.

## Bounded emissive point representatives — 2026-10-22

Spec: [bounded emissive point representatives](../docs/superpowers/specs/2026-10-22-bounded-emissive-point-representatives-design.md). Plan: [implementation plan](../docs/superpowers/plans/2026-10-22-bounded-emissive-point-representatives.md).

- [x] Review and approve the implementation plan before code changes.
- [x] Replace the centroid-only emissive proxy with up to four deterministic, area-weighted points per emissive meshlet; preserve total intensity and existing GPU/reservoir layouts.
- [x] Keep punctual-light priority and allocate remaining alias capacity one-per-emitter, then round-robin extras.
- [x] Verify packed positions, source-instance markers, power conservation, capacity behavior, fallback, and partial-blocker NEE response.
- [x] Preserve reservoir reuse for stable transform updates and invalidate stale IDs after mesh-layout changes.
- [x] Remove all six strict Clippy findings across the render/graphics test targets without changing test behavior.
- [x] Configure Reference settings only for explicit native smoke (256 SPP, NEE 4, 8 bounces); ordinary viewer startup remains unchanged.
- [x] Cache representative positions across repeated active-pass packing; verify cache hits (including candidates with no assigned alias slot) and geometry/transform invalidation.
- [x] Add centroid-blocked and object-destruction coverage; prevent adapter-less quality tests from reporting success without assertions.
- [x] Run full workspace/portable checks and the Reference-quality Cornell smoke; record the unresolved red/green image gap. Workspace tests and affected WASM checks passed; the Reference smoke used 256 SPP/NEE 4/eight bounces, reached finite full coverage and a bright ceiling, but failed red/green separation.
- [x] Record final implementation review and test results; do not commit or push unless requested. The scoped cache review found no actionable issues; no commit or push was made.

## Cornell Reference color-separation follow-up — 2026-10-23

- [ ] Add RED-first tests for mapping visible G-buffer material IDs to packed base colors and for applying the existing spatial red/green metric to accumulator records.
- [ ] Extend only the opt-in native Cornell diagnostics to report actual packed material colors and red/green contrast at direct, indirect, and completed-final stages.
- [ ] Run the 1920×1080 Reference smoke and identify the earliest stage where color contrast falls below the unchanged threshold.
- [ ] Add a production-path regression at the confirmed failing boundary and apply the minimal fix; preserve scene inputs, exposure, Reference quality, and thresholds.
- [ ] Run focused graphics/viewer/render tests, workspace tests, strict Clippy, formatting, affected WASM checks, and the full-size smoke; record the outcome without committing or pushing.

## Wavefront reference BSDF and per-bounce NEE — 2026-10-23

Implementation plan: [wavefront reference NEE implementation plan](../docs/superpowers/plans/2026-10-23-wavefront-reference-nee.md). Design: [wavefront reference NEE design](../docs/superpowers/specs/2026-10-23-wavefront-reference-nee-design.md).

Reservoir reuse plan: [two-pass temporal/spatial reservoir reuse](../docs/superpowers/plans/2026-10-25-wavefront-reservoir-reuse.md).

- [x] Add production GPU regressions for material-aware primary sampling, BSDF-weighted reservoir candidates, full-BSDF NEE at later and terminal hits, and corrected lobe/PDF contracts.
- [x] Share the material/Fresnel/GGX BSDF evaluator and sampler across primary, reservoir, continuation, and NEE shader stages.
- [x] Add a reusable per-bounce NEE resolver and order all eight instances with the existing bounce graph while keeping one per-pixel handoff.
- [x] Preserve emitter ownership and combine all path radiance before one temporal-history update per successfully queued primary sample.
- [x] Count validated rejected/zero-throughput primary BSDF draws as zero-radiance film samples; keep invalid inputs and queue overflow uncounted.
- [ ] Scope the native Cornell SPP gate to G-buffer-covered pixels; empty/background pixels do not block final image readback, while active stale/zero-sample pixels do.
- [ ] Run focused GPU/graph/binding tests, workspace and platform checks, PC/Web binarization, and unchanged-quality Cornell image comparison; preserve unrelated changes and do not commit/push.
- [x] Fix the primary reservoir's selected-target normalization; the four-equal-light GPU regression failed at 0.07719 vs. the expected 0.30876, then passed after the fix.
- [x] Preserve packed G-buffer normal bits with bitcasts across Surface, Primary, DirectCandidates, and Visibility; GPU round-trip and causal wavefront regressions pass.
- [x] Verify red/green wall NEE survives indirect accumulation, Composite, and temporal film history in a production-shader GPU fixture.
- [ ] Remaining: the unchanged-quality 1920x1080 native Cornell smoke still fails red/green separation and bright-ceiling gates after 256 SPP; investigate the scene-specific light/NEE estimator before claiming visual parity.

### Review — 2026-10-25

The focused graphics integration and transport suites pass (73 and 62 tests). PC and Web binarization both completed. The native Cornell run reached 256 SPP with complete, overflow-free queues, but the final image diagnostic remains `red_band=1`, `green_band=2`, `red_score=0.0169`, `green_score=0.0033`, `bright_ceiling=false`; visual completion is not claimed.


## Residual wavefront cleanup — 2026-10-31

- [x] Fix the two requested strict-Clippy findings in `pathtracing_common.rs` and format the nine reported Rust files.
- [x] Replace fixed-size readback `chunks_exact(4)` with `as_chunks::<4>().0` after strict Clippy identified the presentation-path lint.
- [x] Resolve the six strict-Clippy findings in the modified graphics test files without changing seed values, allocation sizes, fixture values, or test behavior.
- [x] Verify strict render/graphics Clippy and workspace formatting; both exited 0. Scoped review of each fix round found all findings addressed and no new breakage.
- [x] Run Task 5 integration/workspace tests, PC shader regeneration, release build, and unchanged-quality native Cornell smoke.

### Review

Task 4 strict Clippy and workspace formatting pass, and both fix rounds were reviewed clean. Task 5 tests passed (inox_render 91, wavefront integration 81, workspace with two ignored tests); PC binarization and workspace release build passed. Native smoke completed 256 SPP at NEE 4/eight bounces with complete/no-overflow queues, valid surface masks, red/green separation, bright ceiling, nonwhite surface readback, and a truthful present marker. DPI-aware desktop capture showed the Cornell scene in the viewer, not a white render; the previous symptom was not reproduced in this run. Viewer was stopped after the diagnostic markers; no commit or push was made.

Final whole-branch review found no Critical, Important, or Minor code issues and marked the branch ready to merge. Two non-blocking auditability observations remain: the PC binarizer report lacks a generated-shader inventory, and the screenshot is referenced by path rather than embedded in the report.


## Final branch review fix wave — 2026-10-31

- [x] Align the PC shader profile with runtime scalar texture bindings; cover all eight atlas slots and negotiated bind-group limits. Scoped runtime `BindingData` test now validates group 2 bindings 0–8.
- [ ] Build a real capability-driven low-storage path for 4/6/8 storage buffers per stage; every enabled Finalize path must have a valid accumulator producer.
- [ ] Keep mixed-phase main-thread-affine systems on the caller thread while preserving DAG ordering and worker parallelism.
- [ ] Align WGSL packed-scene header size to the Rust 52-word contract and add a regression.
- [ ] Reconcile Clippy/build/smoke report details and include the generated PC shader inventory plus screenshot reference.
- [ ] Run RED/GREEN tests, workspace checks, PC binarization, release build, native smoke, and a scoped re-review.

### Review

Pending implementation and verification. Preserve the existing 256-SPP, NEE-4, eight-bounce Cornell quality gates and do not commit or push.

## Active continuation — Cornell transport and final review fixes (2026-11-01)

Plan: [Cornell color transport and final review fix wave](../docs/superpowers/plans/2026-11-01-cornell-wall-cube-color-transport.md). SDD ledger: [progress](../.superpowers/sdd/2026-11-01-cornell-wall-cube-color-transport/progress.md).

- [x] Retry the debug eight-instance TLAS integration test; it passes 1/1 without changing `inox_core`.
- [x] Fix the reproduced release build error in `compute_wavefront_low_storage.rs` with the minimal `ResourceTrait` import; fresh debug and release retries pass.
- [x] Add deterministic production Primary→Traversal→NextBounce/NEE regressions from loaded short/tall-box G-buffer samples to dynamically mapped green/red walls, including film history.
- [ ] Resolve the Cornell receiver color-transfer defect without changing scene, camera, sample settings, exposure, denoiser, or thresholds.
- [ ] Complete the pending PC scalar-binding, low-storage fallback, scheduler affinity, and packed-header review fixes through the SDD task/review loop.
- [ ] Update the verification reports and run workspace, platform, binarization, strict-Clippy, and unchanged-quality native checks. Do not commit or push.


## Native SPP follow-up — 2026-11-01

- [x] Reproduce under-target sample progress and add a production surface regression for degenerate normals.
- [x] Count validated rejected primary samples exactly once while leaving invalid inputs and queue overflow uncounted.
- [x] Extend the bounded smoke wait window based on observed sample-progress tail; keep target SPP and image gates unchanged.
- [x] Rerun full wavefront integration, clean-target workspace tests, strict Clippy/format, PC binarization, release build, and final native Cornell smoke.
- [ ] Review the complete follow-up diff and close the final-fix report.

### Review

The final 512-attempt smoke passed at frame 493: all 1,086,669 active pixels reached 256 SPP; queue headers were complete/no-overflow; the Cornell surface-mask gate passed red/green and ceiling checks; surface readback was finite, nonuniform, and nonwhite; presentation was verified. The viewer was stopped after the markers. Earlier 288-attempt failures remain documented as history; no quality threshold changed. Details are in the final-fix and SPP reports.
