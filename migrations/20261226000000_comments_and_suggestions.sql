-- M4: comments and suggestions on files.
-- Design: docs/architecture/comments-and-suggestions.md.
--
-- Three tenant-scoped tables in the `collab` schema, each under the same
-- row-level security as every other tenant-owned table
-- (20261206000000_tenants.sql § 8), with composite foreign keys so a
-- comment can never name a file, or a reply a thread, of another tenant.
--
-- Who may read or write a row is not decided here: the service asks the
-- authorization engine for `Read` (list) or `Comment` (write) on the FILE,
-- and every query names the file it was authorized for.

-- ── Comments ───────────────────────────────────────────────────────────
--
-- A thread is its first comment (`thread_id IS NULL`) plus the replies
-- that name it. One level deep: a reply to a reply is a reply to the
-- thread. The thread's state (resolved, its anchor) lives on its first
-- comment.
CREATE TABLE collab.comments (
    id                  uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id           uuid        NOT NULL DEFAULT auth.current_tenant_id()
                        REFERENCES auth.tenants(id),
    file_id             uuid        NOT NULL,
    thread_id           uuid,
    -- A record of who, not a relationship: deleting a user keeps the
    -- discussion they took part in (shown as a former user).
    author_id           uuid        NOT NULL,
    -- Plain text; `@username` mentions are resolved when written and kept
    -- in `mentioned_user_ids`. Emptied when the comment is deleted.
    body                text        NOT NULL,
    mentioned_user_ids  uuid[]      NOT NULL DEFAULT '{}',
    -- The version anchor: the file's content hash when the comment was
    -- written. Compared with the file's current content and its retained
    -- versions to say "on this version", "on an earlier version" or "on a
    -- version no longer kept".
    content_hash        varchar(64),
    -- Where in that version (all optional, first comment of a thread
    -- only): quoted text, a line range for text files, a page for PDFs.
    anchor_quote        text,
    anchor_start_line   integer,
    anchor_end_line     integer,
    anchor_page         integer,
    created_at          timestamptz NOT NULL DEFAULT now(),
    edited_at           timestamptz,
    resolved_at         timestamptz,
    resolved_by         uuid,
    deleted_at          timestamptz,
    deleted_by          uuid,
    CONSTRAINT comments_id_file_tenant_key UNIQUE (id, file_id, tenant_id),
    CONSTRAINT comments_file_fkey FOREIGN KEY (file_id, tenant_id)
        REFERENCES storage.files (id, tenant_id) ON DELETE CASCADE,
    -- Same file, same tenant: a reply cannot hang off another file's thread.
    CONSTRAINT comments_thread_fkey FOREIGN KEY (thread_id, file_id, tenant_id)
        REFERENCES collab.comments (id, file_id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT comments_body_len CHECK (
        char_length(body) <= 10000
        AND (deleted_at IS NOT NULL OR char_length(body) >= 1)
    ),
    CONSTRAINT comments_quote_len CHECK (char_length(anchor_quote) <= 1000),
    CONSTRAINT comments_lines CHECK (
        (anchor_start_line IS NULL AND anchor_end_line IS NULL)
        OR (anchor_start_line >= 1 AND anchor_end_line >= anchor_start_line)
    ),
    CONSTRAINT comments_page CHECK (anchor_page IS NULL OR anchor_page >= 1),
    CONSTRAINT comments_mentions_len CHECK (cardinality(mentioned_user_ids) <= 20),
    -- Replies carry no thread state of their own.
    CONSTRAINT comments_reply_shape CHECK (
        thread_id IS NULL
        OR (resolved_at IS NULL AND anchor_quote IS NULL
            AND anchor_start_line IS NULL AND anchor_page IS NULL)
    )
);

-- One file's discussion, oldest first (the panel's order), and its count.
CREATE INDEX idx_comments_file ON collab.comments (file_id, created_at, id);

