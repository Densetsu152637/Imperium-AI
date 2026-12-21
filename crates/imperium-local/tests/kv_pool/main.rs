//! The unified KV pool: per-model launch settings, settings changes that restart a model once
//! nothing uses it, unlimited sessions beyond a model's old slot count, calls that queue in
//! Imperium beyond the slots and the pool without failing, and an agent parked on an approval
//! holding no claim. llama-server is replaced by in-process fakes.

mod approval;
mod auto_pool;
mod gpu_plan;
mod helpers;
mod idle_shrink;
mod queueing;
mod settings;
