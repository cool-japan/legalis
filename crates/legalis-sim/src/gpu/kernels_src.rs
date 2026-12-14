//! CUDA C sources of the built-in kernels and their launch ABI.
//!
//! The sources live here, outside the `cuda` feature, so that the ABI check in
//! the tests runs on every build. Each kernel indexes with `size_t` and takes
//! its sizes as `unsigned long long`, so populations past 2^31 values cannot
//! overflow an `int` index.
//!
//! The `*_ABI` tables list each kernel parameter's C type together with the
//! byte size of the Rust value the OxiCUDA backend passes for it. The backend
//! builds its argument tuples with the matching `*Args` aliases, and a test
//! checks the C signatures in the sources against the tables.

/// Entry point of the uniform sum-threshold kernel.
pub(crate) const CONDITION_ENTRY: &str = "eval_condition";

/// Entry point of the weighted-sum threshold kernel.
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
pub(crate) const THRESHOLD_ENTRY: &str = "eval_threshold";

/// Uniform sum-threshold kernel: one flag per entity, `Σ features >= threshold`.
///
/// Custom kernels run through [`super::GpuExecutor::execute`] use this same
/// parameter list.
pub(crate) const CUDA_CONDITION_SRC: &str = r#"
extern "C" __global__ void eval_condition(
    const float* input,
    float* output,
    unsigned long long num_entities,
    unsigned long long num_features,
    float threshold
) {
    size_t idx = (size_t)blockIdx.x * (size_t)blockDim.x + (size_t)threadIdx.x;
    if (idx < num_entities) {
        const float* row = input + idx * num_features;
        float sum = 0.0f;
        for (size_t i = 0; i < num_features; i++) {
            sum += row[i];
        }
        output[idx] = (sum >= threshold) ? 1.0f : 0.0f;
    }
}
"#;

/// OpenCL C source of the uniform sum-threshold kernel, handed out by
/// [`super::GpuKernel::condition_eval_opencl`]. There is no OpenCL device
/// path; the executor recognises this source and runs the CPU implementation.
pub(crate) const OPENCL_CONDITION_SRC: &str = r#"
            __kernel void eval_condition(
                __global const float* input,
                __global float* output,
                int num_entities,
                int num_features,
                float threshold
            ) {
                int idx = get_global_id(0);
                if (idx < num_entities) {
                    float sum = 0.0f;
                    for (int i = 0; i < num_features; i++) {
                        sum += input[idx * num_features + i];
                    }
                    output[idx] = (sum >= threshold) ? 1.0f : 0.0f;
                }
            }
        "#;

/// WGSL source of the uniform sum-threshold kernel, handed out by
/// [`super::GpuKernel::condition_eval_webgpu`]. There is no WebGPU device
/// path; the executor recognises this source and runs the CPU implementation.
pub(crate) const WGSL_CONDITION_SRC: &str = r#"
            @group(0) @binding(0) var<storage, read> input: array<f32>;
            @group(0) @binding(1) var<storage, read_write> output: array<f32>;
            @group(0) @binding(2) var<uniform> params: Params;

            struct Params {
                num_entities: u32,
                num_features: u32,
                threshold: f32,
            }

            @compute @workgroup_size(256)
            fn eval_condition(@builtin(global_invocation_id) global_id: vec3<u32>) {
                let idx = global_id.x;
                if (idx < params.num_entities) {
                    var sum: f32 = 0.0;
                    for (var i: u32 = 0u; i < params.num_features; i = i + 1u) {
                        sum = sum + input[idx * params.num_features + i];
                    }
                    output[idx] = select(0.0, 1.0, sum >= params.threshold);
                }
            }
        "#;

