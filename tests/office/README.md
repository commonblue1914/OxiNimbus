# Office editing in the real editors

    tests/office/run.sh            run every step, stop everything
    KEEP=1 tests/office/run.sh     leave everything up afterwards
    tests/office/run.sh up         start everything, run no step
    tests/office/run.sh walk [..]  run the steps (or the named ones) on what is up
    tests/office/run.sh restart    restart OxiNimbus only
    tests/office/run.sh down       stop what was left up

One OxiNimbus, one Collabora Online and one ONLYOFFICE Docs. Chromium types,
saves, closes, renames and exports in them as people do, and the script
compares what the server has stored. The Hurl suites play an editor that
does what the protocol says; this is the only place where the editors
themselves do what they do. What was found is in
`docs/architecture/office-editors.md`.

It prints one line per step: `ok`, or `FAILED` with the reason. Exit status:
0 when every step passed, 1 when one failed, 2 when the rig could not be
built.

## What it needs

- Podman or Docker (`CONTAINER_ENGINE=docker` picks one when both are
  there), about 3 GB of memory and 8 GB of disk for the images. Other image
  addresses go in `OFFICE_COLLABORA_IMAGE`, `OFFICE_ONLYOFFICE_IMAGE` and
  `OFFICE_PG_IMAGE`. The default is the newest of each editor: set the
  tag from `docker-compose.yml` to test what we ship.
- A built server and web app: `cargo build --features dev --bin oxicloud`
  and `npm run build` in `frontend/`. The script builds neither. Don't
  rebuild the web app during a run: it is served from `static-dist/`.
- `node` 22 or newer with Playwright and its Chromium, `python3`, `curl`,
  `openssl`.

ONLYOFFICE prepares its fonts before it answers (`deploy/onlyoffice/start.sh`),
so starting takes one to three minutes.

## Steps

A step runs once for each editor it concerns; `walk close` runs both,
`walk close:onlyoffice` one of them. Three run at a time (`OFFICE_JOBS`).

| Step | What must hold |
|---|---|
| `formats` | opens, takes typing and stores it, in every format it edits |
| `view` | opened to read, takes no lock and stores nothing |
| `readers` | someone who may only read sees what was saved last, not the typing |
| `together` | two people type into one document and both are stored |
| `doors` | no other way in replaces, trashes or deletes a document that is open |
| `rename` | a rename inside the editor renames the file and our title |
| `copy` | "Save as" stores a copy next to the file, in another format too |
| `close` | the editor's own way out closes our page |
| `autosave` | an open document is stored without anyone asking |
| `leave` | words typed just before closing are not lost |
| `download` | an export from the editor reaches the person |
| `old` | a file it only shows opens as a copy to edit |
| `restart` | a server restart in the middle of a session loses nothing |
| `revoked` | someone whose access is withdrawn stores nothing more |
| `hostile` (Collabora) | a reader who writes to the editor by hand can't undo someone's work |
| `secure` (Collabora) | shared view-only, every format is shown as pages and no editor opens |

## Adding an editor or a version

Set its image, run everything, and read `formats.md` in the work directory:
it is the table for `docs/architecture/office-editors.md`. `hostile` is the
step that decides whether readers may share the editors' session.
