/// A program that people run themselves to serve models, with what it uses when nobody changes it.
/// The addresses are from the documentation of each, in December 2026.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnownServer {
    Ollama,
    LmStudio,
    Vllm,
    LlamaCpp,
    LiteLlm,
    /// Any other one, such as a model that is deployed in a cloud.
    Custom,
}

impl KnownServer {
    pub const ALL: [Self; 6] = [
        Self::Ollama,
        Self::LmStudio,
        Self::Vllm,
        Self::LlamaCpp,
        Self::LiteLlm,
        Self::Custom,
    ];

    /// The name in addresses and forms. None of them is the id of a provider.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Ollama => "ollama",
            Self::LmStudio => "lm_studio",
            Self::Vllm => "vllm",
            Self::LlamaCpp => "llama_cpp",
            Self::LiteLlm => "litellm",
            Self::Custom => "custom",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|server| server.id() == id)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::Vllm => "vLLM",
            Self::LlamaCpp => "llama.cpp",
            Self::LiteLlm => "LiteLLM",
            Self::Custom => "Custom",
        }
    }

    pub const fn initials(self) -> &'static str {
        match self {
            Self::Ollama => "OL",
            Self::LmStudio => "LM",
            Self::Vllm => "VL",
            Self::LlamaCpp => "LC",
            Self::LiteLlm => "LL",
            Self::Custom => "CU",
        }
    }

    /// Empty when only the operator can know it.
    pub const fn address(self) -> &'static str {
        match self {
            Self::Ollama => "http://localhost:11434/v1",
            Self::LmStudio => "http://localhost:1234/v1",
            Self::Vllm => "http://localhost:8000/v1",
            Self::LlamaCpp => "http://localhost:9931/v1",
            Self::LiteLlm => "http://localhost:4000",
            Self::Custom => "",
        }
    }

    /// The name that a new one starts with, which none of `taken` has.
    pub fn free_name(self, taken: &[String]) -> String {
        let first = match self {
            Self::Custom => "My server",
            known => known.name(),
        };
        let is_free = |name: &String| !taken.iter().any(|other| other.eq_ignore_ascii_case(name));
        let numbered = (2..).map(|number| format!("{first} {number}"));
        let mut names = std::iter::once(first.to_owned()).chain(numbered);
        names.find(is_free).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_llm::{GatewayKind, own_address};

    use super::*;

    #[test]
    fn every_known_server_can_be_told_from_the_providers_and_has_a_usable_address() {
        for server in KnownServer::ALL {
            assert_eq!(KnownServer::from_id(server.id()), Some(server));
            assert_eq!(GatewayKind::from_id(server.id()), None);
            if server != KnownServer::Custom {
                assert_eq!(
                    own_address(server.address()).as_deref(),
                    Ok(server.address())
                );
            }
        }
    }

    #[test]
    fn a_second_server_of_a_kind_starts_with_another_name() {
        let taken = ["ollama".to_owned(), "Ollama 2".to_owned()];
        assert_eq!(KnownServer::Ollama.free_name(&taken), "Ollama 3");
        assert_eq!(KnownServer::Vllm.free_name(&taken), "vLLM");
    }
}
