//! Authentication flow interface

use anyhow::Context;
use reqwest::StatusCode;

use crate::State;
use crate::analytics::{self, AppEventType, MicrosoftSignInFailureReason};
use crate::state::{
    Credentials, MinecraftAuthenticationError, MinecraftLoginFlow,
};
use crate::util::fetch::INSECURE_REQWEST_CLIENT;

#[tracing::instrument]
pub async fn check_reachable() -> crate::Result<()> {
    let resp = INSECURE_REQWEST_CLIENT
        .get("http://localhost:25585/authlib-injector")
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?;
    resp.error_for_status()?;
    Ok(())
}

#[tracing::instrument(skip(password))]
pub async fn login_yggdrasil(
    username: &str,
    password: &str,
) -> crate::Result<Credentials> {
    #[derive(serde::Deserialize)]
    struct YggProfile {
        id: String,
        name: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct YggAuthResp {
        access_token: String,
        client_token: String,
        selected_profile: Option<YggProfile>,
        available_profiles: Option<Vec<YggProfile>>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct YggErrResp {
        error_message: Option<String>,
    }

    let state = State::get().await?;
    let resp = INSECURE_REQWEST_CLIENT
        .post("http://localhost:25585/authlib-injector/authserver/authenticate")
        .json(&serde_json::json!({
            "agent": { "name": "Minecraft", "version": 1 },
            "username": username.trim(),
            "password": password,
            "requestUser": true
        }))
        .send()
        .await?;

    if !resp.status().is_success() {
        let status = resp.status();
        let err: YggErrResp = resp
            .json()
            .await
            .unwrap_or(YggErrResp { error_message: None });
        anyhow::bail!(
            "{}",
            err.error_message
                .unwrap_or_else(|| format!("Authentication failed ({status})"))
        );
    }

    let data: YggAuthResp = resp.json().await?;
    let profile = data
        .selected_profile
        .or_else(|| data.available_profiles.and_then(|v| v.into_iter().next()))
        .context("No Minecraft profile found on this account")?;
    let uuid = uuid::Uuid::parse_str(&profile.id)
        .context("Invalid player UUID from auth server")?;

    let credentials = Credentials {
        offline_profile: crate::state::MinecraftProfile {
            id: uuid,
            name: profile.name,
            ..Default::default()
        },
        access_token: data.access_token,
        refresh_token: format!("drasl:{}", data.client_token),
        expires: chrono::Utc::now() + chrono::Duration::days(30),
        active: true,
    };
    credentials.upsert(&state.pool).await?;

    if let Err(error) =
        crate::onboarding_checklist::mark_logged_into_minecraft().await
    {
        tracing::warn!(
            "Failed to mark Minecraft login in onboarding checklist: {error}"
        );
    }

    Ok(credentials)
}

#[tracing::instrument]
pub async fn begin_login() -> crate::Result<MinecraftLoginFlow> {
    let state = State::get().await?;

    crate::state::login_begin(&state.pool).await
}

#[tracing::instrument(skip(code, flow))]
pub async fn finish_login(
    code: &str,
    flow: MinecraftLoginFlow,
) -> crate::Result<Credentials> {
    let state = State::get().await?;

    let credentials =
        crate::state::login_finish(code, flow, &state.pool).await?;

    if let Err(error) =
        crate::onboarding_checklist::mark_logged_into_minecraft().await
    {
        tracing::warn!(
            "Failed to mark Minecraft login in onboarding checklist: {error}"
        );
    }

    Ok(credentials)
}

#[tracing::instrument]
pub async fn get_default_user() -> crate::Result<Option<uuid::Uuid>> {
    let state = State::get().await?;
    let user = Credentials::get_default_credential(&state.pool).await?;
    Ok(user.map(|user| user.offline_profile.id))
}

#[tracing::instrument]
pub async fn set_default_user(user: uuid::Uuid) -> crate::Result<()> {
    let state = State::get().await?;
    let users = Credentials::get_all(&state.pool).await?;
    let (_, mut user) = users
        .remove(&user)
        .context(format!("tried to get nonexistent user with ID {user}"))?;

    user.active = true;
    user.upsert(&state.pool).await?;

    Ok(())
}

/// Remove a user account from the database
#[tracing::instrument]
pub async fn remove_user(uuid: uuid::Uuid) -> crate::Result<()> {
    let state = State::get().await?;

    let users = Credentials::get_all(&state.pool).await?;

    if let Some((uuid, user)) = users.remove(&uuid) {
        Credentials::remove(uuid, &state.pool).await?;

        analytics::add_event(
            "Generic",
            AppEventType::MicrosoftSignOut {
                num_accounts_left: u32::try_from(users.len())
                    .unwrap_or(u32::MAX),
                was_active_account: user.active,
            },
        );

        if user.active
            && let Some((_, mut user)) = users.into_iter().next()
        {
            user.active = true;
            user.upsert(&state.pool).await?;
        }
    }

    Ok(())
}

/// Get a copy of the list of all user credentials
#[tracing::instrument]
pub async fn users() -> crate::Result<Vec<Credentials>> {
    let state = State::get().await?;
    let users = Credentials::get_all(&state.pool).await?;
    Ok(users.into_iter().map(|x| x.1).collect())
}

/// Classifies why signing in to a Microsoft account failed with `error`.
#[must_use]
pub fn sign_in_failure_reason(
    error: &crate::Error,
) -> MicrosoftSignInFailureReason {
    if crate::error_kinds(error)
        .any(|kind| matches!(kind, crate::ErrorKind::NoMinecraftProfile))
    {
        return MicrosoftSignInFailureReason::NoMinecraftProfile;
    }

    match error
        .chain()
        .find_map(|cause| cause.downcast_ref::<MinecraftAuthenticationError>())
    {
        Some(error) => MicrosoftSignInFailureReason::Auth {
            code: error.error_code(),
            step: error.related_authentication_flow_step().map(Into::into),
        },
        None => MicrosoftSignInFailureReason::Other,
    }
}
