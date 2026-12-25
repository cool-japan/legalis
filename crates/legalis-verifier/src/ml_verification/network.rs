//! A validated, executable form of a [`NeuralNetworkModel`]: forward pass,
//! analytic gradients (back-propagation) and interval bound propagation.
//!
//! # The model format
//!
//! A [`NeuralNetworkModel`] is a feed-forward network. Each
//! [`NeuralNetworkLayer`](super::NeuralNetworkLayer) is one of
//!
//! * a dense (fully connected) layer: `layer_type` is `Dense` (also
//!   `Linear`, `FullyConnected`, `FC`; case and punctuation ignored). It
//!   computes `act(W·x + b)` where `W` has `output_dim` rows and `input_dim`
//!   columns stored row-major in `weights` (`weights[o * input_dim + i]` is
//!   the weight from input `i` to output `o`), `b` is `biases` (one per
//!   output) and `act` is the layer's `activation`;
//! * an activation layer: `layer_type` is `ReLU`, `Sigmoid`, `Tanh` or
//!   `Softmax`, with no weights or biases and `input_dim == output_dim`.
//!
//! Activations: `None`, `linear` / `identity`, `relu`, `sigmoid`, `tanh`,
//! `softmax`. Consecutive layers must chain (`output_dim` of one is
//! `input_dim` of the next), the first layer's `input_dim` must equal the
//! number of `input_features` and the last layer's `output_dim` the number
//! of `output_classes`. Every weight and bias must be finite. Anything else
//! (convolutions, recurrent layers, unknown activations) is refused with a
//! typed error, never approximated.
//!
//! # Interval bound propagation
//!
//! [`DenseNetwork::output_bounds`] propagates a box of inputs through the
//! network (Gowal et al., "On the effectiveness of interval bound
//! propagation for training verifiably robust models", 2018, eq. 6). The
//! affine part uses the centre / radius form and is widened by the a-priori
//! rounding-error bound of a floating-point dot product, `γ_n = nε / (1 -
//! nε)` (Higham, "Accuracy and Stability of Numerical Algorithms", 2nd ed.,
//! §3.1), so the computed box contains the exact one; the monotone
//! activations are widened by four units of relative rounding to cover the
//! accuracy of the platform's `exp` and `tanh`.

use super::NeuralNetworkModel;
use crate::error::VerifierError;

/// The largest number of weights a model may have (16 Mi parameters).
pub const MAX_MODEL_PARAMETERS: usize = 1 << 24;

/// An activation function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Activation {
    /// The identity.
    Linear,
    /// `max(0, x)`.
    Relu,
    /// `1 / (1 + e^-x)`.
    Sigmoid,
    /// `tanh(x)`.
    Tanh,
    /// `e^{x_i} / Σ_j e^{x_j}` over the layer.
    Softmax,
}

impl Activation {
    /// The activation named `name` (`None` is the identity).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] for any other name.
    pub fn parse(name: Option<&str>) -> Result<Self, VerifierError> {
        let Some(name) = name else {
            return Ok(Self::Linear);
        };
        match normalise(name).as_str() {
            "" | "linear" | "identity" | "none" => Ok(Self::Linear),
            "relu" => Ok(Self::Relu),
            "sigmoid" | "logistic" => Ok(Self::Sigmoid),
            "tanh" => Ok(Self::Tanh),
            "softmax" => Ok(Self::Softmax),
            _ => Err(VerifierError::unsupported(format!(
                "activation {name:?} (supported: linear, relu, sigmoid, tanh, softmax)"
            ))),
        }
    }

    /// A Lipschitz constant of the activation with respect to the Euclidean
    /// norm: 1 for the identity, ReLU and tanh (derivatives bounded by 1),
    /// 1/4 for the sigmoid (`σ' = σ(1-σ) <= 1/4`), 1 for softmax (its
    /// Jacobian `diag(p) - p pᵀ` has spectral norm at most 1; Gao and
    /// Pavel, "On the properties of the softmax function", 2017, prop. 4).
    #[must_use]
    pub fn lipschitz_constant(self) -> f64 {
        match self {
            Self::Sigmoid => 0.25,
            Self::Linear | Self::Relu | Self::Tanh | Self::Softmax => 1.0,
        }
    }

