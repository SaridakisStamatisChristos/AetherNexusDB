# Confidence
Unqualified pending CI on all platforms and independent review. No production claims.
WAL, recovery, generation publication and a page-backed durable store are implemented with process-crash tests. Physical power-loss qualification has not been executed. See CAMPAIGN_STATUS.md and docs/paged.md for open obligations.
Serializable transactions (commit-time validation, ADR 0003) are tested on three engines including a page-backed one with process kill; contention behaviour and throughput are unmeasured.
