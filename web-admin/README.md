# KenFutRemote Web Admin (Placeholder for M2+)

This directory is reserved for the standalone TypeScript/Vite SPA admin console
(multi-tenant management, device fleet overview, friend-share audit, and relay quota metrics).

## Integration Strategy

- Built as static assets (`dist/`) during release packaging.
- Embedded into the single `kfr-server` (`kfrs`) Rust binary via `rust-embed` and served by `axum` under `/admin`.
- Talks exclusively to `kfr-server`'s versioned REST API (`/api/v1/...`), keeping zero runtime Node.js requirement for self-hosters.
