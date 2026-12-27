#!/bin/bash
# How docker-compose.yml and the Podman unit start ONLYOFFICE Docs: as its
# image does by itself, except for two things that lost people's work with it
# (seen with 10.0.0.1).

# It handed a document in only after everybody had left, so a crash took the
# whole session with it.
cp /oxinimbus/autosave.json /etc/onlyoffice/documentserver/local-production-linux.json

# It let people in within seconds, went on preparing its fonts for a minute or
# two, and then restarted the service that holds the open documents. Whatever
# had been typed until then was gone. So the fonts come first here ("true":
# don't restart anything), and it answers once it will stay up.
trap 'exit 0' TERM INT # a stop now should not wait for the fonts
documentserver-generate-allfonts true &
wait $!
trap - TERM INT
export GENERATE_FONTS=false

exec /app/ds/run-document-server.sh
