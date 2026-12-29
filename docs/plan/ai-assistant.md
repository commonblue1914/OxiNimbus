# Plan: built-in AI assistant

**Status:** built, for 0.2.0.
What the result does is described in
[AI Assistant](../architecture/ai-assistant.md); this page keeps the scope,
the choices and what was turned down.

## What was asked

An assistant inside OxiNimbus that answers from a person's files. Optional,
off until an administrator turns it on, with data protection deciding what
it may read. And vendor-agnostic: not built around a list of AI companies.
An administrator connects whichever provider or local model they have;
local AI, OpenAI and Claude are examples, not the menu.

## Scope of this first version

**A. Read only.** Questions about files the asker can already open. The
three tools of the [AI connector](../architecture/ai-connector.md), and the
connector's checks behind them.

**B. The administrator's side.** Policies › AI assistant: on or off, how
the model is spoken to, its address, its name, a key, what happens with
protected files, and a button that tries it.

**C. The person's side.** A page with one conversation: what the assistant
is doing while it works, the answer, and the files it read.

**D. Evidence.** A stand-in model that logs everything it is sent, so the
tests can say what left the server and not only what came back.

Not in it: writing or organising files, summaries on a schedule, answers
inside the file viewer, embeddings or a vector index, a conversation
history, usage figures.

## Choices

**The exchange, not the vendor.** The setting is `api_style` + `base_url` +
`model` + an optional key. `openai` is the chat completions exchange, which
is what nearly every local server and hosted service speaks; `anthropic` is
the Messages exchange. A third style is a new arm in one file
(`ai_chat_http.rs`) and a new value in one CHECK.

**Raw HTTP for both.** Each exchange is one POST with a JSON body.

- *Turned down: a vendor's client library per provider.* The official Rust
  client for the Messages API was a beta at the time of writing and would
  have brought in roughly 190 more crates for one request shape. More to
  the point, a library that makes its own connections goes around the
  guarded resolver (below), which is the part that must not be gone around.
- *Turned down: a multi-provider library.* Same objection, and it would put
  a fixed vendor list back in through the dependency.

**Outside addresses must be public; inside ones are the operator's to
list.** See the architecture page. *Turned down: letting an administrator
name any address.* In the multi-organization mode that makes the server a
way into the platform's own network. *Turned down: no local addresses at
all.* A model on the organization's own machines is the case the request
named first, and the one where nothing leaves the house.

**Protected files are kept from the model by default.** One switch,
`protected_files`, as for the connector: a model is "outside" until the
administrator says it runs on the organization's own machines. *Turned
down: deciding from the address* (a local address means "inside"). An
address says where the first hop is, not where the text ends up.

**Vaults are never readable.** Not a setting. The server holds ciphertext.

**Nothing stored.** The browser holds the conversation and sends it with
each question. *Turned down: conversations in the database.* It is a second
copy of whatever was read, outliving the grant that allowed the read, and
it would need retention, export, erasure and backup rules of its own. It
can be added once somebody asks for it and those rules are written.

**No streaming from the model.** Progress events come from the server's own
loop; the text arrives whole. *Turned down: passing the provider's stream
through.* Two stream formats, each with tool calls arriving in fragments,
for a cosmetic gain in a first version. The event stream to the browser is
already there, so this can change without changing the API.

**Members only.** Guests are given single files and folders by somebody
else; an assistant over "your files" is not theirs to have, and each
question spends the organization's money.

**Plain-text answers.** No Markdown rendering. Rendering links or images
from a model's answer is how text read from a file gets carried elsewhere.

**Shared tools.** The tool descriptions moved from `interfaces/mcp/` to
`application/services/ai_tools.rs` so the connector and the assistant tell
a model the same thing and cannot drift.

## Open

- Trying both exchanges against the hosted services (a local model on
  llama.cpp was tried by hand, over both).
- Translations of the new screens.
- Answers that stream as they are written.
- Whether the assistant should also be offered next to an open file.
