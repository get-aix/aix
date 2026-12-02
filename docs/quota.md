# Key rate limits and subscription quotas

```bash
aix quota work
aix quota --all
aix quota work --json
```

With no selection, `quota` follows the usual profile selection rules. `--all`
checks configured profiles with bounded concurrency, in profile-name order.
One unavailable profile does not hide other results. Inspect each row's
status in automation; exit zero means the report was produced, not that every
profile reported limits.

For API-key profiles, aix queries the authenticated key-info endpoint
(`GET /v1/key/info`, falling back to LiteLLM's `GET /key/info` when the
first route is missing). It never passes a key selector. It only reports key
RPM (requests per minute) and TPM (tokens per minute) explicitly present as
nonnegative integers in the response. These are reported key-level caps, not
effective limits after model, team, or provider restrictions are applied. See
[LiteLLM's rate limit documentation](https://docs.litellm.ai/docs/proxy/users#set-rate-limits)
and [virtual key information](https://docs.litellm.ai/docs/proxy/virtual_keys#spend-tracking).

`unavailable` means the gateway did not report a usable value or the lookup
could not complete. Missing or null values never imply unlimited quota.
`unsupported` means no compatible key-info route is available, or that the
metric does not apply to the authentication type. This is a read-only
metadata request: aix does not make an inference request and does not
persist quota data.

ChatGPT subscription profiles report subscription quota as unavailable, without
opening the auth store or contacting a subscription endpoint. No local usage
or budget number is used to infer live counters, remaining allowance, or
reset times. Use your account's official usage surface for those figures.
