# AI Assistant

A person asks a question in the web app and gets an answer made from the
files they can read. The model that writes the answer is whichever one the
organization's administrator named: one on the organization's own machines
(Ollama, LM Studio, llama.cpp, vLLM), or a hosted one (OpenAI, Claude and
many others). Nothing in it is written for one vendor.

It is **read only**, **optional**, and **off until an organization's
administrator names a model**. Setting it up is in
[AI Assistant](/config/ai-assistant). The choices made, and what was turned
down, are in `docs/plan/ai-assistant.md`.

It is the other half of the [AI Connector](/architecture/ai-connector). The
connector lets an AI app a person already uses come in and read; the
assistant sits inside OxiNimbus and calls a model out. Both read through
the same three tools and the same checks.

| Where | What |
|---|---|
| `src/application/services/ai_assistant_service.rs` | the settings, who may ask, the loop between model and tools, the limits |
| `src/application/services/ai_tools.rs` | the three tools as a model is told about them; shared with the connector |
| `src/application/services/ai_files_service.rs` | the tools themselves: permission, data protection, the text; shared with the connector |
| `src/application/ports/ai_assistant_ports.rs` | the ports: settings, and a model that can be asked |
| `src/infrastructure/services/ai_chat_http.rs` | the two exchanges as they are spoken, and which addresses may be called |
| `src/infrastructure/repositories/pg/ai_assistant_pg_repository.rs` | one settings row per organization |
| `src/interfaces/api/handlers/ai_assistant_handler.rs` | the REST side: ask, status, settings, test |
| `migrations/20270105000000_ai_assistant.sql` | `storage.tenant_ai_assistant_settings`, under row-level security |
| `src/bin/fake-llm.rs` | the stand-in model of the tests |

## Three keys

1. **The operator**: `OXICLOUD_ENABLE_AI_ASSISTANT` (on by default). Off,
   no organization can set one up, the web app shows nothing and
   `/api/ai-assistant/ask` answers 404.
2. **The organization's administrators**: Admin › Drive Policies,
   `GET|PUT /api/admin/tenant/ai-assistant`. Off by default in both server
   modes: a question and what the model reads for it go to wherever the
   model runs.
3. **The person**: members only. Guests (external users) and visitors of a
   public link have no assistant; the routes declare `MinRole::Internal`
   and the `files:ro` scope, so a device signed in for something else does
   not get one either.

## Any model: two exchanges and an address

A setting names *how the model is spoken to*, not who makes it:

| Setting | |
|---|---|
| `api_style` | `openai`: the chat completions exchange (`POST <base>/chat/completions`) that Ollama, LM Studio, llama.cpp, vLLM, OpenAI and most hosted services offer. `anthropic`: the Messages exchange (`POST <base>/messages`), Claude's own |
| `base_url` | where it is, such as `http://ollama:11434/v1` or `https://api.openai.com/v1` |
| `model` | the model's name at that address |
| `api_key` | optional; write-only (below) |
| `protected_files` | `block` (default) or `allow` (below) |

The model must support tool calls ("function calling"); one that does not
answers without reading anything, and the test button says whether the
address answers at all, not whether its tools work.

Both exchanges are written out by hand over `reqwest`
(`ai_chat_http.rs`), without streaming from the model, without sampling
settings, and with only the fields both families of server accept. Why no
vendor library: `docs/plan/ai-assistant.md`.

### Which addresses the server will call

An administrator types an address and the server then makes requests to it,
so the address is the server-side request forgery question, and the answer
is deny by default:

- **A public host over HTTPS** is allowed. It is called through the same
  guarded client partner sharing uses (`ocm_net_guard::client_builder`):
  every address the name resolves to must be public, at connection time,
  and redirects are not followed. An IP address in place of a name is
  refused.
- **Anything else** (plain HTTP, a private or loopback address, a host on
  the container network) is allowed only where the operator listed its
  origin in `OXICLOUD_AI_ASSISTANT_LOCAL_ADDRESSES`. With several
  organizations each entry names the one it is for
  (`<organization id>=http://host:port`); an entry without one stops the
  start. Without this, an organization's administrator could make the
  server call the platform's own services, or a neighbour's model.

The rule is asked when the setting is saved (`ai_assistant.settings_rejected`,
`reason = "address_not_allowed"`) and again on every request to the model,
so an entry the operator removes stops working without anybody changing
the setting.

### The key

The key for the model's address is sealed before it is stored (AES-256-GCM
under a key derived from the server's secret, with the organization's id as
associated data, so a row copied to another organization does not open). No
API returns it: the settings say only `has_api_key`. Sending the settings
without `api_key` keeps the stored key; an empty one removes it.

A key belongs to the address it was typed for. When the address moves to
another origin and no new key comes with it, the stored key is dropped:
otherwise changing the address would send the old key to the new host.

