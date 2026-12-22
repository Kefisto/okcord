use std::time::Duration;

use serde_json::{Value, json};
use ureq::Agent;

const API: &str = "https://discord.com/api/v10";

pub struct Discord {
    id: String,
    secret: String,
    redirect: String,
    agent: Agent,
}

impl Discord {
    pub fn new(id: String, secret: String, public_url: &str) -> Discord {
        let agent = Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .into();
        Discord {
            id,
            secret,
            redirect: format!("{}/v1/oauth/callback", public_url.trim_end_matches('/')),
            agent,
        }
    }

    pub fn settings(&self) -> Value {
        json!({ "clientId": self.id, "redirectUri": self.redirect })
    }

    /// The user who authorized with `code`. Their access token is given back at once.
    pub fn redeem(&self, code: &str) -> Result<u64, String> {
        let form = [
            ("client_id", self.id.as_str()),
            ("client_secret", &self.secret),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &self.redirect),
        ];
        let grant: Value = self
            .agent
            .post(format!("{API}/oauth2/token"))
            .send_form(form)
            .and_then(|mut response| response.body_mut().read_json())
            .map_err(|error| format!("token: {error}"))?;
        let token = grant["access_token"].as_str().ok_or("token: none in the answer")?;
        let user: Result<Value, _> = self
            .agent
            .get(format!("{API}/users/@me"))
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .and_then(|mut response| response.body_mut().read_json());
        let revoke = [
            ("client_id", self.id.as_str()),
            ("client_secret", &self.secret),
            ("token", token),
        ];
        let _ = self.agent.post(format!("{API}/oauth2/token/revoke")).send_form(revoke);
        user.map_err(|error| format!("user: {error}"))?["id"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or_else(|| "user: no id in the answer".to_owned())
    }
}