/// Weighted-sum threshold kernel: per-feature multipliers plus a comparison
/// op-code matching [`super::ThresholdOp::op_code`].
#[cfg_attr(not(any(test, feature = "cuda")), allow(dead_code))]
pub(crate) const CUDA_THRESHOLD_SRC: &str = r#"
extern "C" __global__ void eval_threshold(
    const float* input,
    const float* mult,
    float* output,
    unsigned long long num_entities,
    unsigned long long num_features,
    float value,
    int op
) {
    size_t idx = (size_t)blockIdx.x * (size_t)blockDim.x + (size_t)threadIdx.x;
    if (idx < num_entities) {
        const float* row = input + idx * num_features;
        float total = 0.0f;
        for (size_t i = 0; i < num_features; i++) {
            total += row[i] * mult[i];
        }
        float r = 0.0f;
        switch (op) {
            case 0: r = (fabsf(total - value) < 1e-6f) ? 1.0f : 0.0f; break;
            case 1: r = (fabsf(total - value) >= 1e-6f) ? 1.0f : 0.0f; break;
            case 2: r = (total > value) ? 1.0f : 0.0f; break;
            case 3: r = (total >= value) ? 1.0f : 0.0f; break;
            case 4: r = (total < value) ? 1.0f : 0.0f; break;
            case 5: r = (total <= value) ? 1.0f : 0.0f; break;
            default: r = 0.0f; break;
        }
        output[idx] = r;
    }
}
"#;

/// NVRTC options for every kernel. `--fmad=false` stops the compiler from
/// contracting `a * b + c` into a fused multiply-add, so the device rounds each
/// step exactly like the CPU implementation and boundary cases agree.
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
pub(crate) const NVRTC_OPTIONS: &[&str] = &["--fmad=false"];

/// Rust values passed to [`CUDA_CONDITION_SRC`] (and to custom kernels):
/// input pointer, output pointer, entity count, feature count, threshold.
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
pub(crate) type ConditionArgs = (u64, u64, u64, u64, f32);

/// Rust values passed to [`CUDA_THRESHOLD_SRC`]: input, multiplier and output
/// pointers, entity count, feature count, comparison value, op-code.
#[cfg_attr(not(feature = "cuda"), allow(dead_code))]
pub(crate) type ThresholdArgs = (u64, u64, u64, u64, u64, f32, i32);

/// C parameter types of [`CUDA_CONDITION_SRC`] with the byte size of the
/// matching [`ConditionArgs`] element. Custom kernels must declare exactly
/// these types.
pub(crate) const CONDITION_ABI: &[(&str, usize)] = &[
    ("const float*", size_of::<u64>()),
    ("float*", size_of::<u64>()),
    ("unsigned long long", size_of::<u64>()),
    ("unsigned long long", size_of::<u64>()),
    ("float", size_of::<f32>()),
];

/// C parameter types of [`CUDA_THRESHOLD_SRC`] with the byte size of the
/// matching [`ThresholdArgs`] element.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) const THRESHOLD_ABI: &[(&str, usize)] = &[
    ("const float*", size_of::<u64>()),
    ("const float*", size_of::<u64>()),
    ("float*", size_of::<u64>()),
    ("unsigned long long", size_of::<u64>()),
    ("unsigned long long", size_of::<u64>()),
    ("float", size_of::<f32>()),
    ("int", size_of::<i32>()),
];

/// `source` with every `/* ... */` and `// ...` comment replaced by a space.
/// An unterminated block comment runs to the end of the source.
fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    loop {
        let block = rest.find("/*");
        let line = rest.find("//");
        let (at, is_block) = match (block, line) {
            (Some(b), Some(l)) if l < b => (l, false),
            (Some(b), _) => (b, true),
            (None, Some(l)) => (l, false),
            (None, None) => {
                out.push_str(rest);
                return out;
            }
        };
        out.push_str(rest.get(..at).unwrap_or_default());
        out.push(' ');
        let after = rest.get(at + 2..).unwrap_or_default();
        rest = if is_block {
            after
                .find("*/")
                .map_or("", |end| after.get(end + 2..).unwrap_or_default())
        } else {
            after
                .find('\n')
                .map_or("", |end| after.get(end..).unwrap_or_default())
        };
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The text between the parentheses of the first `void <entry> (` in the
/// comment-free `code`: `void` and `entry` as whole words, any whitespace
/// between them and before the parenthesis.
fn find_param_list<'a>(code: &'a str, entry: &str) -> Option<&'a str> {
    if entry.is_empty() {
        return None;
    }
    let mut search_from = 0;
    while let Some(found) = code.get(search_from..)?.find(entry) {
        let at = search_from + found;
        search_from = at + entry.len();
        let before = code.get(..at)?;
        let after = code.get(at + entry.len()..)?;
        let whole_word = !before.chars().next_back().is_some_and(is_ident_char)
            && !after.chars().next().is_some_and(is_ident_char);
        let before_name = before.trim_end();
        let preceded_by_void = before_name.ends_with("void")
            && before.len() > before_name.len()
            && !before_name
                .get(..before_name.len() - "void".len())
                .and_then(|s| s.chars().next_back())
                .is_some_and(is_ident_char);
        let Some(params) = after.trim_start().strip_prefix('(') else {
            continue;
        };
        if whole_word && preceded_by_void {
            return params.find(')').and_then(|close| params.get(..close));
        }
    }
    None
}

