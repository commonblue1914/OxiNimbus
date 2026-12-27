# =============================================================
# OxiNimbus multi-tenant — a received share's end date is the sender's (M4)
# =============================================================
# Runs after 83_partner_sharing.hurl, on the shares it left: Bo, in B,
# holds A's `partner-report.txt`, accepted and view-only.
#
# What B stored of a share's end date is what the offer said when it
# arrived. A can move that date, or remove it, without telling anyone
# (the same request that changes a role does it), so B's copy is a hint
# for display and nothing more. B's server used to refuse a share whose
# stored date had passed, without asking A: a share that A had extended
# was dead for its recipient for good.
#
# run.sh has put the date in B's own row into the past, as the database's
# owner (no request can: an offer that has already ended is not kept).
# A still serves the share, so Bo still reads it.
# =============================================================

POST {{base_url}}/api/auth/login
Host: {{b_host}}
Content-Type: application/json
{ "username": "ps-bo", "password": "PartnerBoPassB1!" }
HTTP 200
[Captures]
b_bo: jsonpath "$.access_token"

# The list shows the date B has, as it is.
GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Captures]
b_share_report: jsonpath "$[?(@.name == 'partner-report.txt')].id"
[Asserts]
jsonpath "$[?(@.name == 'partner-report.txt')].state" == "accepted"
jsonpath "$[?(@.name == 'partner-report.txt')].expires_at" startsWith "2020-01-01"

# And the share works, because A says so.
GET {{base_url}}/api/partner-shares/{{b_share_report}}/items
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$.item.is_folder" == false

GET {{base_url}}/api/partner-shares/{{b_share_report}}/content
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
body == "figures for the partner, made up\n"

GET {{base_url}}/api/partner-shares
Host: {{b_host}}
Authorization: Bearer {{b_bo}}
HTTP 200
[Asserts]
jsonpath "$[?(@.name == 'partner-report.txt')].last_error" == null
