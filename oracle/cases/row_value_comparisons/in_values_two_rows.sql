select v from e where (id, inserted_at) in (values (1::bigint, '2026-01-01'::timestamptz), (2::bigint, '2026-01-01'::timestamptz))