/// Normalise one parameter declaration to its C type: drop the trailing
/// parameter name, `__restrict__`/`__restrict`/`restrict`, and `const` that
/// does not change the ABI (on a by-value parameter, or after the last `*`);
/// attach pointer stars to the type (`float *x` and `float* x` both give
/// `float*`).
fn param_type(declaration: &str) -> String {
    let spaced = declaration.replace('*', " * ");
    let mut words: Vec<&str> = spaced
        .split_whitespace()
        .filter(|w| !matches!(*w, "__restrict__" | "__restrict" | "restrict"))
        .collect();
    // The last word is the parameter name.
    words.pop();
    let last_star = words.iter().rposition(|w| *w == "*");
    let kept: Vec<&str> = words
        .iter()
        .enumerate()
        .filter(|(i, w)| match last_star {
            Some(star) => !(**w == "const" && *i > star),
            None => **w != "const",
        })
        .map(|(_, w)| *w)
        .collect();
    kept.join(" ").replace(" *", "*")
}

/// Extract the parameter types of `entry`'s signature from CUDA C `source`.
///
/// Accepted spellings: comments anywhere, whitespace (including newlines)
/// around the entry-point name and before `(`, `__restrict__` / `restrict`
/// qualifiers, and top-level `const` (`const float *const input`,
/// `const float threshold`). Every parameter must be named. Returns `None`
/// when no `void <entry>(` declaration is found.
pub(crate) fn kernel_param_types(source: &str, entry: &str) -> Option<Vec<String>> {
    let code = strip_comments(source);
    let params = find_param_list(&code, entry)?;
    if params.trim().is_empty() {
        return Some(Vec::new());
    }
    Some(params.split(',').map(param_type).collect())
}

/// Collapse all whitespace runs so that re-indented sources compare equal.
fn normalized(source: &str) -> Vec<&str> {
    source.split_whitespace().collect()
}

/// `true` when `source` is the built-in uniform sum-threshold kernel for
/// `backend`: [`CUDA_CONDITION_SRC`], [`OPENCL_CONDITION_SRC`] or
/// [`WGSL_CONDITION_SRC`] up to whitespace. A CPU executor accepts any of the
/// three, since all compute the same thing as the CPU implementation.
pub(crate) fn is_builtin_condition_source(backend: super::GpuBackend, source: &str) -> bool {
    use super::GpuBackend;
    let candidates: &[&str] = match backend {
        GpuBackend::Cuda => &[CUDA_CONDITION_SRC],
        GpuBackend::OpenCL => &[OPENCL_CONDITION_SRC],
        GpuBackend::WebGPU => &[WGSL_CONDITION_SRC],
        GpuBackend::CpuFallback => &[CUDA_CONDITION_SRC, OPENCL_CONDITION_SRC, WGSL_CONDITION_SRC],
    };
    let wanted = normalized(source);
    candidates.iter().any(|c| normalized(c) == wanted)
}

/// `true` when `entry` in `source` declares exactly the condition-kernel
/// parameter types ([`CONDITION_ABI`]), the only argument list the executor
/// can pass to a custom kernel.
pub(crate) fn has_condition_abi(source: &str, entry: &str) -> bool {
    kernel_param_types(source, entry).is_some_and(|types| {
        types.len() == CONDITION_ABI.len()
            && types
                .iter()
                .zip(CONDITION_ABI.iter())
                .all(|(found, (want, _))| found == want)
    })
}
