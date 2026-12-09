//! RFC 6238 authenticator codes using the standard six-digit SHA-1 profile.
use data_encoding::BASE32_NOPAD;
use hmac::{Hmac, Mac};
use sha1::Sha1;
use std::time::{SystemTime, UNIX_EPOCH};
use subtle::ConstantTimeEq;

const PERIOD_SECONDS: u64 = 30;
const DIGITS: usize = 6;

pub struct Totp {
    secret: [u8; 20],
    last_used: Option<u64>,
}

impl Totp {
    pub fn generate() -> Result<Self, String> {
        let mut secret = [0; 20];
        getrandom::fill(&mut secret).map_err(|_| "无法生成两步验证密钥")?;
        Ok(Self::new(secret))
    }

    pub fn new(secret: [u8; 20]) -> Self {
        Self {
            secret,
            last_used: None,
        }
    }

    pub fn secret(&self) -> [u8; 20] {
        self.secret
    }

    pub fn provisioning_uri(&self) -> String {
        format!(
            "otpauth://totp/WorkrPi:Device%20login?secret={}&issuer=WorkrPi&algorithm=SHA1&digits={DIGITS}&period={PERIOD_SECONDS}",
            BASE32_NOPAD.encode(&self.secret)
        )
    }

    pub fn verify(&self, code: &str) -> Option<u64> {
        let step = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() / PERIOD_SECONDS;
        self.verify_at(code, step)
    }

    fn verify_at(&self, code: &str, step: u64) -> Option<u64> {
        if code.len() != DIGITS || !code.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        (step.saturating_sub(1)..=step.saturating_add(1))
            .rev()
            .find(|&candidate| {
                self.last_used.is_none_or(|used| candidate > used)
                    && bool::from(self.code(candidate).as_bytes().ct_eq(code.as_bytes()))
            })
    }

    pub fn consume(&mut self, step: u64) {
        self.last_used = Some(step);
    }

    fn code(&self, step: u64) -> String {
        let mut mac =
            Hmac::<Sha1>::new_from_slice(&self.secret).expect("HMAC accepts a 20-byte key");
        mac.update(&step.to_be_bytes());
        let hash = mac.finalize().into_bytes();
        let offset = usize::from(hash[19] & 0xf);
        let value = u32::from_be_bytes(
            hash[offset..offset + 4]
                .try_into()
                .expect("SHA-1 truncation window"),
        );
        let code = (value & 0x7fff_ffff) % 10_u32.pow(DIGITS as u32);
        format!("{code:0DIGITS$}")
    }
}

#[cfg(test)]
mod tests {
    use super::Totp;

    #[test]
    fn successful_login_consumes_code_and_failed_commit_does_not() {
        use crate::SharingControl;
        use axum::http::StatusCode;
        use std::time::{SystemTime, UNIX_EPOCH};

        let sharing = SharingControl::new(true);
        let totp = Totp::new([13; 20]);
        let step = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
            / 30;
        let code = totp.code(step);
        sharing.set_totp(Some(totp));
        assert_eq!(
            sharing.commit_password_login(None, || Ok(())),
            Err(StatusCode::PRECONDITION_REQUIRED)
        );
        assert_eq!(
            sharing.commit_password_login(Some(&code), || Err::<(), _>(StatusCode::CONFLICT)),
            Err(StatusCode::CONFLICT)
        );
        assert_eq!(
            sharing.commit_password_login(Some(&code), || Ok(())),
            Ok(())
        );
        assert_eq!(
            sharing.commit_password_login(Some(&code), || Ok(())),
            Err(StatusCode::PRECONDITION_REQUIRED)
        );
    }

    #[test]
    fn rfc_vectors_clock_window_and_replay() {
        let mut totp = Totp::new(*b"12345678901234567890");
        assert_eq!(totp.code(59 / 30), "287082");
        assert_eq!(totp.code(1_111_111_109 / 30), "081804");
        assert_eq!(totp.verify_at("287082", 2), Some(1));
        assert_eq!(totp.verify_at("287082", 3), None);
        totp.consume(1);
        assert_eq!(totp.verify_at("287082", 1), None);
    }

    #[test]
    fn provisioning_uri_exports_the_standard_authenticator_profile() {
        let totp = Totp::new(*b"12345678901234567890");
        let uri = url::Url::parse(&totp.provisioning_uri()).unwrap();
        assert_eq!(uri.scheme(), "otpauth");
        assert_eq!(uri.host_str(), Some("totp"));
        assert_eq!(uri.path(), "/WorkrPi:Device%20login");
        let params: std::collections::HashMap<_, _> = uri.query_pairs().collect();
        assert_eq!(params.len(), 5);
        assert_eq!(params["issuer"], "WorkrPi");
        assert_eq!(params["algorithm"], "SHA1");
        assert_eq!(params["digits"], "6");
        assert_eq!(params["period"], "30");
        assert_eq!(
            super::BASE32_NOPAD
                .decode(params["secret"].as_bytes())
                .unwrap(),
            totp.secret()
        );
    }
}