    fn apply(self, z: &[f64]) -> Vec<f64> {
        match self {
            Self::Linear => z.to_vec(),
            Self::Relu => z.iter().map(|v| v.max(0.0)).collect(),
            Self::Sigmoid => z.iter().map(|v| sigmoid(*v)).collect(),
            Self::Tanh => z.iter().map(|v| v.tanh()).collect(),
            Self::Softmax => softmax(z),
        }
    }

    /// `∂L/∂z` from `∂L/∂a` where `a = act(z)`.
    fn backward(self, z: &[f64], a: &[f64], grad: &[f64]) -> Vec<f64> {
        match self {
            Self::Linear => grad.to_vec(),
            Self::Relu => z
                .iter()
                .zip(grad)
                .map(|(zi, g)| if *zi > 0.0 { *g } else { 0.0 })
                .collect(),
            Self::Sigmoid => a.iter().zip(grad).map(|(s, g)| g * s * (1.0 - s)).collect(),
            Self::Tanh => a.iter().zip(grad).map(|(t, g)| g * (1.0 - t * t)).collect(),
            Self::Softmax => {
                let dot: f64 = a.iter().zip(grad).map(|(p, g)| p * g).sum();
                a.iter().zip(grad).map(|(p, g)| p * (g - dot)).collect()
            }
        }
    }

    /// Bounds of `act(z)` for `z` in `[lower, upper]`, widened outwards.
    fn bounds(self, lower: &[f64], upper: &[f64]) -> (Vec<f64>, Vec<f64>) {
        let widen = |v: f64, down: bool| {
            let slack = 4.0 * f64::EPSILON * v.abs() + f64::MIN_POSITIVE;
            if down { v - slack } else { v + slack }
        };
        match self {
            Self::Linear => (lower.to_vec(), upper.to_vec()),
            Self::Relu => (
                lower.iter().map(|v| v.max(0.0)).collect(),
                upper.iter().map(|v| v.max(0.0)).collect(),
            ),
            Self::Sigmoid => (
                lower.iter().map(|v| widen(sigmoid(*v), true)).collect(),
                upper.iter().map(|v| widen(sigmoid(*v), false)).collect(),
            ),
            Self::Tanh => (
                lower.iter().map(|v| widen(v.tanh(), true)).collect(),
                upper.iter().map(|v| widen(v.tanh(), false)).collect(),
            ),
            Self::Softmax => {
                // softmax_i grows with z_i and falls with every other z_j.
                let n = lower.len();
                let mut lo = Vec::with_capacity(n);
                let mut hi = Vec::with_capacity(n);
                for i in 0..n {
                    let mut low_input = upper.to_vec();
                    low_input[i] = lower[i];
                    let mut high_input = lower.to_vec();
                    high_input[i] = upper[i];
                    lo.push(widen(softmax(&low_input)[i], true).max(0.0));
                    hi.push(widen(softmax(&high_input)[i], false).min(1.0));
                }
                (lo, hi)
            }
        }
    }
}

