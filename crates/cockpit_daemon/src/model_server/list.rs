//! The model servers the user set, as `settings.json` keeps them.

use cockpit_protocol::{
    ErrorBody, ErrorCode, MAX_IDLE_MINUTES, MAX_MODEL_SERVER_NAME_CHARS, ModelServer,
    ModelServerId, ModelServerSettings,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ModelServerList {
    servers: Vec<ModelServer>,
    /// Ids are never reused, so that a profile never moves to a later server.
    next: ModelServerId,
}

impl Default for ModelServerList {
    fn default() -> Self {
        Self {
            servers: Vec::new(),
            next: ModelServerId::new(1),
        }
    }
}

impl ModelServerList {
    /// Whether it never held a server.
    pub(crate) fn is_untouched(&self) -> bool {
        *self == Self::default()
    }

    /// Oldest first.
    pub(crate) fn servers(&self) -> &[ModelServer] {
        &self.servers
    }

    pub(crate) fn get(&self, id: ModelServerId) -> Result<&ModelServer, ErrorBody> {
        self.servers
            .iter()
            .find(|server| server.id == id)
            .ok_or_else(|| not_found(id))
    }

    pub(crate) fn add(&mut self, settings: ModelServerSettings) -> Result<ModelServer, ErrorBody> {
        let settings = self.checked(settings, None)?;
        let id = self.next;
        self.next = id
            .next()
            .ok_or_else(|| invalid("no model server id is left".to_owned()))?;
        let server = ModelServer { id, settings };
        self.servers.push(server.clone());
        Ok(server)
    }

    pub(crate) fn change(
        &mut self,
        id: ModelServerId,
        settings: ModelServerSettings,
    ) -> Result<ModelServer, ErrorBody> {
        let settings = self.checked(settings, Some(id))?;
        let server = self
            .servers
            .iter_mut()
            .find(|server| server.id == id)
            .ok_or_else(|| not_found(id))?;
        server.settings = settings;
        Ok(server.clone())
    }

    pub(crate) fn remove(&mut self, id: ModelServerId) -> Result<(), ErrorBody> {
        self.get(id)?;
        self.servers.retain(|server| server.id != id);
        Ok(())
    }

    /// The list `settings.json`'s pinned sample holds.
    #[cfg(test)]
    pub(crate) fn sample() -> Self {
        use cockpit_protocol::{ClaudeCommandLine, ReadyAddress};

        let command = |text| ClaudeCommandLine::parse(text).unwrap();
        Self {
            servers: vec![ModelServer {
                id: ModelServerId::new(3),
                settings: ModelServerSettings {
                    name: "Coder".to_owned(),
                    start: command("coder start").unwrap(),
                    ready_address: ReadyAddress::parse("http://127.0.0.1:8080/health").unwrap(),
                    stop: command("coder stop"),
                    idle_minutes: Some(5),
                },
            }],
            next: ModelServerId::new(4),
        }
    }

    /// The settings with a clean name, when no server but `changed` has the name or the address.
    fn checked(
        &self,
        mut settings: ModelServerSettings,
        changed: Option<ModelServerId>,
    ) -> Result<ModelServerSettings, ErrorBody> {
        let name = settings
            .name
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let chars = name.chars().count();
        if chars == 0 {
            return Err(invalid("the model server's name is empty".to_owned()));
        }
        if chars > MAX_MODEL_SERVER_NAME_CHARS {
            return Err(invalid(format!(
                "the model server's name has {chars} characters, more than {MAX_MODEL_SERVER_NAME_CHARS}"
            )));
        }
        if name.chars().any(char::is_control) {
            return Err(invalid(
                "the model server's name holds a control character".to_owned(),
            ));
        }
        if let Some(minutes) = settings.idle_minutes
            && !(1..=MAX_IDLE_MINUTES).contains(&minutes)
        {
            return Err(invalid(format!(
                "a model server stops after 1 to {MAX_IDLE_MINUTES} minutes without use, or never"
            )));
        }
        let mut others = self
            .servers
            .iter()
            .filter(|other| Some(other.id) != changed);
        let same_name =
            |other: &ModelServer| other.settings.name.to_lowercase() == name.to_lowercase();
        if others.clone().any(same_name) {
            return Err(invalid(format!("a model server is already named {name}")));
        }
        let address = &settings.ready_address;
        // The profiles of one would get the model of the other without a word.
        if let Some(other) = others.find(|other| other.settings.ready_address.same_place(address)) {
            return Err(invalid(format!(
                "the model server {} already answers at {}: give this one another port",
                other.settings.name,
                address.place()
            )));
        }
        settings.name = name;
        Ok(settings)
    }
}

fn invalid(message: String) -> ErrorBody {
    ErrorBody::new(ErrorCode::InvalidRequest, message)
}

fn not_found(id: ModelServerId) -> ErrorBody {
    ErrorBody::new(ErrorCode::NotFound, format!("no model server {}", id.get()))
}

#[cfg(test)]
mod tests {
    use cockpit_protocol::{ClaudeCommandLine, ReadyAddress};

    use super::*;

    fn settings(name: &str, address: &str) -> ModelServerSettings {
        ModelServerSettings {
            name: name.to_owned(),
            start: ClaudeCommandLine::parse("coder start").unwrap().unwrap(),
            ready_address: ReadyAddress::parse(address).unwrap(),
            stop: None,
            idle_minutes: Some(15),
        }
    }

    #[test]
    fn each_server_has_a_name_and_an_address_of_its_own() {
        let mut list = ModelServerList::default();
        let coder = list
            .add(settings(" Coder  Large ", "http://127.0.0.1:8080/health"))
            .unwrap();

        let same_name = list.add(settings("coder large", "http://127.0.0.1:8081/"));
        let same_address = list.add(settings("Other", "http://localhost:8080/ready"));
        let itself = list.change(coder.id, settings("Coder", "http://127.0.0.1:8080/ok"));

        assert_eq!(coder.settings.name, "Coder Large");
        assert!(same_name.unwrap_err().message.contains("already named"));
        assert!(same_address.unwrap_err().message.contains("another port"));
        assert_eq!(itself.unwrap().settings.name, "Coder");
        assert_eq!(list.servers().len(), 1);
    }

    #[test]
    fn an_id_is_never_used_again() {
        let mut list = ModelServerList::default();
        let first = list.add(settings("One", "http://127.0.0.1:1/")).unwrap();
        list.remove(first.id).unwrap();

        let second = list.add(settings("One", "http://127.0.0.1:1/")).unwrap();

        assert_ne!(second.id, first.id);
        assert_eq!(list.get(first.id).unwrap_err().code, ErrorCode::NotFound);
    }

    #[test]
    fn a_time_without_use_of_no_minute_is_refused() {
        let mut list = ModelServerList::default();
        for minutes in [0, MAX_IDLE_MINUTES + 1] {
            let settings = ModelServerSettings {
                idle_minutes: Some(minutes),
                ..settings("One", "http://127.0.0.1:1/")
            };
            assert!(list.add(settings).is_err(), "{minutes}");
        }
    }
}
