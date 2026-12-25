use std::sync::Arc;

use aqt_providers::Provider;

use crate::Error;

/// The providers this server can fetch from.
#[derive(Clone)]
pub struct Providers(Arc<[Arc<dyn Provider>]>);

impl Providers {
    pub fn new(providers: Vec<Arc<dyn Provider>>) -> Self {
        Self(providers.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn Provider>> {
        self.0.iter()
    }

    pub fn find(&self, code: &str) -> Option<&Arc<dyn Provider>> {
        self.iter().find(|provider| provider.code() == code)
    }

    pub(crate) fn get(&self, code: &str) -> Result<&Arc<dyn Provider>, Error> {
        self.find(code).ok_or_else(|| Error::not_found(format!("There is no provider '{code}'")))
    }
}
