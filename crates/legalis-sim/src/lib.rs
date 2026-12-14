//! Legalis-Sim: Simulation engine for Legalis-RS.
//!
//! This crate provides an ECS-like simulation engine for testing
//! legal statutes against populations of agents.
//!
//! # Features
//!
//! ## Core Simulation
//! - Population-based simulation with parallel execution
//! - Realistic demographic population generation
//! - Time-step based temporal simulation
//! - Retroactive law application
//! - Statute effective date handling
//! - Agent lifecycle management
//! - Behavioral modeling with compliance probability
//! - Inter-agent relationships and organizations
//! - Property and asset management
//!
//! ## Analysis & Comparison
//! - Statute comparison and A/B testing
//! - Statistical analysis (distribution, correlation, time-series)
//! - Comprehensive metrics collection
//! - Sensitivity analysis and cohort tracking
//!
//! ## Visualization
//! - GraphViz DOT format export for relationship graphs
//! - D3.js compatible JSON output for interactive visualizations
//! - Geographic data export for map visualizations
//! - Interactive dashboard data generation
//!
//! ## Performance & Scalability
//! - Batch processing for large populations
//! - Memory-efficient streaming mode
//! - Entity pooling and recycling
//! - Lazy attribute evaluation
//! - Optimized work distribution across threads
//! - Parallel execution with work-stealing scheduler
//! - Memory-mapped population storage
//!
//! ## Incremental Simulation
//! - Dirty tracking for efficient re-simulation
//! - Delta-based updates for change tracking
//! - Checkpoint and restore functionality
//! - Simulation replay for debugging
//!
//! ## Persistence & Recovery
//! - File-based checkpoint persistence (save/load to disk)
//! - Resume from failure detection and recovery
//! - Automatic periodic checkpointing
//! - Checkpoint validation and integrity checking
//!
//! ## Testing & Validation
//! - Stress testing for memory limits
//! - Simulation verification tests
//! - Reproducible random testing
//!
//! ## Advanced Features (2025-Q4)
//! - Monte Carlo simulation for probabilistic analysis
//! - Economic modeling (tax revenue, compliance costs, cost-benefit analysis)
//! - Network effects and social influence modeling
//! - Policy optimization (gradient-free, multi-objective)
//! - Calibration and validation tools
//! - Impact assessment and equity analysis
//! - Event-driven simulation and hybrid approaches
//! - Risk analysis (VaR, CVaR, risk metrics, tail risk)
//! - Portfolio analysis (efficient frontier, diversification, correlation)
//! - Scenario planning (scenario trees, probability weighting, sensitivity)
//! - Forecasting (linear trends, moving average, exponential smoothing)
//! - Agent Intelligence (reinforcement learning, game theory, BDI, bounded rationality)
//! - Demographic Modeling (census data, mortality/fertility rates, migration, households, income mobility)
//! - Policy Analysis (multi-objective optimization, sensitivity analysis, stakeholder impacts, distributional analysis)
//! - Validation Framework (empirical validation, cross-validation, confidence intervals, uncertainty quantification)
//! - Domain-Specific Models (tax systems, benefit eligibility, regulatory compliance, court case prediction, legislative forecasting)
//!
//! ## GPU Acceleration (v0.2.0)
//! - CUDA backend for NVIDIA GPU acceleration (optional `cuda` feature, Pure-Rust
//!   OxiCUDA; driver and NVRTC loaded at run time)
//! - OpenCL and WebGPU kernel sources and configurations (computations configured
//!   for them run on the CPU, and the fallback is reported)
//! - GPU-optimized condition evaluation kernels
//! - Tensor-based population representations
//! - Memory pooling for efficient GPU memory management
//!
//! ## Distributed Simulation (v0.2.1)
//! - Multi-node simulation framework with message passing
//! - Partition-based entity distribution strategies
//! - Cross-node communication abstractions
//! - Dynamic load balancing with multiple strategies
//! - Fault-tolerant coordination and synchronization
//!
//! ## Agent-Based Modeling 2.0 (v0.2.2)
//! - Deep reinforcement learning (DQN, Actor-Critic)
//! - Multi-agent coordination protocols (Contract Net, AMAS)
//! - Emergent behavior detection
//! - Social network dynamics
//! - Cultural evolution modeling
//!
//! ## Real-Time Simulation (v0.2.3)
//! - Streaming simulation updates
//! - Live parameter adjustment
//! - Real-time visualization integration
//! - Simulation pause/resume/rewind
//! - Breakpoint debugging
//!
//! ## Synthetic Data Generation (v0.2.4)
//! - GAN-based entity generation
//! - Privacy-preserving synthetic populations (differential privacy)
//! - Demographic-consistent data synthesis
//! - Realistic income/wealth distributions (log-normal, Pareto, exponential)
//! - Geographic-aware population generation with clustering
//!
//! ## Economic Simulation Extensions (v0.2.5)
//! - DSGE (Dynamic Stochastic General Equilibrium) models
//! - Input-output economic modeling (Leontief matrices)
//! - Financial contagion simulation with network effects
//! - Market microstructure modeling (order books, market depth)
//! - Behavioral economics (prospect theory, hyperbolic discounting, anchoring)
//!
//! ## Healthcare Simulation (v0.2.6)
//! - Epidemiological models (SIR, SEIR)
//! - Healthcare capacity simulation with facilities and resources
//! - Vaccine distribution optimization with multiple strategies
//! - Health policy impact analysis (lockdowns, mask mandates, social distancing)
//! - Social determinants of health modeling
//!
//! ## Environmental Simulation (v0.2.7)
//! - Climate impact modeling with IPCC scenarios
//! - Natural disaster simulations (hurricanes, earthquakes, floods, wildfires, etc.)
//! - Resource scarcity modeling (water, food, energy, minerals, land)
//! - Environmental policy simulation (Paris Agreement, Net Zero, Green New Deal)
//! - Carbon footprint tracking for individuals and populations
//!
//! ## Urban Simulation (v0.2.8)
//! - Traffic and transportation modeling with congestion analysis
//! - Housing market dynamics with price trends and vacancy rates
//! - Urban sprawl simulation with land use patterns
//! - Infrastructure impact analysis with lifecycle costing
//! - Smart city policy testing with ROI and impact scoring
//!
//! ## Integration & API (2025-Q4)
//! - Simulation-as-a-Service API with job queuing
//! - Persistent result storage with file-based backend
//! - Comparison API for analyzing multiple simulations
//! - Webhook notifications for job completion
//! - Priority-based job scheduling
//!
//! ## Orchestration & Advanced Job Management (2025-Q4)
//! - Job retry logic with exponential/linear backoff
//! - Job timeout handling with configurable actions
//! - Batch job execution with dependency graphs
//! - Parameter sweep orchestration for sensitivity analysis
//! - Execution history tracking and statistics
//!
//! ## Quantum Simulation (v0.3.0)
//! - Quantum Monte Carlo methods (variational and diffusion)
//! - Quantum-inspired optimization algorithms
//! - Quantum annealing for parameter search
//! - Hybrid classical-quantum simulations
//! - Quantum random number generation with multiple measurement bases
//!
//! ## Digital Twin Integration (v0.3.1)
//! - Real-time entity synchronization between physical and digital twins
//! - IoT data ingestion from sensors and devices
//! - Predictive maintenance simulation
//! - Twin-based what-if analysis
//! - Bidirectional updates between physical and digital entities
//!
//! ## Federated Simulation (v0.3.2)
//! - Privacy-preserving distributed simulation across isolated data partitions
//! - Federated learning for models (FedAvg and differentially-private DP-FedAvg)
//! - Cross-organization simulation sharing with policy enforcement
//! - Secure multi-party computation via additive secret sharing
//! - Differential privacy guarantees (Laplace/Gaussian mechanisms, budget accounting)
//!
//! ## Autonomous Simulation (v0.3.3)
//! - Self-tuning simulation parameters (UCB bandit and simulated-annealing controllers)
//! - Automated scenario generation (factorial, Latin-hypercube, Halton, novelty search)
//! - Intelligent parameter-space exploration (Gaussian-process Bayesian optimization,
//!   differential evolution)
//! - Self-healing simulation systems (invariant-based failure detection and recovery)
//! - Meta-learning for simulation optimization (transferable performance model, warm start)
//!
//! ## Immersive Simulation (v0.3.4)
//! - 3-D scene/entity representation of a simulation population or metrics aggregate
//! - VR/AR scene export (A-Frame WebXR HTML, X3D XML, glTF-like JSON)
//! - AR policy overlays (world-anchored, impact-graded info cards)
//! - Haptic feedback encoding (force/vibration channels mapped from impact metrics)
//! - Collaborative VR sessions (shared camera/presence/annotations with deterministic
//!   last-writer-wins conflict resolution)
//! - Spatial-audio cues (3-D positional sonification of data dimensions)
//!
//! ## Cloud-Native Scaling
//! - Provider-agnostic [`cloud::CloudProvider`] abstraction: node pool, autoscaling
//!   policy, work-distribution plan and cost model
//! - In-memory [`cloud::SimulatedCloud`] backend; live AWS/GCP/Azure SDK bindings are
//!   deferred (no network/credentials offline)

