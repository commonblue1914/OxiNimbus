# The AI connector with real clients

    tests/ai-connector/run.sh            run every step, stop everything
    KEEP=1 tests/ai-connector/run.sh     leave everything up afterwards
    tests/ai-connector/run.sh up         start everything, run no step
    tests/ai-connector/run.sh walk [..]  run the steps (or the named ones) on what is up
    tests/ai-connector/run.sh down       stop what was left up

One OxiNimbus, and the programs people connect to it, set up the way
[AI Apps](../../docs/config/ai-connector.md) says. The Hurl suites say what
the protocol says; this is the place where Claude Code, Codex and the others
do what they do. Chromium plays the person who signs in and says yes.

It prints one line per step: `ok`, `skipped`, or `FAILED` with the reason.
Exit status: 0 when no step failed, 1 when one did, 2 when the rig could not
be built.

## What it needs

- Podman or Docker, about 3 GB of memory and 5 GB of disk. The local model
  is downloaded once (1.3 GB); `AI_MODEL=0` leaves it out, `AI_MODEL_URL`
  takes another one (GGUF, able to call tools).
- A built server and web app: `cargo build --features dev --bin oxicloud`
  and `npm run build` in `frontend/`. The script builds neither.
- `node` 22 or newer with Playwright and its Chromium, `python3` with `venv`,
  `curl`, and the internet for npm, PyPI and the model. No account with any
  AI company: Claude Code and Codex connect, sign in and list the tools
  without one.
- The server reads what Claude Code and Codex publish about themselves, from
  `claude.ai` and `chatgpt.com`. Where it cannot get out directly,
  `AI_CLIENT_METADATA=false` makes them register instead.

`AI_LATEST=1` takes the newest version of every program instead of the ones
the results in [AI Connector](../../docs/architecture/ai-connector.md#tests)
are from.

## Steps

| Step | What must hold |
|---|---|
| `typescript` | both generations of the SDK list, search, read, with a key |
| `python` | the same, over both generations of the protocol |
| `inspector` | the MCP Inspector accepts the tools and their answers in strict mode |
| `conformance` | the official suite, for what a server with tools of its own has to do |
| `sign-in` | an app is refused, then allowed; renews by itself; gives its access up |
| `claude-code` | connects with a key, and by signing in through the browser |
| `codex` | the same |
| `mcp-remote` | an app that only starts local programs gets in through the bridge |
| `web-page` | a web page of another site may call, and can read where to sign in |
| `local-model` | a model on this machine searches, reads, and answers from the file |

Every step that searches also checks that somebody else's file with the same
word in its name is not found.

claude.ai and ChatGPT call from the internet and need an account, so they are
not here. What they ask of a server (their documents, the `search` and `fetch`
shapes, PKCE, `iss`) is pinned in `tests/api/ai_connector.hurl` and the unit
tests.