ALTER TABLE collab.comments ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON collab.comments
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── Suggestions ────────────────────────────────────────────────────────
--
-- A proposed new text for a text or Markdown file, written against the
-- content `base_hash` names (the current content or a retained version).
-- Someone who may update the file accepts it (the text, merged with any
-- change made since, becomes the file's new content through the ordinary
-- save path, which keeps the old content as a version) or rejects it; its
-- author can withdraw it or update it.
--
-- The text is kept here rather than in the blob store, as the collab
-- editor's document state is: it is bounded (1 MiB, the editor's own
-- limit) and holds no blob reference, so it can never keep bytes alive
-- or be released under them.
CREATE TABLE collab.suggestions (
    id                  uuid        NOT NULL DEFAULT gen_random_uuid() PRIMARY KEY,
    tenant_id           uuid        NOT NULL DEFAULT auth.current_tenant_id()
                        REFERENCES auth.tenants(id),
    file_id             uuid        NOT NULL,
    author_id           uuid        NOT NULL,
    summary             text        NOT NULL DEFAULT '',
    mentioned_user_ids  uuid[]      NOT NULL DEFAULT '{}',
    base_hash           varchar(64) NOT NULL,
    proposed_text       text        NOT NULL,
    -- BLAKE3 of `proposed_text`: tells "already applied" (the file holds
    -- exactly this text) from "still to apply".
    proposed_hash       varchar(64) NOT NULL,
    -- octet_length(proposed_text), kept so a listing never reads the text.
    proposed_size       integer     NOT NULL,
    status              text        NOT NULL DEFAULT 'open',
    -- Set while one reviewer's accept is writing the file, so a second
    -- accept or a reject waits for it. A lease, not a state: one left by a
    -- crashed process expires (the service treats it as free after two
    -- minutes), and the row stays `open` until the write has succeeded.
    applying_since      timestamptz,
    created_at          timestamptz NOT NULL DEFAULT now(),
    updated_at          timestamptz NOT NULL DEFAULT now(),
    decided_at          timestamptz,
    decided_by          uuid,
    decision_note       text,
    -- After an accept: the file content it produced, and whether a
    -- three-way merge with later changes was needed.
    result_hash         varchar(64),
    merged              boolean     NOT NULL DEFAULT false,
    CONSTRAINT suggestions_file_fkey FOREIGN KEY (file_id, tenant_id)
        REFERENCES storage.files (id, tenant_id) ON DELETE CASCADE,
    CONSTRAINT suggestions_status CHECK (
        status IN ('open', 'accepted', 'rejected', 'withdrawn')
    ),
    CONSTRAINT suggestions_decided CHECK (
        (status = 'open') = (decided_at IS NULL)
    ),
    CONSTRAINT suggestions_text_len CHECK (
        proposed_size = octet_length(proposed_text) AND proposed_size <= 1048576
    ),
    CONSTRAINT suggestions_summary_len CHECK (char_length(summary) <= 2000),
    CONSTRAINT suggestions_note_len CHECK (char_length(decision_note) <= 2000),
    CONSTRAINT suggestions_mentions_len CHECK (cardinality(mentioned_user_ids) <= 20)
);

-- One file's suggestions (open first, then newest), and its open count.
CREATE INDEX idx_suggestions_file ON collab.suggestions (file_id, created_at DESC, id);

ALTER TABLE collab.suggestions ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON collab.suggestions
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());

-- ── The organization's switch ──────────────────────────────────────────
--
-- No row = the default, which lives in ONE place: `DEFAULT_ENABLED` in
-- `application/services/comment_service.rs` (on). A row records an
-- administrator's choice either way. Off hides comments and suggestions
-- and refuses new ones; nothing is deleted, and turning it back on shows
-- them again.
CREATE TABLE collab.tenant_comment_settings (
    tenant_id   uuid        NOT NULL DEFAULT auth.current_tenant_id()
                PRIMARY KEY REFERENCES auth.tenants(id),
    enabled     boolean     NOT NULL,
    updated_by  uuid,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE collab.tenant_comment_settings IS
    'Whether a tenant lets its people comment on files and suggest edits. '
    'No row = the server default (on).';

ALTER TABLE collab.tenant_comment_settings ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON collab.tenant_comment_settings
    USING (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope())
    WITH CHECK (tenant_id = auth.current_tenant_id() OR auth.in_platform_scope());
