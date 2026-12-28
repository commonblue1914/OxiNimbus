# AI Apps

People can connect the AI app they already use, so it can search and read
their files: Claude, ChatGPT, or an app on their own computer with a local
model. OxiNimbus speaks [MCP](https://modelcontextprotocol.io/), the open
standard for this, so any app that speaks it works.

- The app sees what the person sees, never more.
- It can search, list folders and read text. It cannot change, share or
  delete anything.
- It is off until an administrator turns it on.

How it works, and what is checked on every call, is in
[AI Connector](/architecture/ai-connector).

## 1. Turn it on

Admin › Drive Policies › **AI apps**. Decide, too:

| | |
|---|---|
| **Protected files** | Files that [data protection](/architecture/data-loss-prevention) keeps inside are kept from AI apps as well, and so is every drive whose rules forbid sharing or sharing with people outside. Allow them only if the AI runs on your own computers |
| **Network** | [Network rules](/architecture/network-rules) hold for AI apps too. Claude and ChatGPT call from their makers' data centres, so with rules set they only get in under "from anywhere" |
| **Which apps** | Any, or only the ones you list: `claude.ai`, `chatgpt.com`, `localhost` for apps on people's own computers |
| **Connection keys** | For apps that cannot sign in. Off, only apps that sign in work |

What an AI app reads goes to whoever runs the AI. For Claude, ChatGPT and
the like that is an outside company, under the contract you or your people
have with it. With a local model it stays in the house.

## 2. Connect an app

Each person does this once per app. The address to give the app is on
Profile › **AI apps**:

```
https://cloud.example.org/mcp
```

There are two ways in:

- **Signing in.** The app opens OxiNimbus in the browser, the person signs
  in and says yes. Nothing to copy.
- **A connection key**, for apps that only take a token. Profile › AI apps ›
  **Create a key**. It is shown once. Whoever has it can read the person's
  files, so treat it like a password.

Everything connected is listed on the same page, with a button to disconnect.

### Claude

| | |
|---|---|
| claude.ai | Customize › Connectors › **Add custom connector**, paste the address. On Team and Enterprise an owner first adds it under Organization settings › Connectors › Add › Custom; then each member clicks **Connect** |
| Claude Code | `claude mcp add --transport http oxinimbus https://cloud.example.org/mcp`, then `/mcp` inside Claude Code to sign in. With a key: add `--header "Authorization: Bearer oxiai_…"` |

claude.ai calls from the internet, also when used on the desktop: the server
must be reachable from outside on port 443. Claude Code calls from the
person's computer.

### ChatGPT and Codex

| | |
|---|---|
| ChatGPT | Plugins › **+** › **Add custom MCP server**, paste the address. OpenAI's help page names Business, Enterprise and Edu, on the web; on Business an administrator adds it |
| Codex | `codex mcp add oxinimbus --url https://cloud.example.org/mcp`, then `codex mcp login oxinimbus` |

ChatGPT, like claude.ai, calls from the internet. Codex takes a key from an
environment variable: `codex mcp add oxinimbus --url … --bearer-token-env-var
OXINIMBUS_KEY`.

### Apps on your own computer or server

The app talks to OxiNimbus, the model talks to the app. With a local model,
nothing leaves the house, and OxiNimbus need not be on the internet.

**LM Studio** (Program › Install › Edit mcp.json):

```json
{
  "mcpServers": {
    "oxinimbus": {
      "url": "https://cloud.example.org/mcp",
      "headers": { "Authorization": "Bearer oxiai_…" }
    }
  }
}
```

The same shape, plus a `type`, for **Cline** (`"type": "streamableHttp"`),
**AnythingLLM** (`"type": "streamable"`) and **VS Code**
(`"type": "http"`).

**Open WebUI**: an administrator adds it under Settings › Integrations, Tools
**+** › **MCP**, with Auth **OAuth 2.1** and **Register Client** before
saving. Each person then switches it on in a chat and signs in as themselves.
A bearer key there would be one person's key for everybody.

**Jan** and **Msty Studio**: enter the address, and sign in or paste a key.

**LibreChat** (`librechat.yaml`):

```yaml
mcpServers:
  oxinimbus:
    type: streamable-http
    url: https://cloud.example.org/mcp
```

If OxiNimbus is on a private address, list it under
`mcpSettings.allowedAddresses`.

**llama.cpp**: in the web page of `llama-server`, add the address as an MCP
server, with a key as `Authorization: Bearer oxiai_…`.

**Ollama** has no MCP of its own. Put one of the apps above in front of it.

**Apps that only start a local program** (stdio) go through
[`mcp-remote`](https://www.npmjs.com/package/mcp-remote):

```json
{
  "mcpServers": {
    "oxinimbus": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "https://cloud.example.org/mcp",
               "--header", "Authorization:${AUTH}", "--no-oauth"],
      "env": { "AUTH": "Bearer oxiai_…" }
    }
  }
}
```

A small local model has a small memory. If answers go wrong, give it a longer
context (Ollama and LM Studio start with 4,000 to 8,000 tokens; one part of a
file can be 8,000), or a larger model.

### Your own program

With the official SDKs, a key is a header:

```python
from mcp import Client
from mcp.client.streamable_http import create_mcp_http_client, streamable_http_client

headers = {"Authorization": "Bearer oxiai_…"}
async with create_mcp_http_client(headers=headers) as http, \
        Client(streamable_http_client("https://cloud.example.org/mcp", http_client=http)) as oxinimbus:
    print(await oxinimbus.call_tool("search", {"query": "invoice"}))
```

The Claude API and the OpenAI API can call the server themselves: give them
the address, and the key as the server's authorization token.

## What the server needs

- **HTTPS** for signing in, or `localhost`. Over plain HTTP only keys work,
  and they travel in the clear.
- **`OXICLOUD_BASE_URL`** set to the address people use. Apps compare it with
  the one they were given.
- **A proxy that leaves headers alone**, `Authorization` and `Mcp-…` among
  them. The proxies in [Deployment](/config/deployment) do.
- **Out to the internet**, to read what Claude, ChatGPT or Codex publish
  about themselves when somebody connects one. With
  `OXICLOUD_AI_CONNECTOR_CLIENT_METADATA=false` the server never does, and
  they register instead.

With `OXICLOUD_ENABLE_AI_CONNECTOR=false` nobody can turn it on.

### Under a path

If OxiNimbus is at `https://example.org/oxicloud`, apps look for two
documents at the top of the host. Send them on (nginx):

```nginx
location = /.well-known/oauth-authorization-server/oxicloud {
    proxy_pass http://127.0.0.1:8086/oxicloud/.well-known/oauth-authorization-server;
}
location = /.well-known/oauth-protected-resource/oxicloud/mcp {
    proxy_pass http://127.0.0.1:8086/oxicloud/.well-known/oauth-protected-resource/mcp;
}
```

Keys need neither.

## When it does not work

| | |
|---|---|
| The app gets **404** | It is off, for the server or for the organization. Where several organizations share the server: the host name is not this organization's |
| **405**, or a web page where an answer should be | The address lacks `/mcp` |
| **401** although a key was given | The key was ended: disconnected, run out, or the password was changed since |
| **403** "from this network" | Network rules. See above |
| **403** "does not allow this app" | The administrator's list of apps |
| "Answer from the browser you started in" | The sign-in was opened in another browser than the one that is signed in. Start again from the app |
| The app never asks to sign in | The server is on plain HTTP, or the app has no sign-in. Use a key |
| A file is not found | Search looks at names, and inside files only where content search is on. Files and folders that others shared with the person are not searched: they are under "Shared with you" when the app lists folders |
| "for viewing only", "data protection rules keep this file inside", "sharing rules of this drive" | Meant to be so |
| "have not checked this file yet" | Data protection checks a file after every change. Ask again in a few minutes |
| Search finds 20 files and says there are more | It looked at the first 1,000 matches. Ask for more distinctive words |
| **429** | More than 120 calls a minute on one connection, or an app that keeps trying a key or token the server no longer knows (30 tries a minute). The answer says when to try again |

What was refused is in the audit log under `ai_connector.…`.
