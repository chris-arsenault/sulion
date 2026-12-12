# The plan MCP has no client of its own: chat agents sign in through the shared Ahara pool's
# CIMD client with only https://sulion.services.ahara.io/mcp. The ahara-auth app registry entry
# `sulion` registers that address as a resource server, so agent tokens carry it as aud, and the
# backend accepts the owner's tokens with that audience (backend/src/api/plan_mcp.rs).
