use std::sync::{Arc, Mutex as StdMutex};

use bytes::Bytes;

use crate::utils::crypto::ecdh::EcdhClient;

/// Ephemeral intermediate fields used during multi-step login handshakes (captcha, SMS, key exchange).
/// Never serialized into persistent session snapshots.
#[allow(dead_code)]
#[derive(Debug, Default, Clone)]
pub(crate) struct LoginFlowState {
    pub(crate) tlv104: Bytes,
    pub(crate) tlv547: Bytes,
    pub(crate) tlv174: Bytes,
    pub(crate) key_exchange_ticket: Bytes,
    pub(crate) key_exchange_key: Bytes,
    pub(crate) cookie: String,
    pub(crate) ntlogin_phone_sig: String,
    pub(crate) ntlogin_sms_sign: String,
    pub(crate) ntlogin_get_sms_sig: String,
}

/// Ephemeral runtime cryptographic & handshake state owned by [`crate::plugin::SessionManager`].
#[derive(Debug)]
pub(crate) struct LoginState {
    p256: Arc<EcdhClient>,
    flow: StdMutex<LoginFlowState>,
}

impl Default for LoginState {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl LoginState {
    pub(crate) fn new() -> Self {
        Self {
            p256: Arc::new(EcdhClient::new()),
            flow: StdMutex::new(LoginFlowState::default()),
        }
    }

    pub(crate) fn p256(&self) -> &Arc<EcdhClient> {
        &self.p256
    }

    pub(crate) fn flow_snapshot(&self) -> LoginFlowState {
        self.flow
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn update_flow<F, R>(&self, f: F) -> R
    where
        F: FnOnce(&mut LoginFlowState) -> R,
    {
        let mut guard = self.flow.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut guard)
    }

    pub(crate) fn reset(&self) {
        let mut guard = self.flow.lock().unwrap_or_else(|e| e.into_inner());
        *guard = LoginFlowState::default();
    }
}