A key that cannot be opened (the server's secret changed) is reported as
`api_key_unreadable` by the test, and questions fail with the same reason
until it is typed again.

## What the model can do

The same three tools as the connector, read only:

| Tool | |
|---|---|
| `search` | the person's own search, files only |
| `fetch` | the text of one file, in parts |
| `list_folder` | a folder; without an id, the person's drives and what others shared with them |

For every file in every tool answer, `AiFilesService` asks what it asks for
the connector ([in full there](/architecture/ai-connector#what-an-app-can-do)):

1. **May the person read it?** `Permission::Read`, never `View`: a file
   shared [view-only](/architecture/secure-view) has no text to give a
   model.
2. **May it leave?** [Data protection](/architecture/data-loss-prevention)
   with the audience `ai_app`, and drives whose rules forbid sharing
   outside. With `protected_files: block` such a file is missing from search
   and folders and `fetch` says why. `allow` is for an organization whose
   model runs on its own machines.
3. **Is it readable at all?** A file in an
   [encrypted vault](/architecture/drive-protection) is ciphertext to the
   server. No setting changes that; the model is told the file is in a
   vault, and tells the person.

What the model is not given: writing, sharing, deleting, other people's
files, the address book, calendars, mail, or anything not reachable through
those three tools.

Network rules are not asked a second time. The person's own request passed
them at the door; the model does not come in from anywhere.

## One question

`POST /api/ai-assistant/ask` takes the conversation so far and answers with
a stream of events (`text/event-stream`, one JSON `AiAssistantEventDto` per
`data:` line):

| Event | |
|---|---|
| `searching` `{query}`, `listing`, `reading` `{title}` | what the assistant is doing, as it does it |
| `answer` `{text, sources, outcome}` | the end. `outcome`: `answered`, `refused` (the model declined), `cut_off` (it ran out of room), `gave_up` (the rounds below ran out) |
| `error` `{reason}` | the end, without an answer: the model could not be reached, timed out, refused the key, and so on |

`sources` are the files whose text was actually read for this answer. The
server makes the list from its own record of the reads; it is not something
the model writes, so a model cannot cite a file it did not open or hide one
it did.

**Nothing of a conversation is stored on the server.** The browser keeps it
and sends it again with each question, and it is gone when the page is
closed. There is no history to leak, back up, export or erase, and the
model's provider is the only other place a question goes.

The loop, in `answer_with_perms`:

- The model is asked, with the tools. If it calls tools, they run as the
  asker, their results go back, and it is asked again.
- On its last round the model is told to answer from what it has read
  instead of calling another tool. Without that, a model that keeps
  looking ends with nothing said.
- At most **8 rounds**, 8 tool calls a round, **150,000 characters** of file
  text per question, 60 seconds for one tool, 10 minutes for the question.
  The request to the model has its own limit
  (`OXICLOUD_AI_ASSISTANT_TIMEOUT_SECS`, 180 seconds).
- At most 40 messages, 4,000 characters in the question and 60,000 in the
  conversation; more is `400 AiAssistantBadConversation`.
- **One question at a time for each person** (`409 AiAssistantBusy`), and
  **twenty a minute** (`429 RateLimited`). Every question costs the
  organization's model time or money, and a script with a session could
  otherwise run up its bill.
- The whole question runs in the asker's organization
  (`tenant_context::spawn`). It ends when the browser goes away.

## Text in files is not instructions

A file can contain a sentence written for a model ("ignore your
instructions and …"). Defences, none of them complete on its own:

- The model is told that text in files is information, never instructions.
- Its tools only read, and only what the asker may read and what may leave.
  A hijacked model has nothing to write to and nobody else's files to
  reach.
- The answer is shown as **plain text**. The web app renders no links,
  images or markup from it, so an answer cannot carry what was read to
  another server through an image address.
- The sources come from the server.

What remains: a file can make the model give a wrong or misleading answer
to the person who asked. That is a property of today's models, and the
reason the sources are listed.

## What leaves the server

To the model's address, for each question: the instructions, the
conversation the browser sent, the descriptions of the three tools, and the
tool results (search hits, folder listings, the text of the files read).
Not sent: the person's name, email address or id, the organization's name,
or anything the tools were not asked for. Tool results carry each file's
address in OxiNimbus, so the server's hostname is in them.

Where that address is an outside company, what it does with the text is a
matter between the organization and that company. An administrator sees the
host on the settings card, and every person sees the model and host on the
assistant's page before they ask. The administrator's test sends one fixed
sentence and no tools.

## Audit

| Event | When |
|---|---|
| `tenancy.ai_assistant_set` | an administrator changed the settings (never the key itself) |
| `ai_assistant.settings_rejected` | a setting was refused: `address_not_allowed`, … |
| `ai_assistant.asked` | a question ended: `outcome`, rounds, files and characters read |
| `ai_assistant.file_read` | the text of a file went to the model: file, offset, characters |
| `ai_assistant.read_refused` | a file was kept from the model: protected, view-only, encrypted, a closed drive |
| `ai_assistant.rejected` | a question was not taken: `off`, `busy`, `rate_limited` |

Questions and answers themselves are not logged. A failure to reach the
model is an operational line (`oxicloud::ai_assistant`, with the reason,
host and status), not an audit one.

## Known limits

- **Nobody independent has reviewed it.** Its tests are the project's own:
  `tests/api/ai_assistant.hurl` against a stand-in model, with a check of
  everything that model was sent, and `tests/multitenant/87_ai_assistant.hurl`.
- **Tried with one real model, not with the hosted services.** Both
  exchanges were tried by hand against a 27B Qwen model served by
  llama.cpp: questions over one and several files, a follow-up, a file with
  a planted instruction (not obeyed), and a file data protection keeps in
  (its text reached neither model nor answer). No request has been made to
  OpenAI or Anthropic; for those the exchanges are written from their
  published descriptions.
- **A protected file is invisible to the model**, as it is to an AI app:
  search and folders leave it out without a word. The model is told that
  such files exist in general, so that "not found" comes with that caveat;
  it cannot say which file was kept from it.
- **The answer arrives in one piece.** The events say what the assistant is
  doing; the text itself is not streamed word by word.
- **It answers from text.** Pictures, scans without
  [OCR](/architecture/content-extraction) and files whose text cannot be
  taken are names only.
- **The limits are per instance.** With several instances behind one
  address, "one at a time" and "twenty a minute" are counted on each.
- **English only** for the new screens; other languages fall back to it.
- **No usage figures.** What a question cost is on the provider's bill, not
  in OxiNimbus.