fn normalise(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn sigmoid(x: f64) -> f64 {
    if x >= 0.0 {
        1.0 / (1.0 + (-x).exp())
    } else {
        let e = x.exp();
        e / (1.0 + e)
    }
}

fn softmax(z: &[f64]) -> Vec<f64> {
    let max = z.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let exps: Vec<f64> = z.iter().map(|v| (v - max).exp()).collect();
    let sum: f64 = exps.iter().sum();
    exps.iter().map(|e| e / sum).collect()
}

/// One validated layer.
#[derive(Debug, Clone)]
pub(crate) enum Layer {
    /// `act(W·x + b)`, `W` row-major with `rows` outputs and `cols` inputs.
    Dense {
        rows: usize,
        cols: usize,
        weights: Vec<f64>,
        biases: Vec<f64>,
        activation: Activation,
    },
    /// An activation on its own.
    Activation { activation: Activation },
}

impl Layer {
    pub(crate) fn activation(&self) -> Activation {
        match self {
            Self::Dense { activation, .. } | Self::Activation { activation, .. } => *activation,
        }
    }
}

/// The intermediate values of one forward pass.
#[derive(Debug, Clone)]
struct Trace {
    /// The input of every layer, then the output of the last.
    inputs: Vec<Vec<f64>>,
    /// The pre-activation value of every layer.
    pre: Vec<Vec<f64>>,
}

/// A [`NeuralNetworkModel`] that passed validation (see the module
/// documentation) and can be executed.
#[derive(Debug, Clone)]
pub struct DenseNetwork {
    layers: Vec<Layer>,
    input_dim: usize,
    output_dim: usize,
    features: Vec<String>,
    classes: Vec<String>,
}

impl DenseNetwork {
    /// Validates `model`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for a model that does not follow the
    /// format of the module documentation (wrong lengths, dimensions that do
    /// not chain, non-finite numbers, no layers, more than
    /// [`MAX_MODEL_PARAMETERS`] weights); [`VerifierError::Unsupported`] for
    /// layer types and activations outside it.
    pub fn from_model(model: &NeuralNetworkModel) -> Result<Self, VerifierError> {
        if model.layers.is_empty() {
            return Err(VerifierError::invalid_input("the model has no layers"));
        }
        let mut layers = Vec::with_capacity(model.layers.len());
        let mut parameters = 0usize;
        let mut previous: Option<usize> = None;
        for (index, layer) in model.layers.iter().enumerate() {
            let at = |what: String| VerifierError::invalid_input(format!("layer {index}: {what}"));
            if layer.input_dim == 0 || layer.output_dim == 0 {
                return Err(at("a dimension is zero".to_string()));
            }
            if let Some(prev) = previous
                && prev != layer.input_dim
            {
                return Err(at(format!(
                    "input_dim {} does not match the previous output_dim {prev}",
                    layer.input_dim
                )));
            }
            previous = Some(layer.output_dim);
            let kind = normalise(&layer.layer_type);
            let built = match kind.as_str() {
                "dense" | "linear" | "fullyconnected" | "fc" => {
                    let expected = layer
                        .input_dim
                        .checked_mul(layer.output_dim)
                        .ok_or_else(|| at("dimensions overflow".to_string()))?;
                    if layer.weights.len() != expected {
                        return Err(at(format!(
                            "{} weights, expected input_dim * output_dim = {expected}",
                            layer.weights.len()
                        )));
                    }
                    if layer.biases.len() != layer.output_dim {
                        return Err(at(format!(
                            "{} biases, expected output_dim = {}",
                            layer.biases.len(),
                            layer.output_dim
                        )));
                    }
                    if layer
                        .weights
                        .iter()
                        .chain(&layer.biases)
                        .any(|v| !v.is_finite())
                    {
                        return Err(at("a weight or bias is not finite".to_string()));
                    }
                    parameters = parameters.saturating_add(expected + layer.output_dim);
                    Layer::Dense {
                        rows: layer.output_dim,
                        cols: layer.input_dim,
                        weights: layer.weights.clone(),
                        biases: layer.biases.clone(),
                        activation: Activation::parse(layer.activation.as_deref())?,
                    }
                }
                "relu" | "sigmoid" | "tanh" | "softmax" => {
                    let activation = Activation::parse(Some(&kind))?;
                    if let Some(own) = layer.activation.as_deref() {
                        let declared = Activation::parse(Some(own))?;
                        if declared != activation && declared != Activation::Linear {
                            return Err(at(format!(
                                "activation layer {} with activation {own:?}",
                                layer.layer_type
                            )));
                        }
                    }
                    if !layer.weights.is_empty() || !layer.biases.is_empty() {
                        return Err(at("an activation layer has no weights".to_string()));
                    }
                    if layer.input_dim != layer.output_dim {
                        return Err(at(
                            "an activation layer keeps its dimension (input_dim == output_dim)"
                                .to_string(),
                        ));
                    }
                    Layer::Activation { activation }
                }
                _ => {
                    return Err(VerifierError::unsupported(format!(
                        "layer {index}: layer type {:?} (supported: Dense and activation layers)",
                        layer.layer_type
                    )));
                }
            };
            if parameters > MAX_MODEL_PARAMETERS {
                return Err(VerifierError::invalid_input(format!(
                    "more than {MAX_MODEL_PARAMETERS} parameters"
                )));
            }
            layers.push(built);
        }
        let input_dim = model.layers[0].input_dim;
        let output_dim = previous.unwrap_or(0);
        if model.input_features.len() != input_dim {
            return Err(VerifierError::invalid_input(format!(
                "{} input features for an input dimension of {input_dim}",
                model.input_features.len()
            )));
        }
        if model.output_classes.len() != output_dim {
            return Err(VerifierError::invalid_input(format!(
                "{} output classes for an output dimension of {output_dim}",
                model.output_classes.len()
            )));
        }
        Ok(Self {
            layers,
            input_dim,
            output_dim,
            features: model.input_features.clone(),
            classes: model.output_classes.clone(),
        })
    }

    /// The number of inputs.
    #[must_use]
    pub fn input_dim(&self) -> usize {
        self.input_dim
    }

    /// The number of outputs.
    #[must_use]
    pub fn output_dim(&self) -> usize {
        self.output_dim
    }

    /// The input feature names.
    #[must_use]
    pub fn features(&self) -> &[String] {
        &self.features
    }

    /// The output class names.
    #[must_use]
    pub fn classes(&self) -> &[String] {
        &self.classes
    }

    pub(crate) fn layers(&self) -> &[Layer] {
        &self.layers
    }

    fn check_input(&self, x: &[f64]) -> Result<(), VerifierError> {
        if x.len() != self.input_dim {
            return Err(VerifierError::invalid_input(format!(
                "an input of {} values for a model with {} inputs",
                x.len(),
                self.input_dim
            )));
        }
        if x.iter().any(|v| !v.is_finite()) {
            return Err(VerifierError::invalid_input("an input value is not finite"));
        }
        Ok(())
    }

    fn trace(&self, x: &[f64]) -> Result<Trace, VerifierError> {
        self.check_input(x)?;
        let mut inputs = vec![x.to_vec()];
        let mut pre = Vec::with_capacity(self.layers.len());
        for layer in &self.layers {
            let current = inputs.last().cloned().unwrap_or_default();
            let z = match layer {
                Layer::Dense {
                    rows,
                    cols,
                    weights,
                    biases,
                    ..
                } => affine(weights, biases, *rows, *cols, &current),
                Layer::Activation { .. } => current,
            };
            let a = layer.activation().apply(&z);
            pre.push(z);
            inputs.push(a);
        }
        Ok(Trace { inputs, pre })
    }

    /// The network's output for `x`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when `x` has the wrong length or a
    /// non-finite value.
    pub fn forward(&self, x: &[f64]) -> Result<Vec<f64>, VerifierError> {
        let trace = self.trace(x)?;
        Ok(trace.inputs.last().cloned().unwrap_or_default())
    }

    /// The index of the largest output for `x` (the lowest index among
    /// equal outputs).
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::forward`].
    pub fn predict(&self, x: &[f64]) -> Result<usize, VerifierError> {
        Ok(argmax(&self.forward(x)?))
    }

    /// The gradient of `Σ_k w_k f_k(x)` with respect to `x`, by
    /// back-propagation (`w` has one weight per output).
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::forward`], and when `w` has the wrong length.
    pub fn gradient(&self, x: &[f64], w: &[f64]) -> Result<Vec<f64>, VerifierError> {
        if w.len() != self.output_dim {
            return Err(VerifierError::invalid_input(format!(
                "{} output weights for {} outputs",
                w.len(),
                self.output_dim
            )));
        }
        let trace = self.trace(x)?;
        let mut grad = w.to_vec();
        for (index, layer) in self.layers.iter().enumerate().rev() {
            let z = &trace.pre[index];
            let a = &trace.inputs[index + 1];
            let g_pre = layer.activation().backward(z, a, &grad);
            grad = match layer {
                Layer::Dense {
                    rows,
                    cols,
                    weights,
                    ..
                } => {
                    let mut g = vec![0.0; *cols];
                    for (o, go) in g_pre.iter().enumerate().take(*rows) {
                        let row = &weights[o * cols..(o + 1) * cols];
                        for (gi, wi) in g.iter_mut().zip(row) {
                            *gi += wi * go;
                        }
                    }
                    g
                }
                Layer::Activation { .. } => g_pre,
            };
        }
        Ok(grad)
    }

    /// The gradient of output `class` with respect to `x`.
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::gradient`]; `class` out of range.
    pub fn class_gradient(&self, x: &[f64], class: usize) -> Result<Vec<f64>, VerifierError> {
        if class >= self.output_dim {
            return Err(VerifierError::invalid_input(format!(
                "class {class} of {} outputs",
                self.output_dim
            )));
        }
        let mut w = vec![0.0; self.output_dim];
        w[class] = 1.0;
        self.gradient(x, &w)
    }

    /// Bounds on every output for all inputs in the box `[lower, upper]`
    /// (interval bound propagation, see the module documentation). The
    /// exact outputs of every input in the box lie within the bounds.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] for boxes of the wrong length,
    /// non-finite or inverted bounds.
    pub fn output_bounds(
        &self,
        lower: &[f64],
        upper: &[f64],
    ) -> Result<(Vec<f64>, Vec<f64>), VerifierError> {
        self.check_input(lower)?;
        self.check_input(upper)?;
        if lower.iter().zip(upper).any(|(l, u)| l > u) {
            return Err(VerifierError::invalid_input(
                "a lower bound is above its upper bound",
            ));
        }
        let mut lo = lower.to_vec();
        let mut hi = upper.to_vec();
        for layer in &self.layers {
            if let Layer::Dense {
                rows,
                cols,
                weights,
                biases,
                ..
            } = layer
            {
                let gamma = gamma(*cols + 2);
                let mut next_lo = Vec::with_capacity(*rows);
                let mut next_hi = Vec::with_capacity(*rows);
                for o in 0..*rows {
                    let row = &weights[o * cols..(o + 1) * cols];
                    let mut mid = biases[o];
                    let mut rad = 0.0;
                    let mut magnitude = biases[o].abs();
                    for ((w, l), u) in row.iter().zip(&lo).zip(&hi) {
                        let m = 0.5 * l + 0.5 * u;
                        let r = 0.5 * u - 0.5 * l;
                        mid += w * m;
                        rad += w.abs() * r;
                        magnitude += w.abs() * (m.abs() + r);
                    }
                    // Rounding of the two dot products and of the centre /
                    // radius split.
                    let slack = gamma * magnitude + f64::MIN_POSITIVE;
                    next_lo.push(mid - rad - slack);
                    next_hi.push(mid + rad + slack);
                }
                lo = next_lo;
                hi = next_hi;
            }
            let (l, h) = layer.activation().bounds(&lo, &hi);
            lo = l;
            hi = h;
        }
        Ok((lo, hi))
    }

    /// Whether every input within L∞ distance `epsilon` of `x` gets the
    /// same predicted class as `x`, proved by interval bound propagation:
    /// the lower bound of the predicted output exceeds the upper bound of
    /// every other output. `false` means "not certified", not "an
    /// adversarial input exists".
    ///
    /// # Errors
    ///
    /// As for [`DenseNetwork::output_bounds`]; a negative or non-finite
    /// `epsilon`.
    pub fn certify_linf(&self, x: &[f64], epsilon: f64) -> Result<bool, VerifierError> {
        if !(epsilon.is_finite() && epsilon >= 0.0) {
            return Err(VerifierError::invalid_input(format!(
                "epsilon {epsilon} must be finite and not negative"
            )));
        }
        let class = self.predict(x)?;
        let lower: Vec<f64> = x.iter().map(|v| v - epsilon).collect();
        let upper: Vec<f64> = x.iter().map(|v| v + epsilon).collect();
        let (lo, hi) = self.output_bounds(&lower, &upper)?;
        Ok((0..self.output_dim).all(|j| j == class || lo[class] > hi[j]))
    }
}

/// `W·x + b`.
fn affine(weights: &[f64], biases: &[f64], rows: usize, cols: usize, x: &[f64]) -> Vec<f64> {
    (0..rows)
        .map(|o| {
            weights[o * cols..(o + 1) * cols]
                .iter()
                .zip(x)
                .map(|(w, v)| w * v)
                .sum::<f64>()
                + biases[o]
        })
        .collect()
}

/// `γ_n = nε / (1 - nε)` (Higham, §3.1).
pub(crate) fn gamma(n: usize) -> f64 {
    let ne = n as f64 * f64::EPSILON;
    if ne >= 0.5 { 1.0 } else { ne / (1.0 - ne) }
}

/// The index of the largest value (lowest index among equals; NaN never
/// wins).
pub(crate) fn argmax(values: &[f64]) -> usize {
    let mut best = 0;
    for (i, v) in values.iter().enumerate() {
        if *v > values[best] || values[best].is_nan() && !v.is_nan() {
            best = i;
        }
    }
    best
}
