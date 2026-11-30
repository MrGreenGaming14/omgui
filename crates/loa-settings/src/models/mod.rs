//! omp's model settings files (`config.yml`, `models.yml`, `RULES.md`, agents), edited in place, and the ports reaching omp.
//! No function here takes, stores or returns an API key value.

pub mod agents;
pub mod config;
pub mod files;
pub mod keys;
pub mod login;
pub mod models_yml;
pub mod rpc;
pub mod selector;
pub mod settings;
pub mod workflows;
pub mod yaml;
