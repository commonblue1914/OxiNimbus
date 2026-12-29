# AI Assistant

People can ask a question in OxiNimbus and get an answer from their own
files. You choose the model that writes the answer: one that runs on your
own machines, or a hosted one. OxiNimbus is not tied to a vendor; it speaks
the two exchanges that models are offered through.

- The assistant sees what the person asking can read, never more.
- It can search, list folders and read text. It cannot change, share or
  delete anything.
- It cannot read files in an encrypted vault.
- It is off until an administrator sets it up.

How it works, what is checked on every read and what leaves the server is
in [AI Assistant](/architecture/ai-assistant). To let people connect an AI
app of their own instead, see [AI Apps](/config/ai-connector).

## 1. Set it up

Admin › Drive Policies › **AI assistant**.

| | |
|---|---|
| **Kind of interface** | *Chat completions* for nearly everything (Ollama, LM Studio, llama.cpp, vLLM, OpenAI and most hosted services). *Messages* for Claude |
| **Address of the model** | Where the model is. Usually ends in `/v1` |
| **Name of the model** | The model's name at that address |
| **Key** | If the address wants one. It is stored sealed and never shown again |
| **Files that have to stay inside** | Files that [data protection](/architecture/data-loss-prevention) keeps inside, and drives whose rules forbid sharing outside, are kept from the model too. Let the assistant read them only if the model runs on your own machines |

**Test the model** sends one fixed sentence to the saved model, and nothing
of your organization, and says what came back. Save first.

The model has to support tool calls (also called function calling). Most
current ones do; a model that does not will answer without reading any
file.

A question, and the text of the files read for it, goes to whoever runs the
model. With a hosted model that is an outside company, under your contract
with it. With a model on your own machines it stays in the house.

## 2. Examples

### A local model (Ollama)

Nothing leaves your network. The server only calls addresses on its own
network that the operator listed, so add the model's address to the
server's settings first and restart:

```
OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES=http://ollama:11434
```

Then, in the web app:

| | |
|---|---|
| Kind of interface | Chat completions |
| Address of the model | `http://ollama:11434/v1` |
| Name of the model | the name `ollama list` shows, such as `qwen3:14b` |
| Key | none |

With Podman or Docker Compose, `ollama` is the name of the model's
container on the same network as OxiNimbus. A model on the host itself is
`http://host.containers.internal:11434` under Podman and
`http://host.docker.internal:11434` under Docker; list that address
instead.

LM Studio (`http://<host>:1234/v1`), llama.cpp's server and vLLM
(`http://<host>:8000/v1`) work the same way.

### OpenAI, or a service that speaks the same exchange

| | |
|---|---|
| Kind of interface | Chat completions |
| Address of the model | `https://api.openai.com/v1` |
| Name of the model | a model name from your account |
| Key | an API key from your account |

No server setting is needed: a public host over HTTPS is allowed as it is.
Other hosted services differ only in the address and the model name.

### Claude

| | |
|---|---|
| Kind of interface | Messages |
| Address of the model | `https://api.anthropic.com/v1` |
| Name of the model | a model name from your account, such as `claude-opus-5-6` |
| Key | an API key from the Claude Console |

## 3. Server settings

All optional. Full list: [Environment Variables](/config/env#built-in-ai-assistant).

| Variable | Default | |
|---|---|---|
| `OXICLOUD_ENABLE_AI_ASSISTANT` | `true` | `false` removes the assistant for every organization |
| `OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES` | (empty) | Addresses on the server's own network where a model may be, separated by commas. With several organizations: `<organization id>=http://host:port` |
| `OXICLOUD_AI_ASSISTANT_TIMEOUT_SECS` | `180` | How long one request to the model may take. Raise it for a slow local model |

## When it does not work

**Test the model** names the reason:

| It says | |
|---|---|
| The server may not call this address | It is not a public `https://` host, and whoever runs the server has not listed it. See the Ollama example |
| The address could not be reached from the server | Wrong host or port, or the model's server is not running. From inside a container, `localhost` is the container itself |
| The model refused the key | Wrong or missing key |
| Nothing answers at this address under this model name | Usually the address lacks `/v1`, the model's name is not known there, or the kind of interface is the other one |
| The model took too long to answer | The model is slow or still loading. Try again, or raise the timeout |
| The stored key can no longer be read by this server | The server's secret changed since the key was saved. Enter the key again |

People are limited to one question at a time and twenty a minute each.
