# Kodrik MCP OAuth static hosting

Serve these two files directly over HTTPS on `kodrik.ai`. They are independent of
the Nuxt chat build. Both URLs must return 200 without redirects, authentication,
cookies, HTML injection or an application fallback.

| Exact path | File | Content type |
| --- | --- | --- |
| `/oauth/mcp/callback` | `callback.html` | `text/html; charset=utf-8` |
| `/oauth/mcp/client.json` | `client.json` | `application/json` |

Set `hosted_base_url` in the MCP server's OAuth config to the public base URL
(e.g. `https://kodrik.ai/oauth/mcp`). For a different deployment, update the two
URLs in `client.json`, the Nginx paths if needed, and `base` in the check below.
The page uses its own HTTPS address, so it needs no domain substitution.

The client ID is the full metadata URL. Register only the hosted callback, never
the loopback URL. The public CLI must use PKCE, verify the entire state against
the pending request and redeem the code with the original HTTPS redirect URI.
The page checks state syntax, not authenticity. A port in state cannot prove
which process owns it. Use manual mode when the browser and CLI are on different
machines or the loopback listener is not trusted.

## Before enabling the routes

1. Disable request URL/query logging, tracing, analytics, caching and error capture
   for these paths at **every** layer, including the CDN and load balancer. The
   initial request contains credentials before JavaScript can clear the address
   bar. Check that no service worker controls these paths. Do not send real codes
   through a staging site or use them in diagnostics.
2. Install only the two public files under `/srv/kodrik/mcp-oauth/` outside the
   general document root. Make them readable but not writable by the web server.
   Preserve UTF-8 and LF line endings. Disable automatic minification and script
   injection; the CSP hashes cover the exact inline text, including whitespace.
3. Include `nginx.conf` by absolute path inside the existing `kodrik.ai` TLS
   `server` block. Adjust the two `alias` paths if needed. Keep the snippet out
   of the public tree. Check for server-level rewrites, inherited error pages,
   subrequest logs and upstream headers. Nginx location-level `add_header` can
   replace inherited headers: retain the site's HSTS policy on both routes.
4. Run `nginx -t` against the assembled configuration before an operator reloads
   it. Check both responses with query-free `curl -sSI` requests. Verify the
   content types, `no-store`, `no-referrer`, `nosniff` and CSP. Check that a
   trailing slash does not serve either artifact. Use only dummy values to
   verify that query strings never reach logs, including on errors.

## Offline checks

From this directory, validate the metadata and the hashes without executing the
page. If the inline CSS or JavaScript changes, update the corresponding hash in
`nginx.conf` to the printed value and repeat the check.

```sh
python3 - <<'PY'
import base64, hashlib, json, pathlib, re
read = lambda name: pathlib.Path(name).read_bytes()
base = 'https://kodrik.ai/oauth/mcp/'
assert json.loads(read('client.json')) == {
    'client_id': base + 'client.json', 'client_name': 'Kodrik',
    'redirect_uris': [base + 'callback'], 'token_endpoint_auth_method': 'none',
    'grant_types': ['authorization_code', 'refresh_token'], 'response_types': ['code'],
}
html = read('callback.html')
assert b'\r' not in html
for tag in (b'script', b'style'):
    block, = re.findall(b'<' + tag + b'>(.*?)</' + tag + b'>', html, re.S)
    digest = base64.b64encode(hashlib.sha256(block).digest())
    directive = tag + b"-src 'sha256-" + digest + b"'"
    print(directive.decode())
    assert directive in read('nginx.conf')
PY
sed -n '/^  <script>$/,/^  <\/script>$/p' callback.html | sed '1d;$d' | node --check
```

## Handoff and recovery

Use `kodrik mcp login SERVER --manual` for manual entry. The CLI generates 32
random bytes encoded as unpadded base64url. With that state
alone, copy the displayed HTTPS URL into the waiting terminal. With `.PORT`
appended (decimal 1024–65535, no leading zero), the page replaces itself with
`http://127.0.0.1:PORT/callback` carrying only `code` or `error` and the full
`state`. The page cannot detect a connection failure after navigation. If the
browser shows a connection error, cancel the pending login and start again with
`--manual`. Never paste the URL into chat or a support ticket.
