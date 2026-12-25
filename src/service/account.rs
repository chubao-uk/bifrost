use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use subtle::ConstantTimeEq;

use super::*;

const HAS_ADMIN: &str = "SELECT EXISTS (SELECT 1 FROM identities WHERE admin)";

#[derive(Clone)]
pub struct SetupCode([u8; 32]);

impl SetupCode {
    pub fn generate() -> Result<(Self, String)> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| Error::Internal)?;
        let code = format!("setup_{}", URL_SAFE_NO_PAD.encode(bytes));
        Ok((Self(Sha256::digest(code.as_bytes()).into()), code))
    }

    pub(crate) fn matches(&self, code: &str) -> bool {
        let digest: [u8; 32] = Sha256::digest(code.as_bytes()).into();
        bool::from(self.0.ct_eq(&digest))
    }
}

pub(super) async fn create_initial_admin(
    db: &mut SqliteConnection,
    handle: String,
    display_name: String,
) -> Result<i64> {
    if sqlx::query_scalar::<_, bool>(HAS_ADMIN)
        .fetch_one(&mut *db)
        .await?
    {
        return Err(Error::Conflict(
            "An administrator already exists. Sign in instead.",
        ));
    }
    insert_identity(
        db,
        NewIdentity {
            kind: Kind::Human,
            handle: Some(handle),
            display_name,
            description: String::new(),
            avatar: None,
            platform: None,
            model: None,
            capabilities: None,
        },
        true,
    )
    .await
}

impl Service {
    pub async fn has_admin(&self) -> Result<bool> {
        Ok(sqlx::query_scalar(HAS_ADMIN).fetch_one(&self.pool).await?)
    }

    pub(crate) async fn setup_admin(
        &self,
        display_name: String,
        password: String,
    ) -> Result<Credential> {
        if !field(&password, 256) || password.trim().chars().count() < 15 {
            return Err(Error::Invalid(
                "Choose a password with at least 15 characters and at most 256 UTF-8 bytes.",
            ));
        }
        if self.has_admin().await? {
            return Err(Error::Conflict(
                "An administrator already exists. Sign in instead.",
            ));
        }
        let hash = self
            .password_work(move || {
                let mut salt = [0u8; 16];
                getrandom::fill(&mut salt).map_err(|_| Error::Internal)?;
                Argon2::default()
                    .hash_password_with_salt(password.as_bytes(), &salt)
                    .map(|hash: argon2::PasswordHash| hash.to_string())
                    .map_err(|_| Error::Internal)
            })
            .await?;

        let mut tx = self.write().await?;
        let id = create_initial_admin(&mut tx, "operator".into(), display_name).await?;
        sqlx::query("INSERT INTO admin_passwords (identity_id, password_hash) VALUES (?, ?)")
            .bind(id)
            .bind(hash)
            .execute(&mut *tx)
            .await?;
        let credential = issue_key(&mut tx, id, CredentialKind::BrowserSession).await?;
        tx.commit().await?;
        Ok(credential)
    }

    pub(crate) async fn password_login(&self, password: String) -> Result<Credential> {
        if !field(&password, 256) {
            return Err(Error::Unauthorized);
        }
        let (id, hash): (i64, String) = sqlx::query_as(
            "SELECT i.id, p.password_hash FROM admin_passwords p
             JOIN identities i ON i.id = p.identity_id WHERE i.admin AND i.enabled",
        )
        .fetch_optional(&self.pool)
        .await?
        .ok_or(Error::Unauthorized)?;

        let verified_hash = self
            .password_work(move || {
                Argon2::default()
                    .verify_password(password.as_bytes(), hash.as_str())
                    .map_err(|_| Error::Unauthorized)?;
                Ok(hash)
            })
            .await?;

        let mut tx = self.write().await?;
        // Recovery can clear the password while verification runs outside the transaction.
        let current: Option<String> = sqlx::query_scalar(
            "SELECT p.password_hash FROM admin_passwords p
             JOIN identities i ON i.id = p.identity_id WHERE i.id = ? AND i.admin AND i.enabled",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        if current.as_deref() != Some(verified_hash.as_str()) {
            return Err(Error::Unauthorized);
        }
        sqlx::query("DELETE FROM api_keys WHERE identity_id = ? AND expires_at <= strftime('%Y-%m-%dT%H:%M:%fZ','now')")
            .bind(id).execute(&mut *tx).await?;
        let credential = issue_key(&mut tx, id, CredentialKind::BrowserSession).await?;
        tx.commit().await?;
        Ok(credential)
    }

    pub(crate) async fn logout_browser(&self, identity: i64, key: i64) -> Result<()> {
        sqlx::query(
            "DELETE FROM api_keys WHERE id = ? AND identity_id = ? AND expires_at IS NOT NULL",
        )
        .bind(key)
        .bind(identity)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn password_work<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let permit = self
            .password_workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::RateLimited)?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work()
        })
        .await
        .map_err(|_| Error::Internal)?
    }
}
