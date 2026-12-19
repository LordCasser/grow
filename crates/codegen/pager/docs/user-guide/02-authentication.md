# Provider Authentication (BYOK)

Grow does not ship an inference account, model, endpoint, or credential. Authentication belongs to
each configured LLM provider in `~/.grow/config.toml`.

## Environment variable (recommended)

```toml
[provider.openai]
api_backend = "responses"

[provider.openai.options]
base_url = "https://api.openai.com/v1"
env_key = "OPENAI_API_KEY"

[provider.openai.models.gpt-5]
name = "GPT-5"
```

```sh
export OPENAI_API_KEY="sk-..."
grow
```

`env_key` may also be an ordered list. Grow uses the first populated variable.

## Static key

A literal key is supported for controlled local environments:

```toml
[provider.gateway.options]
base_url = "https://gateway.example/v1"
api_key = "secret"
```

Prefer an environment variable so secrets are not stored in the configuration file.

## No login lifecycle

Grow is BYOK-only. It does not implement OAuth, OIDC, device login, browser callbacks, credential
refresh, or `login/logout` commands. Key rotation belongs to the environment or configuration that
owns the key.

## Local endpoints

A loopback endpoint (`http://127.0.0.1:...`, `http://localhost:...`, or `http://[::1]:...`) that
requires no authentication may omit both `api_key` and `env_key`. Remote non-loopback endpoints must
configure `env_key` or `api_key`.

## MCP authentication

Remote MCP servers use explicitly configured headers or `bearer_token_env_var`. Grow does not
discover or perform MCP OAuth.

See [LLM Providers and BYOK](11-custom-models.md) for the complete provider schema and protocol
selection rules.