mod agent_based_2;
mod agent_intelligence;
mod analysis;
mod api;
mod autonomous;
mod behavior;
mod builder;
mod calibration;
pub mod cloud;
mod comparison;
mod demographic_modeling;
mod digital_twin;
mod distributed;
mod domain_models;
mod economic;
mod economic_extensions;
mod engine;
mod environmental;
mod error;
mod event_driven;
mod federated;
mod forecasting;
mod gpu;
mod healthcare;
pub mod immersive;
mod impact;
mod incremental;
mod metrics;
mod monte_carlo;
mod network_effects;
mod optimization;
mod orchestration;
mod parallelism;
mod performance;
mod persistence;
mod policy_analysis;
mod population;
mod portfolio;
mod quantum;
mod realtime;
mod relationships;
mod risk;
mod scenarios;
mod stress_tests;
mod synthetic_data;
mod temporal;
mod urban;
mod utils;
mod validation;
mod visualization;

pub use agent_based_2::*;
pub use agent_intelligence::*;
pub use analysis::*;
pub use api::*;
pub use autonomous::*;
pub use behavior::*;
pub use builder::*;
pub use calibration::*;
pub use comparison::*;
pub use demographic_modeling::*;
pub use digital_twin::*;
pub use distributed::*;
pub use domain_models::*;
pub use economic::*;
pub use economic_extensions::*;
pub use engine::*;
pub use environmental::*;
pub use error::*;
pub use event_driven::*;
pub use federated::*;
pub use forecasting::*;
pub use gpu::*;
pub use healthcare::*;
pub use impact::*;
pub use incremental::*;
pub use metrics::*;
pub use monte_carlo::*;
pub use network_effects::*;
pub use optimization::*;
pub use orchestration::*;
pub use performance::*;
pub use persistence::*;
pub use policy_analysis::*;
pub use population::*;
pub use portfolio::*;
pub use quantum::*;
pub use realtime::*;
pub use relationships::*;
pub use risk::*;
pub use scenarios::*;
pub use synthetic_data::*;
pub use temporal::*;
pub use urban::*;
pub use utils::*;
pub use validation::*;
pub use visualization::*;
